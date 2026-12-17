//! Validated, ordered compute passes with instance-owned GPU resources.

use std::{collections::BTreeMap, sync::Arc};

use naga::{AddressSpace, ArraySize, ImageClass, ImageDimension, ScalarKind, ShaderStage, StorageAccess, TypeInner};
use thiserror::Error;

pub use crate::compute_declaration::{ComputeDefinition, ComputeFormat, ComputePass, ComputeResource};
use crate::{PixelFormat, procedure::clock::Work};

#[cfg(all(windows, feature = "d3d11"))]
pub mod d3d11;
mod invocation;
#[cfg(feature = "wgpu-backend")]
pub mod portable;

pub(crate) use invocation::InstanceCache;
use invocation::UniformState;
pub use invocation::{ComputeInvocation, LiveUniform};

const MAX_RESOURCES: usize = 32;
const MAX_PASSES: usize = 16;
const MAX_INVOCATIONS_PER_PHASE: u64 = 32 * 1024 * 1024;
const MAX_BUFFER_BYTES: u32 = 64 * 1024 * 1024;
const MAX_TEXTURE_DIMENSION: u32 = 8192;

impl ComputeFormat {
    fn video(self) -> Option<PixelFormat> {
        match self {
            Self::R32Float => None,
            Self::Rgba8Unorm => Some(PixelFormat::Rgba8Unorm),
            Self::Rgba16Float => Some(PixelFormat::Rgba16Float),
        }
    }

    fn naga(self) -> naga::StorageFormat {
        match self {
            Self::R32Float => naga::StorageFormat::R32Float,
            Self::Rgba8Unorm => naga::StorageFormat::Rgba8Unorm,
            Self::Rgba16Float => naga::StorageFormat::Rgba16Float,
        }
    }

    fn bytes(self) -> u64 {
        match self {
            Self::R32Float | Self::Rgba8Unorm => 4,
            Self::Rgba16Float => 8,
        }
    }
}

impl ComputeResource {
    fn bytes(self) -> Option<u64> {
        match self {
            Self::StorageBuffer { bytes } if (4..=MAX_BUFFER_BYTES).contains(&bytes) && bytes.is_multiple_of(4) => {
                Some(u64::from(bytes))
            }
            Self::UniformBuffer { bytes } if (16..=4096).contains(&bytes) && bytes.is_multiple_of(16) => {
                Some(u64::from(bytes))
            }
            Self::Texture { width, height, format }
                if (1..=MAX_TEXTURE_DIMENSION).contains(&width) && (1..=MAX_TEXTURE_DIMENSION).contains(&height) =>
            {
                Some(u64::from(width) * u64::from(height) * format.bytes())
            }
            _ => None,
        }
    }
}

/// Admission or backend failure for a compute chain.
#[derive(Debug, Error)]
pub enum ComputeError {
    /// Shader syntax or validation failed. Contains WGSL diagnostics.
    #[error("{0}")]
    Shader(String),
    /// The resource table or dispatch bounds are invalid.
    #[error("{0}")]
    Definition(String),
    /// A path-specific error while preparing native shaders or objects.
    #[error("{0}")]
    Backend(String),
}

/// Work recorded for one demanded content timestamp.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComputeProgress {
    /// State was initialized at a new time epoch or reset revision.
    Reset,
    /// The update passes ran once.
    Advanced,
    /// No dispatches were recorded. Consumers can reuse the current output.
    Held,
    /// The package authority retired and its retained output was cleared.
    #[cfg(feature = "extensions")]
    Revoked,
}

impl From<Work> for ComputeProgress {
    fn from(work: Work) -> Self {
        match work {
            Work::Reset => Self::Reset,
            Work::Step(_) => Self::Advanced,
            Work::Hold => Self::Held,
        }
    }
}

/// Device-independent prepared compute program. Clones share validation and native bytecode.
#[derive(Clone)]
pub struct ComputeProgram(Arc<Prepared>);

