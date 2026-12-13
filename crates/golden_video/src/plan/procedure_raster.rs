use std::cell::Cell;
use std::sync::Arc;

use golden_time::{MonotonicTime, RationalRate, Rounding, TimeEpoch, TimeSnapshot};

use super::RasterParameters;
use crate::{
    Extent2D, TextureId,
    procedure::{MAX_PROCEDURE_TEXTURES, ProcedureFrameParameters},
};

// Register 1.w is shared by the procedure vertex and pixel stages.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RasterPhase {
    Fullscreen = -3,
    Lighting = -2,
    Surfaces = -1,
    Direct = 0,
    Transparent = 1,
    Additive = 2,
}

impl RasterPhase {
    pub(crate) fn register(self) -> f32 {
        self as i32 as f32
    }
}

/// A batch shares depth, resolves weighted transparency or blends each source
/// in submission order using its own premultiplied blend mode.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ProcedureRasterMode {
    /// Independent triangles, sharing depth.
    DepthTriangles,
    /// A triangle strip per instance, sharing depth.
    DepthStrip,
    /// Opaque triangles followed by weighted, depth-tested transparency.
    /// Draws run twice against the same storage. When frame register 1.w is
    /// zero, write opaque color and depth. When it is one, emit only translucent
    /// fragments. Target 0 adds (linear RGB * weight, weight) and target 1 adds
    /// -log2(1 - alpha). The renderer composites the normalized, premultiplied
    /// result over the opaque attachment once after all sources.
    WeightedTriangles,
    /// Same two phases as WeightedTriangles with a strip per instance.
    WeightedStrip,
    /// Independent triangles, blended without depth.
    BlendedTriangles,
    /// A triangle strip per instance, blended without depth.
    BlendedStrip,
    /// Accumulate RGB across all sources with a strip per element and
    /// register 1.w = 2. Alpha uses source-over. Write zero alpha when
    /// accumulating pure data. Fragment depth never occludes a contribution.
    AdditiveStrip,
}

impl ProcedureRasterMode {
    pub(crate) fn uses_depth(self) -> bool {
        // A shared fragment entry may write frag_depth, even when the pass
        // ignores it. The portable pipeline still needs a depth attachment.
        matches!(self, Self::DepthTriangles | Self::DepthStrip | Self::AdditiveStrip) || self.weighted()
    }

    pub(crate) fn weighted(self) -> bool {
        matches!(self, Self::WeightedTriangles | Self::WeightedStrip)
    }

    pub(crate) fn is_strip(self) -> bool {
        matches!(
            self,
            Self::DepthStrip | Self::BlendedStrip | Self::WeightedStrip | Self::AdditiveStrip
        )
    }
}

/// One view in a raster grid. Each tile has independent uniforms and can
/// sample live transforms at the same frame time as every other view.
#[derive(Clone, Debug)]
pub struct ProcedureRasterTile {
    pub(crate) parameters: RasterParameters,
    pub(crate) frame: Option<Arc<dyn ProcedureFrameParameters>>,
}

impl ProcedureRasterTile {
    /// Replace the leading procedure registers for this tile.
    pub fn new(parameters: RasterParameters) -> Self {
        Self {
            parameters,
            frame: None,
        }
    }

    /// Sample live overrides after applying the static prefix.
    pub fn with_frame_parameters(mut self, frame: Arc<dyn ProcedureFrameParameters>) -> Self {
        self.frame = Some(frame);
        self
    }
}

/// Timing labels only. A view identifies the camera that consumes an intermediate
/// result without adding a dependency from the intermediate back to its consumer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RasterPurpose {
    /// Camera geometry at the destination resolution.
    #[default]
    Geometry,
    /// Blended camera sprites.
    Sprites,
    /// Shared light-space depth or transmission.
    Shadows,
    /// Density accumulation for this camera.
    Density(TextureId),
    /// Local scattering for this camera.
    Scattering(TextureId),
    /// Integrated radiance and transmission for this camera.
    Integration(TextureId),
    /// Full-screen volume resolve.
    VolumeComposite,
}

