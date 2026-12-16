use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Persistent compute texture formats supported by both backends.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ComputeFormat {
    /// One 32-bit floating-point component for simulation state.
    R32Float,
    /// Four 8-bit normalized linear components.
    Rgba8Unorm,
    /// Four half-precision floating-point components for linear HDR output.
    Rgba16Float,
}

/// Allocation owned by one instance of a compute program.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ComputeResource {
    /// A storage buffer, exposed as a WGSL runtime-sized array.
    StorageBuffer {
        /// Size in bytes, a multiple of the shader array's stride.
        bytes: u32,
    },
    /// Host-updated uniform data with an exact 16-byte-aligned footprint.
    UniformBuffer {
        /// Size in bytes.
        bytes: u32,
    },
    /// A single-level, single-sample 2D texture.
    Texture {
        /// Width in texels.
        width: u32,
        /// Height in texels.
        height: u32,
        /// Storage and sampling format.
        format: ComputeFormat,
    },
}

/// One compute dispatch. Bindings may refer to different resources in different passes.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputePass {
    /// Name of the WGSL compute entry point.
    pub entry: String,
    /// Dispatch counts in workgroups.
    pub workgroups: [u32; 3],
    /// Map of group-zero binding numbers to indices in the resource list.
    pub bindings: BTreeMap<u32, usize>,
}

/// Resource table and ordered dispatch lists for one simulation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputeDefinition {
    /// Resources shared by the dispatches in this instance.
    pub resources: Vec<ComputeResource>,
    /// Dispatches that initialize or restore all authored simulation state.
    pub reset: Vec<ComputePass>,
    /// Dispatches that advance the simulation and produce the current output.
    pub step: Vec<ComputePass>,
}