impl std::fmt::Debug for ComputeProgram {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ComputeProgram")
            .field("resource_bytes", &self.resource_bytes())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
struct Prepared {
    resources: Vec<ComputeResource>,
    reset: Vec<PreparedPass>,
    step: Vec<PreparedPass>,
    bytes: u64,
    #[cfg(feature = "wgpu-backend")]
    source: Box<str>,
}

#[derive(Clone)]
struct PreparedPass {
    #[cfg(any(feature = "extensions", feature = "wgpu-backend"))]
    entry: String,
    workgroups: [u32; 3],
    #[cfg(feature = "extensions")]
    workgroup_size: [u32; 3],
    bindings: Vec<Binding>,
    #[cfg(all(windows, feature = "d3d11"))]
    bytecode: Box<[u8]>,
}

#[derive(Clone, Copy)]
struct Binding {
    #[cfg(feature = "wgpu-backend")]
    number: u32,
    resource: usize,
    access: Access,
    #[cfg(feature = "extensions")]
    effect: naga::valid::GlobalUse,
    #[cfg(all(windows, feature = "d3d11"))]
    register: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Access {
    Uniform,
    ReadBuffer,
    WriteBuffer,
    ReadTexture,
    WriteTexture(ComputeFormat),
}

impl Access {
    fn writes(self) -> bool {
        matches!(self, Self::WriteBuffer | Self::WriteTexture(_))
    }
}

impl ComputeProgram {
    #[cfg(feature = "extensions")]
    pub(crate) fn at_extent(
        &self,
        extent: crate::Extent2D,
        resolution: &crate::extension::VideoResolution,
        output: usize,
        input: Option<usize>,
        budget: u64,
    ) -> Result<Self, ComputeError> {
        let invalid = |message: &str| ComputeError::Definition(message.into());
        let mut prepared = self.0.as_ref().clone();
        let (width, height) = (extent.width(), extent.height());
        if width.max(height) > MAX_TEXTURE_DIMENSION {
            return Err(invalid("Host-sized resources exceed the texture limit"));
        }
        let pixels = u64::from(width) * u64::from(height);
        for slot in std::iter::once(output).chain(input) {
            let Some(ComputeResource::Texture {
                width: old_width,
                height: old_height,
                ..
            }) = prepared.resources.get_mut(slot)
            else {
                return Err(invalid("Host-sized input and output must be textures"));
            };
            if (*old_width, *old_height) != (1, 1) {
                return Err(invalid("Host-sized input and output need 1 × 1 texture declarations"));
            }
            (*old_width, *old_height) = (width, height);
        }
        let mut seen = std::collections::BTreeSet::new();
        for &slot in &resolution.pixel_buffers {
            let Some(ComputeResource::StorageBuffer { bytes }) = prepared.resources.get_mut(slot) else {
                return Err(invalid("Host-sized pixel buffers must be storage buffers"));
            };
            if !seen.insert(slot) {
                return Err(invalid("Duplicate host-sized pixel buffer"));
            }
            *bytes = u32::try_from(u64::from(*bytes) * pixels)
                .map_err(|_| invalid("Host-sized storage buffer exceeds the byte limit"))?;
        }
        prepared.bytes = prepared.resources.iter().try_fold(0, |sum, resource| {
            resource
                .bytes()
                .map(|bytes| sum + bytes)
                .ok_or_else(|| invalid("Host-sized resources exceed the texture or buffer limit"))
        })?;
        if prepared.bytes > budget {
            return Err(invalid("Host-sized resources exceed the program byte budget"));
        }
        let mut used = std::collections::BTreeSet::new();
        for phase in [&mut prepared.reset, &mut prepared.step] {
            let mut invocations = 0;
            for pass in phase {
                if resolution.dispatch.contains(&pass.entry) {
                    let [x, y, z] = pass.workgroup_size;
                    if z != 1
                        || !pass
                            .bindings
                            .iter()
                            .any(|binding| binding.resource == resolution.uniform)
                    {
                        return Err(invalid("Host-sized dispatches must be 2D and read the extent uniform"));
                    }
                    used.insert(pass.entry.clone());
                    pass.workgroups = [width.div_ceil(x), height.div_ceil(y), 1];
                } else if pass
                    .bindings
                    .iter()
                    .any(|binding| binding.resource == output && binding.access.writes())
                {
                    return Err(invalid("Every output-writing dispatch must use the host extent"));
                }
                invocations += pass
                    .workgroups
                    .iter()
                    .chain(&pass.workgroup_size)
                    .map(|&size| u64::from(size))
                    .product::<u64>();
            }
            if invocations > MAX_INVOCATIONS_PER_PHASE {
                return Err(invalid("Host-sized phase exceeds its invocation budget"));
            }
        }
        if used.is_empty() || used.len() != resolution.dispatch.len() {
            return Err(invalid("Host-sized dispatch entries must exist and be distinct"));
        }
        Ok(Self(Arc::new(prepared)))
    }