/// Bounded views of existing procedures. Raster textures are independent of compute inputs.
#[derive(Clone, Debug)]
pub struct ProcedureRaster {
    update_rate: Option<RationalRate>,
    pub(crate) purpose: RasterPurpose,
    pub(crate) sources: Arc<[TextureId]>,
    pub(crate) tiles: Arc<[ProcedureRasterTile]>,
    columns: u32,
    pub(crate) textures: [Option<TextureId>; MAX_PROCEDURE_TEXTURES],
    pub(crate) vertices: u32,
    pub(crate) mode: ProcedureRasterMode,
    pub(crate) deferred: bool,
    pub(crate) fullscreen: bool,
    pub(crate) clear: crate::LinearColor,
}

impl ProcedureRaster {
    pub(crate) fn first_phase(&self) -> RasterPhase {
        if self.fullscreen {
            RasterPhase::Fullscreen
        } else if self.deferred {
            RasterPhase::Surfaces
        } else if self.mode == ProcedureRasterMode::AdditiveStrip {
            RasterPhase::Additive
        } else {
            RasterPhase::Direct
        }
    }

    /// Run one triangle with register 1.w = -3, independent of the source's
    /// element count. A depth attachment permits a shared fragment entry that
    /// writes depth. The shader supplies clip positions for vertex IDs 0..3.
    pub fn fullscreen(
        source: TextureId,
        parameters: RasterParameters,
        textures: [Option<TextureId>; MAX_PROCEDURE_TEXTURES],
    ) -> Self {
        let mut draw = Self::new(&[source], parameters, 3, textures).expect("one triangle and one source");
        draw.fullscreen = true;
        draw
    }

    /// Whether this pass runs one full-screen triangle.
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Create a raster-only pass from 1–16 shader owners and a bounded triangle-list count.
    /// Texture slots correspond to the program's raster-stage 2D texture bindings.
    pub fn new(
        sources: &[TextureId],
        parameters: RasterParameters,
        vertices: u32,
        textures: [Option<TextureId>; MAX_PROCEDURE_TEXTURES],
    ) -> Option<Self> {
        Self::with_mode(
            sources,
            parameters,
            vertices,
            textures,
            ProcedureRasterMode::DepthTriangles,
        )
    }

    /// Create a single raster pass with the selected topology and depth or blending policy.
    pub fn with_mode(
        sources: &[TextureId],
        parameters: RasterParameters,
        vertices: u32,
        textures: [Option<TextureId>; MAX_PROCEDURE_TEXTURES],
        mode: ProcedureRasterMode,
    ) -> Option<Self> {
        Self::tiled(
            sources,
            &[ProcedureRasterTile::new(parameters)],
            1,
            vertices,
            textures,
            mode,
        )
    }

    /// Render up to 32 equal-sized views in row-major order. Multiple views
    /// require an opaque depth mode. The extent must divide evenly by the grid.
    /// Frame dimensions are local to the tile. Pixel positions use target coordinates.
    pub fn tiled(
        sources: &[TextureId],
        tiles: &[ProcedureRasterTile],
        columns: u32,
        vertices: u32,
        textures: [Option<TextureId>; MAX_PROCEDURE_TEXTURES],
        mode: ProcedureRasterMode,
    ) -> Option<Self> {
        (!sources.is_empty()
            && sources.len() <= 16
            && (1..=32).contains(&tiles.len())
            && (1..=tiles.len() as u32).contains(&columns)
            && (tiles.len() == 1
                || matches!(
                    mode,
                    ProcedureRasterMode::DepthStrip | ProcedureRasterMode::DepthTriangles
                ))
            && (3..=1536).contains(&vertices)
            && (mode.is_strip() || vertices.is_multiple_of(3)))
        .then(|| Self {
            sources: sources.into(),
            tiles: tiles.into(),
            columns,
            vertices,
            mode,
            deferred: false,
            fullscreen: false,
            purpose: RasterPurpose::default(),
            update_rate: None,
            clear: crate::LinearColor::TRANSPARENT,
            textures,
        })
    }

    /// Identify this raster stage in diagnostic captures. Has no effect on rendering.
    pub fn with_purpose(mut self, purpose: RasterPurpose) -> Self {
        self.purpose = purpose;
        self
    }

    /// Retain the completed target for the rest of each interval on the worker's
    /// monotonic clock. The first demand after preparation or a seek always draws.
    /// This limits the raster work only. Simulation and output clocks keep running.
    pub fn set_update_rate(&mut self, rate: Option<RationalRate>) {
        self.update_rate = rate;
    }

    /// Raster sampling rate, or None for every demand.
    pub fn update_rate(&self) -> Option<RationalRate> {
        self.update_rate
    }

