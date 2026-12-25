//! Portable video package declarations and optional backend preparation.

use golden_extensions::PackagePath;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::compute_declaration::{ComputeDefinition, ComputeFormat, ComputePass, ComputeResource};

mod bindings;
pub use bindings::{VideoBindings, VideoPointerBinding, VideoUniformBinding, VideoUniformValue};

#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
mod prepared;
#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
pub use prepared::{PreparedVideoProgram, VideoProgramError};
#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
mod triangles;
#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
pub use triangles::PreparedTriangleProgram;

/// Data on a package's video contribution. References are package-relative.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoContribution {
    /// Path to a checked video program description in the package.
    #[ts(type = "string")]
    pub program: PackagePath,
}

/// One bounded WGSL geometry producer shared by depth-tested views.
/// The application supplies the number of active instances and the extent of each view.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TriangleProgram {
    /// Path to the WGSL module in this archive.
    #[ts(type = "string")]
    pub shader: PackagePath,
    /// Maximum number of elements dispatched and instances drawn.
    pub capacity: u32,
    /// Bytes per element, identical for the compute and raster aliases.
    pub stride: u32,
    /// Triangle-list vertex count per instance.
    pub vertices: u32,
    /// Number of vec4f uniforms following the two host registers.
    pub parameters: u32,
    /// Dense compute texture inputs beginning at binding 3.
    #[serde(default)]
    pub inputs: u32,
    /// Opt in to a fullscreen resolve that samples one earlier raster target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resolve: Option<bool>,
    /// Dense raster image inputs beginning at binding 20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub raster_inputs: Option<u32>,
}

/// Ordered persistent compute program. The published texture must use linear,
/// premultiplied RGBA. Scratch buffers and textures stay on the renderer.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoProgram {
    /// UTF-8 WGSL module in the same archive.
    #[ts(type = "string")]
    pub shader: PackagePath,
    /// Persistent resources, initialization and ordered dispatches.
    pub compute: ComputeDefinition,
    /// Index of the color texture made available to render-plan consumers.
    pub output: usize,
    /// Optional slot for a same-device copy of an earlier graph producer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub texture_input: Option<usize>,
    /// State initialized on reset and explicitly read from the previous tick.
    #[serde(default)]
    pub previous_tick: Vec<usize>,
    /// Specialize allocation and dispatch to the extent supplied by the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resolution: Option<VideoResolution>,
    /// Optional projections from authored settings and editor input to GPU resources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bindings: Option<VideoBindings>,
}

/// A host-sized compute program uses 1 × 1 placeholder input and output textures.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoResolution {
    /// Sixteen-byte uniform containing width, height, zero, zero as four u32 values.
    pub uniform: usize,
    /// Storage slots whose declared byte count is the allocation per pixel.
    #[serde(default)]
    pub pixel_buffers: Vec<usize>,
    /// Compute entries dispatched over the output in x and y. Guard partial edge workgroups.
    pub dispatch: Vec<String>,
}

pub(crate) fn export_typescript(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    VideoContribution::export_all(config)?;
    TriangleProgram::export_all(config)?;
    VideoProgram::export_all(config)
}