    #[cfg(feature = "extensions")]
    pub(crate) fn is_shared(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }

    /// Validate trusted WGSL and prepare all referenced entry points before touching a device.
    /// `budget_bytes` is the maximum sum of the declared resource sizes for one instance.
    pub fn compile(source: &str, definition: ComputeDefinition, budget_bytes: u64) -> Result<Self, ComputeError> {
        if source.trim().is_empty() || source.len() > crate::shader::MAX_SOURCE_BYTES {
            return Err(ComputeError::Shader("Compute source is empty or too large".into()));
        }
        if !(1..=MAX_RESOURCES).contains(&definition.resources.len())
            || definition.reset.is_empty()
            || definition.step.is_empty()
            || definition.reset.len() + definition.step.len() > MAX_PASSES
        {
            return Err(ComputeError::Definition(
                "Invalid compute resource or pass count".into(),
            ));
        }
        let bytes = definition
            .resources
            .iter()
            .enumerate()
            .try_fold(0u64, |total, (index, resource)| {
                resource
                    .bytes()
                    .map(|bytes| total + bytes)
                    .ok_or_else(|| ComputeError::Definition(format!("Invalid compute resource {index}")))
            })?;
        if bytes > budget_bytes {
            return Err(ComputeError::Definition(format!(
                "Compute resources require {bytes} bytes, budget is {budget_bytes}"
            )));
        }
        let module =
            naga::front::wgsl::parse_str(source).map_err(|error| ComputeError::Shader(error.emit_to_string(source)))?;
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .map_err(|error| ComputeError::Shader(error.emit_to_string(source)))?;
        if !module.overrides.is_empty() {
            return Err(ComputeError::Definition(
                "Compute specialization overrides are unsupported".into(),
            ));
        }
        let mut layout = naga::proc::Layouter::default();
        layout
            .update(module.to_ctx())
            .map_err(|error| ComputeError::Shader(error.to_string()))?;
        let prepare = |passes: Vec<ComputePass>| {
            let mut invocations = 0;
            passes
                .into_iter()
                .map(|pass| prepare_pass(&module, &info, &layout, &definition.resources, pass, &mut invocations))
                .collect::<Result<Vec<_>, _>>()
        };
        let reset = prepare(definition.reset)?;
        let step = prepare(definition.step)?;
        Ok(Self(Arc::new(Prepared {
            resources: definition.resources,
            reset,
            step,
            bytes,
            #[cfg(feature = "wgpu-backend")]
            source: source.into(),
        })))
    }

    /// Resource bytes charged when one instance is prepared.
    pub fn resource_bytes(&self) -> u64 {
        self.0.bytes
    }

