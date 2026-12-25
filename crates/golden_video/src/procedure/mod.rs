//! Backend-neutral invocation and resource bounds for engine-owned GPU procedures.

use std::sync::Arc;

use crate::TextureId;

pub(crate) mod clock;
#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
mod wgsl;
use wgsl::Wgsl;
#[cfg(feature = "wgpu-backend")]
pub(crate) use wgsl::{COMPUTE_TEXTURE_START, RASTER_TEXTURE_START};

/// Default number of float4 values following the two host constants.
pub const PROCEDURE_PARAMETERS: usize = 8;
/// Largest supported app parameter block, in float4 values.
pub const MAX_PROCEDURE_PARAMETERS: usize = 256;
/// Maximum number of sampled 2D textures in a procedure's compute stage.
pub const MAX_PROCEDURE_TEXTURES: usize = 16;
pub(crate) const WORKGROUP: u32 = 64;

/// An app-owned, frame-local uniform update. Implementations must keep work bounded
/// and write only finite values into the supplied app parameter block.
pub trait ProcedureFrameParameters: std::fmt::Debug + Send + Sync {
    /// Sample the frame after its static values and applicable view overrides.
    fn apply(&self, time: golden_time::TimeSnapshot, parameters: &mut [[f32; 4]]);

    /// Conservative size of this sampler and its retained allocations.
    fn retained_bytes(&self) -> usize;
}

/// Fixed layout of a structured buffer and its instanced triangle draw.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProcedureLayout {
    pub(crate) elements: u32,
    pub(crate) stride: u32,
    pub(crate) vertices: u32,
}

impl ProcedureLayout {
    /// Limit a dispatch to 16,384 workgroups and preserve the 64 MiB pool budget
    /// even when the program uses wide elements.
    pub const MAX_ELEMENTS: u32 = 1_048_576;
    /// Maximum storage for one invocation. Device and plan limits still apply.
    pub const MAX_BYTES: u32 = 64 * 1024 * 1024;

    /// Bounds for one dispatch and draw. Stride is the structured element size in bytes.
    pub fn new(elements: u32, stride: u32, vertices: u32) -> Option<Self> {
        (elements > 0
            && elements <= Self::MAX_ELEMENTS
            && (4..=256).contains(&stride)
            && stride.is_multiple_of(4)
            && elements * stride <= Self::MAX_BYTES
            && (3..=24).contains(&vertices)
            && vertices.is_multiple_of(3))
        .then_some(Self {
            elements,
            stride,
            vertices,
        })
    }

    pub(crate) fn bytes(self) -> u32 {
        self.elements * self.stride
    }
}

/// Validated GPU procedure program, independent of the render device and instance state.
#[derive(Clone)]
pub struct ProcedureProgram(pub(crate) Arc<Code>);

pub(crate) enum Code {
    #[cfg(all(windows, feature = "d3d11"))]
    D3d11(Bytecode),
    Wgsl(Wgsl),
}

#[cfg(all(windows, feature = "d3d11"))]
#[derive(Clone)]
pub(crate) struct Bytecode {
    pub(crate) setup: Option<Vec<u8>>,
    pub(crate) counters: Option<Vec<u8>>,
    pub(crate) compute: Vec<u8>,
    pub(crate) vertex: Vec<u8>,
    pub(crate) pixel: Vec<u8>,
}

#[cfg(all(windows, feature = "d3d11"))]
impl Bytecode {
    fn retained_bytes(&self) -> usize {
        self.setup.as_ref().map_or(0, Vec::capacity)
            + self.counters.as_ref().map_or(0, Vec::capacity)
            + self.compute.capacity()
            + self.vertex.capacity()
            + self.pixel.capacity()
    }
}

/// How premultiplied procedure fragments are accumulated. All modes retain alpha coverage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProcedureBlend {
    /// Composite each fragment over the accumulated color.
    #[default]
    Alpha,
    /// Sum RGB light and composite only the alpha coverage.
    AdditiveLight,
    /// Screen RGB (`src + dst * (1 - src)`) and composite alpha coverage as source-over.
    /// The fragment shader supplies RGB components in [0, 1].
    Screen,
}

#[cfg(feature = "extensions")]
#[derive(Clone)]
pub(crate) struct PackageOwner {
    pub generation: golden_extensions::WireCounter,
    pub guard: golden_io::RevisionGuard,
    pub vertices: u32,
    pub resolve: bool,
    pub raster_inputs: usize,
}

/// Render-plan invocation. Buffer ownership is scoped to the current project, pass and device.
#[derive(Clone)]
pub struct Procedure {
    #[cfg(feature = "extensions")]
    pub(crate) owner: Option<PackageOwner>,
    pub(crate) program: ProcedureProgram,
    pub(crate) layout: ProcedureLayout,
    pub(crate) parameters: Arc<[[f32; 4]]>,
    pub(crate) blend: ProcedureBlend,
    pub(crate) paused: bool,
    pub(crate) reset_revision: u64,
    pub(crate) raster_enabled: bool,
    pub(crate) frame_parameters: Option<Arc<dyn ProcedureFrameParameters>>,
    textures: [Option<TextureId>; MAX_PROCEDURE_TEXTURES],
}

impl Procedure {
    /// Bind the fixed GPU layout and finite app constants to a compiled program.
    pub fn new(
        program: ProcedureProgram,
        layout: ProcedureLayout,
        parameters: [[f32; 4]; PROCEDURE_PARAMETERS],
    ) -> Option<Self> {
        Self::with_parameter_block(program, layout, Arc::from(parameters))
    }

