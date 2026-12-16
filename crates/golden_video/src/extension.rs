//! Portable video package declarations and optional backend preparation.

use golden_extensions::PackagePath;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::compute_declaration::{ComputeDefinition, ComputeFormat, ComputePass, ComputeResource};

#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
mod prepared;
#[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
pub use prepared::{PreparedVideoProgram, VideoProgramError};

/// Data on a package's video contribution. References are package-relative.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoContribution {
    /// Path to a checked video program description in the package.
    #[ts(type = "string")]
    pub program: PackagePath,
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
}

pub(crate) fn export_typescript(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    VideoContribution::export_all(config)?;
    VideoProgram::export_all(config)
}