    /// Number of independently parameterized views that share the output.
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    /// Shade only the nearest opaque surface after drawing every source.
    /// Requires a single depth view using the same program for all sources.
    /// With register 1.w = -1 the shader writes two RGBA32F attachments,
    /// cleared to zero. At -2 the first source draws one full-screen triangle
    /// and samples those attachments in raster slots 1 and 2 (WGSL 20 and 21).
    /// Discard uncovered pixels to preserve the clear color. Weighted draws
    /// then use the original opaque depth and their usual register value of 1.
    pub fn with_deferred_shading(mut self) -> Option<Self> {
        if self.fullscreen
            || self.mode == ProcedureRasterMode::AdditiveStrip
            || self.tile_count() != 1
            || !self.mode.uses_depth()
            || self.textures[1].is_some()
            || self.textures[2].is_some()
        {
            return None;
        }
        self.deferred = true;
        Some(self)
    }

    /// Whether this pass shades a pair of surface attachments before any fades.
    pub fn deferred_shading(&self) -> bool {
        self.deferred
    }

    pub(crate) fn valid_extent(&self, extent: Extent2D) -> bool {
        extent.width().is_multiple_of(self.columns)
            && extent
                .height()
                .is_multiple_of((self.tile_count() as u32).div_ceil(self.columns))
    }

    pub(crate) fn viewport(&self, extent: Extent2D, index: usize) -> [u32; 4] {
        let width = extent.width() / self.columns;
        let height = extent.height() / (self.tile_count() as u32).div_ceil(self.columns);
        let index = index as u32;
        [
            index % self.columns * width,
            index / self.columns * height,
            width,
            height,
        ]
    }

    /// Clear the shared attachment once before drawing any source.
    pub fn with_clear(mut self, color: crate::LinearColor) -> Self {
        self.clear = color;
        self
    }

    /// Sample live uniforms on the render worker, using the draw's frame time.
    pub fn with_frame_parameters(mut self, frame: Arc<dyn ProcedureFrameParameters>) -> Self {
        for tile in Arc::make_mut(&mut self.tiles) {
            tile.frame = Some(frame.clone());
        }
        self
    }

    /// Ordered storage owners consumed by this view.
    pub fn sources(&self) -> &[TextureId] {
        &self.sources
    }

    /// Ordered sampled textures for this batch, independent of compute inputs.
    pub fn textures(&self) -> &[Option<TextureId>; MAX_PROCEDURE_TEXTURES] {
        &self.textures
    }

    /// Topology and attachment policy for this view.
    pub fn mode(&self) -> ProcedureRasterMode {
        self.mode
    }

    /// Number of vertices submitted for each instance.
    pub fn vertices(&self) -> u32 {
        self.vertices
    }

    pub(crate) fn attachment_bytes(&self, extent: Extent2D) -> Option<u64> {
        if !self.mode.uses_depth() {
            return Some(0);
        }
        let pixels = u64::from(extent.width()) * u64::from(extent.height());
        // D32, plus RGBA16F weighted color and R16F optical depth when fading.
        let depth_and_fades = if self.mode.weighted() { 14 } else { 4 };
        pixels.checked_mul(depth_and_fades + if self.deferred { 32 } else { 0 })
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.tiles.iter().fold(
            4 * size_of::<usize>() + size_of_val(self.sources.as_ref()) + size_of_val(self.tiles.as_ref()),
            |bytes, tile| {
                bytes
                    .saturating_add(tile.parameters.retained_bytes())
                    .saturating_add(tile.frame.as_ref().map_or(0, |frame| frame.retained_bytes()))
            },
        )
    }
}

/// Independent prepared targets share the worker's phase, even when a plan
/// arrives late. A missed interval never creates catch-up draws.
pub(crate) struct RasterClock {
    rate: RationalRate,
    last: Cell<Option<(TimeEpoch, MonotonicTime, u64)>>,
}

impl RasterClock {
    pub(crate) fn new(rate: RationalRate) -> Self {
        Self {
            rate,
            last: Cell::new(None),
        }
    }

    pub(crate) fn due(&self, now: TimeSnapshot, origin: MonotonicTime) -> bool {
        let Ok(index) = now
            .monotonic()
            .duration_since(origin)
            .and_then(|elapsed| self.rate.ticks_for(elapsed, Rounding::Floor))
        else {
            self.last.set(None);
            return true;
        };
        let stamp = Some((now.epoch(), origin, index));
        self.last.replace(stamp) != stamp
    }
}