    /// Bind an immutable block matching the compiled shader's constant layout. Keep the
    /// block length stable across edits to preserve state and reuse the GPU allocation.
    pub fn with_parameter_block(
        program: ProcedureProgram,
        layout: ProcedureLayout,
        parameters: Arc<[[f32; 4]]>,
    ) -> Option<Self> {
        (parameters.len() <= MAX_PROCEDURE_PARAMETERS
            && parameters.iter().flatten().all(|value| value.is_finite())
            && match program.0.as_ref() {
                #[cfg(all(windows, feature = "d3d11"))]
                Code::D3d11(_) => true,
                Code::Wgsl(code) => code.stride == layout.stride && code.parameters == parameters.len(),
            })
        .then_some(Self {
            #[cfg(feature = "extensions")]
            owner: None,
            program,
            layout,
            parameters,
            blend: ProcedureBlend::Alpha,
            paused: false,
            reset_revision: 0,
            raster_enabled: true,
            frame_parameters: None,
            textures: [None; MAX_PROCEDURE_TEXTURES],
        })
    }

    /// Select how the independent draws, including any view, blend their fragments.
    pub fn with_blend(mut self, blend: ProcedureBlend) -> Self {
        self.blend = blend;
        self
    }

    /// Hold simulation state without holding its rendered output. A changed revision resets
    /// this procedure once on a content tick, even while held. Neither requires recompilation.
    pub fn with_transport(mut self, paused: bool, reset_revision: u64) -> Self {
        self.paused = paused;
        self.reset_revision = reset_revision;
        self
    }

    /// Leave the owner target transparent. The simulation remains available to raster views.
    pub fn without_raster(mut self) -> Self {
        self.raster_enabled = false;
        self
    }

    /// Update the owner's simulation uniforms once per submitted simulation step.
    /// Read-only views keep their independent raster parameter blocks.
    pub fn with_frame_parameters(mut self, frame: Arc<dyn ProcedureFrameParameters>) -> Self {
        self.frame_parameters = Some(frame);
        self
    }

    /// Bind current-frame, float-sampleable plan textures for compute loads. Empty slots read
    /// transparent black. The render graph orders and retains these sources for the owner;
    /// raster-only views do not sample them or add any compute work.
    pub fn with_compute_textures(mut self, textures: [Option<TextureId>; MAX_PROCEDURE_TEXTURES]) -> Self {
        self.textures = textures;
        self
    }

    pub(crate) fn compute_textures(&self) -> &[Option<TextureId>; MAX_PROCEDURE_TEXTURES] {
        &self.textures
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        size_of::<Code>()
            + match self.program.0.as_ref() {
                #[cfg(all(windows, feature = "d3d11"))]
                Code::D3d11(bytes) => bytes.retained_bytes(),
                Code::Wgsl(code) => code.retained_bytes(),
            }
    }

    pub(crate) fn program_identity(&self) -> usize {
        Arc::as_ptr(&self.program.0) as usize
    }

    // A package must never inherit another program's pool when a pass ID is reused.
    pub(crate) fn storage_owner(&self) -> Option<(usize, u64)> {
        #[cfg(feature = "extensions")]
        if let Some(owner) = &self.owner {
            return Some((self.program_identity(), owner.generation.get()));
        }
        None
    }

    pub(crate) fn current(&self) -> bool {
        #[cfg(feature = "extensions")]
        if let Some(owner) = &self.owner {
            return owner.guard.is_current();
        }
        true
    }

    pub(crate) fn has_surface_inputs(&self) -> bool {
        match self.program.0.as_ref() {
            Code::Wgsl(code) => code.raster_textures & 0b110 == 0b110,
            // Native programs supply trusted, precompiled raster bytecode.
            #[cfg(all(windows, feature = "d3d11"))]
            Code::D3d11(_) => true,
        }
    }

    pub(crate) fn gpu_bytes(&self) -> u64 {
        u64::from(self.layout.bytes() + self.constant_bytes())
    }

    pub(crate) fn constant_bytes(&self) -> u32 {
        (16 * (2 + self.parameters.len())) as u32
    }

    pub(crate) fn parameter_bytes(&self) -> usize {
        (size_of_val(self.parameters.as_ref()) + 2 * size_of::<usize>())
            .saturating_add(self.frame_parameters.as_ref().map_or(0, |frame| frame.retained_bytes()))
    }

    pub(crate) fn parameter_count(&self) -> usize {
        self.parameters.len()
    }
}

impl std::fmt::Debug for Procedure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Procedure")
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

#[cfg(all(windows, feature = "d3d11"))]
impl ProcedureProgram {
    pub(crate) fn d3d11(&self) -> Option<&Bytecode> {
        match self.0.as_ref() {
            Code::D3d11(code) => Some(code),
            Code::Wgsl(code) => Some(&code.native),
        }
    }
}

impl Procedure {
    #[cfg(all(windows, feature = "d3d11"))]
    pub(crate) fn d3d11(&self) -> Option<&Bytecode> {
        self.program.d3d11()
    }

    #[cfg(all(windows, feature = "d3d11"))]
    pub(crate) fn wgsl_texture_mask(&self) -> Option<u16> {
        match self.program.0.as_ref() {
            Code::D3d11(_) => None,
            Code::Wgsl(code) => Some(code.textures),
        }
    }

    #[cfg(feature = "wgpu-backend")]
    pub(crate) fn wgsl(&self) -> Option<&Wgsl> {
        #[allow(unreachable_patterns)]
        match self.program.0.as_ref() {
            Code::Wgsl(code) => Some(code),
            _ => None,
        }
    }
}