    #[cfg(feature = "extensions")]
    pub(crate) fn check_extension_flow(
        &self,
        output: usize,
        input: Option<usize>,
        feedback: &[usize],
    ) -> Result<(), ComputeError> {
        use naga::valid::GlobalUse;
        use std::collections::BTreeSet;

        let invalid = |message: String| ComputeError::Definition(message);
        let resources = &self.0.resources;
        let mut supplied: BTreeSet<_> = resources
            .iter()
            .enumerate()
            .filter_map(|(index, resource)| matches!(resource, ComputeResource::UniformBuffer { .. }).then_some(index))
            .collect();
        if let Some(input) = input {
            if input == output || !matches!(resources.get(input), Some(ComputeResource::Texture { .. })) {
                return Err(invalid(
                    "Compute texture input must name a separate declared texture".into(),
                ));
            }
            supplied.insert(input);
        }
        let feedback_set: BTreeSet<_> = feedback.iter().copied().collect();
        if feedback_set.len() != feedback.len()
            || feedback_set
                .iter()
                .any(|index| *index >= resources.len() || supplied.contains(index))
        {
            return Err(invalid("Invalid or duplicate previous-tick feedback resource".into()));
        }
        let mut used_feedback = BTreeSet::new();
        let mut reset_written = BTreeSet::new();
        for (phase, passes) in [("reset", &self.0.reset), ("step", &self.0.step)] {
            let mut written = BTreeSet::new();
            for (index, pass) in passes.iter().enumerate() {
                for binding in &pass.bindings {
                    if binding.effect.intersects(GlobalUse::READ | GlobalUse::ATOMIC)
                        && !supplied.contains(&binding.resource)
                        && !written.contains(&binding.resource)
                    {
                        if phase == "step"
                            && feedback_set.contains(&binding.resource)
                            && reset_written.contains(&binding.resource)
                        {
                            used_feedback.insert(binding.resource);
                        } else {
                            return Err(invalid(format!(
                                "{phase} dispatch {index} reads resource {} before its producer",
                                binding.resource
                            )));
                        }
                    }
                    if supplied.contains(&binding.resource) && binding.access.writes() {
                        return Err(invalid(format!(
                            "{phase} dispatch {index} has writable access to host input {}",
                            binding.resource
                        )));
                    }
                }
                written.extend(pass.bindings.iter().filter_map(|binding| {
                    binding
                        .effect
                        .intersects(GlobalUse::WRITE | GlobalUse::ATOMIC)
                        .then_some(binding.resource)
                }));
            }
            if !written.contains(&output) {
                return Err(invalid(format!("The {phase} phase must write the published texture")));
            }
            if phase == "reset" {
                reset_written = written;
            } else if used_feedback != feedback_set || !feedback_set.is_subset(&written) {
                return Err(invalid(
                    "Previous-tick feedback must be read before its first step write and updated by the step".into(),
                ));
            }
        }
        Ok(())
    }

    fn validate_uniform(&self, index: usize, length: usize) -> Result<(), ComputeError> {
        if matches!(self.0.resources.get(index), Some(ComputeResource::UniformBuffer { bytes }) if *bytes as usize == length)
        {
            Ok(())
        } else {
            Err(ComputeError::Definition(
                "The data does not match the compute uniform block".into(),
            ))
        }
    }
}

fn prepare_pass(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    layout: &naga::proc::Layouter,
    resources: &[ComputeResource],
    pass: ComputePass,
    invocation_count: &mut u64,
) -> Result<PreparedPass, ComputeError> {
    let invalid = |message: &str| ComputeError::Definition(format!("{}: {message}", pass.entry));
    let (index, entry) = module
        .entry_points
        .iter()
        .enumerate()
        .find(|(_, entry)| entry.name == pass.entry && entry.stage == ShaderStage::Compute)
        .ok_or_else(|| invalid("missing compute entry point"))?;
    if pass.workgroups.iter().any(|count| !(1..=65_535).contains(count))
        || entry.workgroup_size[2] > 64
        || entry
            .workgroup_size
            .iter()
            .map(|size| u64::from(*size))
            .product::<u64>()
            > 256
    {
        return Err(invalid("dispatch exceeds portable workgroup limits"));
    }
    *invocation_count += pass
        .workgroups
        .iter()
        .chain(&entry.workgroup_size)
        .map(|size| u64::from(*size))
        .product::<u64>();
    if *invocation_count > MAX_INVOCATIONS_PER_PHASE {
        return Err(invalid("phase exceeds its invocation budget"));
    }

    let mut bindings = Vec::new();
    let mut aliases = BTreeMap::new();
    let mut counts = [0; 5];
    for (handle, global) in module.global_variables.iter() {
        if info.get_entry_point(index)[handle].is_empty() {
            continue;
        }
        let Some(binding) = global.binding else { continue };
        if binding.group != 0 || binding.binding >= 1000 {
            return Err(invalid(
                "compute resources require group zero and binding numbers below 1000",
            ));
        }
        let resource = pass
            .bindings
            .get(&binding.binding)
            .copied()
            .ok_or_else(|| invalid(&format!("missing binding {}", binding.binding)))?;
        let access = resources
            .get(resource)
            .and_then(|resource| {
                classify(
                    *resource,
                    global.space,
                    &module.types[global.ty].inner,
                    layout[global.ty].size,
                )
            })
            .ok_or_else(|| invalid(&format!("incompatible resource for binding {}", binding.binding)))?;
        if let Some(previous_write) = aliases.insert(resource, access.writes())
            && (previous_write || access.writes())
        {
            return Err(invalid("a writable resource is bound more than once in this pass"));
        }

        let class = match access {
            Access::Uniform => 0,
            Access::ReadBuffer => 1,
            Access::WriteBuffer => 2,
            Access::ReadTexture => 3,
            Access::WriteTexture(_) => 4,
        };
        #[cfg(all(windows, feature = "d3d11"))]
        let register = match access {
            Access::Uniform => counts[0],
            Access::ReadBuffer | Access::ReadTexture => counts[1] + counts[3],
            Access::WriteBuffer | Access::WriteTexture(_) => counts[2] + counts[4],
        };
        counts[class] += 1;
        bindings.push((
            binding,
            Binding {
                resource,
                access,
                #[cfg(feature = "extensions")]
                effect: info.get_entry_point(index)[handle],
                #[cfg(feature = "wgpu-backend")]
                number: binding.binding,
                #[cfg(all(windows, feature = "d3d11"))]
                register,
            },
        ));
    }
    if bindings.len() != pass.bindings.len() {
        return Err(invalid("the dispatch includes unused shader bindings"));
    }
    if counts[0] > 8 || counts[1] + counts[2] > 8 || counts[3] > 16 || counts[4] > 4 || counts[2] + counts[4] > 8 {
        return Err(invalid("dispatch exceeds portable shader binding limits"));
    }
    #[cfg(all(windows, feature = "d3d11"))]
    let bytecode = d3d11::compile_entry(module, info, &pass.entry, &bindings)?;
    Ok(PreparedPass {
        #[cfg(any(feature = "extensions", feature = "wgpu-backend"))]
        entry: pass.entry,
        workgroups: pass.workgroups,
        #[cfg(feature = "extensions")]
        workgroup_size: entry.workgroup_size,
        bindings: bindings.into_iter().map(|(_, binding)| binding).collect(),
        #[cfg(all(windows, feature = "d3d11"))]
        bytecode,
    })
}

fn classify(resource: ComputeResource, space: AddressSpace, ty: &TypeInner, size: u32) -> Option<Access> {
    match (resource, space, ty) {
        (ComputeResource::UniformBuffer { bytes }, AddressSpace::Uniform, _)
            if u64::from(bytes) == u64::from(size).next_multiple_of(16) =>
        {
            Some(Access::Uniform)
        }
        (
            ComputeResource::StorageBuffer { bytes },
            AddressSpace::Storage { access },
            TypeInner::Array {
                size: ArraySize::Dynamic,
                stride,
                ..
            },
        ) if bytes >= *stride && bytes.is_multiple_of(*stride) => {
            if access == StorageAccess::LOAD {
                Some(Access::ReadBuffer)
            } else if access.contains(StorageAccess::STORE) {
                Some(Access::WriteBuffer)
            } else {
                None
            }
        }
        (
            ComputeResource::Texture { .. },
            AddressSpace::Handle,
            TypeInner::Image {
                dim: ImageDimension::D2,
                arrayed: false,
                class:
                    ImageClass::Sampled {
                        kind: ScalarKind::Float,
                        multi: false,
                    },
            },
        ) => Some(Access::ReadTexture),
        (
            ComputeResource::Texture { format, .. },
            AddressSpace::Handle,
            TypeInner::Image {
                dim: ImageDimension::D2,
                arrayed: false,
                class: ImageClass::Storage { format: shader, access },
            },
        ) if *shader == format.naga() && *access == StorageAccess::STORE => Some(Access::WriteTexture(format)),
        _ => None,
    }
}
