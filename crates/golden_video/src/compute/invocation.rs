use std::{
    collections::{BTreeMap, HashMap},
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
};

use crate::{AlphaMode, ColorEncoding, Extent2D, PassId, TextureDescriptor, TextureId, runtime::ProjectEpoch};

use super::{Access, Binding, ComputeError, ComputeProgram, ComputeResource, Prepared, PreparedPass};

#[cfg(test)]
#[path = "tests/live_uniform.rs"]
mod tests;

#[cfg(feature = "extensions")]
use {golden_extensions::WireCounter, golden_io::RevisionGuard};

/// One render-plan invocation with immutable authored uniform values.
#[derive(Clone, Debug)]
pub struct ComputeInvocation {
    pub(super) program: ComputeProgram,
    pub(super) output: usize,
    descriptor: TextureDescriptor,
    uniforms: Uniforms,
    primary_ticks: bool,
    /// Freeze step dispatches while allowing initial state and explicit resets.
    pub paused: bool,
    /// Advance this revision to reinitialize state at the next content tick.
    pub reset_revision: u64,
    texture_input: Option<(usize, TextureId)>,
    live_uniform: Option<(usize, LiveUniform)>,
    #[cfg(feature = "extensions")]
    owner: Option<(WireCounter, RevisionGuard)>,
}

impl ComputeInvocation {
    /// Select a persistent color texture written by both phases as the compositing output.
    /// The shader must write linear premultiplied RGBA values to it.
    pub fn new(program: ComputeProgram, output: usize) -> Result<Self, ComputeError> {
        let invalid =
            || ComputeError::Definition("Compute output must be an RGBA texture written by both reset and step".into());
        let Some(ComputeResource::Texture { width, height, format }) = program.0.resources.get(output).copied() else {
            return Err(invalid());
        };
        let format = format.video().ok_or_else(invalid)?;
        let writes_output = |passes: &[PreparedPass]| {
            passes.iter().any(|pass| {
                pass.bindings
                    .iter()
                    .any(|bind| bind.resource == output && matches!(bind.access, Access::WriteTexture(_)))
            })
        };
        if !writes_output(&program.0.reset) || !writes_output(&program.0.step) {
            return Err(invalid());
        }
        let uniforms = program
            .0
            .resources
            .iter()
            .enumerate()
            .filter_map(|(index, resource)| match resource {
                ComputeResource::UniformBuffer { bytes } => Some((index, vec![0; *bytes as usize].into_boxed_slice())),
                _ => None,
            })
            .collect();
        Ok(Self {
            program,
            output,
            descriptor: TextureDescriptor {
                extent: Extent2D::new(width, height).expect("validated non-empty compute extent"),
                format,
                color_encoding: ColorEncoding::Linear,
                alpha_mode: AlphaMode::Premultiplied,
            },
            uniforms: Arc::new(uniforms),
            primary_ticks: false,
            paused: false,
            reset_revision: 0,
            texture_input: None,
            live_uniform: None,
            #[cfg(feature = "extensions")]
            owner: None,
        })
    }

    /// Advance on the runtime's primary content ticks. Output-only cadences sample
    /// the held result so subscribing at another rate cannot accelerate the simulation.
    pub fn on_primary_ticks(mut self) -> Self {
        self.primary_ticks = true;
        self
    }

    pub(crate) fn uses_primary_ticks(&self) -> bool {
        self.primary_ticks
    }

    #[cfg(feature = "extensions")]
    pub(crate) fn set_owner(&mut self, generation: WireCounter, guard: RevisionGuard) {
        self.owner = Some((generation, guard));
    }

    #[cfg(feature = "extensions")]
    pub(crate) fn owner_guard(&self) -> Option<&RevisionGuard> {
        self.owner.as_ref().map(|(_, guard)| guard)
    }

    /// Edit a full uniform block in this invocation. Cloned invocations preserve their values.
    pub fn set_uniform(&mut self, index: usize, data: &[u8]) -> Result<(), ComputeError> {
        self.program.validate_uniform(index, data.len())?;
        if self.uniforms[&index].as_ref() != data {
            Arc::make_mut(&mut self.uniforms)
                .get_mut(&index)
                .expect("validated uniform index")
                .copy_from_slice(data);
        }
        Ok(())
    }

    /// Attach transient CPU input to an already prepared simulation without rebuilding its render plan.
    pub fn set_live_uniform(&mut self, index: usize, input: LiveUniform) -> Result<(), ComputeError> {
        self.program.validate_uniform(index, input.bytes)?;
        self.live_uniform = Some((index, input));
        Ok(())
    }

    /// The render pass must declare this exact extent, format and color contract.
    pub fn output_descriptor(&self) -> TextureDescriptor {
        self.descriptor
    }

    #[cfg(feature = "extensions")]
    pub(crate) fn at_extent(
        &self,
        extent: Extent2D,
        resolution: &crate::extension::VideoResolution,
        input: Option<usize>,
        budget: u64,
    ) -> Result<Self, ComputeError> {
        let program = self.program.at_extent(extent, resolution, self.output, input, budget)?;
        let mut invocation = Self::new(program, self.output)?.on_primary_ticks();
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&extent.width().to_le_bytes());
        bytes[4..8].copy_from_slice(&extent.height().to_le_bytes());
        invocation.set_uniform(resolution.uniform, &bytes)?;
        Ok(invocation)
    }

    #[cfg(feature = "extensions")]
    pub(crate) fn program_is_shared(&self) -> bool {
        self.program.is_shared()
    }

    /// Copy an upstream render target to a read-only slot on the same GPU before dispatch.
    pub fn set_texture_input(&mut self, slot: usize, source: TextureId) -> Result<(), ComputeError> {
        let valid = self
            .program
            .0
            .reset
            .iter()
            .chain(&self.program.0.step)
            .flat_map(|pass| &pass.bindings)
            .filter(|binding| binding.resource == slot)
            .all(|binding| matches!(binding.access, Access::ReadTexture));
        if !valid || self.texture_input_descriptor(slot).is_none() {
            return Err(ComputeError::Definition(
                "Compute input requires a read-only color texture".into(),
            ));
        }
        self.texture_input = Some((slot, source));
        Ok(())
    }

    pub(crate) fn texture_input(&self) -> Option<(usize, TextureId)> {
        self.texture_input
    }

    pub(crate) fn texture_input_descriptor(&self, slot: usize) -> Option<TextureDescriptor> {
        let ComputeResource::Texture { width, height, format } = *self.program.0.resources.get(slot)? else {
            return None;
        };
        Some(TextureDescriptor {
            extent: Extent2D::new(width, height).ok()?,
            format: format.video()?,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        })
    }

    pub(crate) fn texture_bytes(&self) -> u64 {
        self.program
            .0
            .resources
            .iter()
            .filter_map(|resource| match resource {
                ComputeResource::Texture { .. } => resource.bytes(),
                _ => None,
            })
            .sum()
    }

    pub(crate) fn buffer_bytes(&self) -> u64 {
        self.program.resource_bytes() - self.texture_bytes()
    }

    pub(crate) fn max_texture_dimension(&self) -> u32 {
        self.program
            .0
            .resources
            .iter()
            .filter_map(|resource| match resource {
                ComputeResource::Texture { width, height, .. } => Some((*width).max(*height)),
                _ => None,
            })
            .max()
            .unwrap_or_default()
    }

    pub(crate) fn program_identity(&self) -> usize {
        Arc::as_ptr(&self.program.0) as usize
    }

    pub(crate) fn metadata_bytes(&self) -> Option<usize> {
        self.uniforms.values().try_fold(0usize, |total, data| {
            total
                .checked_add(size_of::<(usize, Box<[u8]>)>())?
                .checked_add(data.len())
        })
    }

    pub(crate) fn program_metadata_bytes(&self) -> Option<usize> {
        let program = &self.program.0;
        let mut bytes = size_of::<Prepared>()
            .checked_add(program.resources.capacity().checked_mul(size_of::<ComputeResource>())?)?;
        #[cfg(feature = "wgpu-backend")]
        {
            bytes = bytes.checked_add(program.source.len())?;
        }
        for passes in [&program.reset, &program.step] {
            bytes = bytes.checked_add(passes.capacity().checked_mul(size_of::<PreparedPass>())?)?;
            for pass in passes {
                bytes = bytes.checked_add(pass.bindings.capacity().checked_mul(size_of::<Binding>())?)?;
                #[cfg(feature = "wgpu-backend")]
                {
                    bytes = bytes.checked_add(pass.entry.capacity())?;
                }
                #[cfg(all(windows, feature = "d3d11"))]
                {
                    bytes = bytes.checked_add(pass.bytecode.len())?;
                }
            }
        }
        Some(bytes)
    }
}

type Uniforms = Arc<BTreeMap<usize, Box<[u8]>>>;

/// One fixed-size uniform stream shared by an input producer and the renderer.
#[derive(Clone)]
pub struct LiveUniform {
    bytes: usize,
    neutral: Arc<[u8]>,
    state: Arc<Mutex<UniformFrame>>,
}

#[derive(Clone)]
struct UniformFrame {
    data: Arc<[u8]>,
    valid: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    published: bool,
}

impl std::fmt::Debug for LiveUniform {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveUniform")
            .field("bytes", &self.bytes)
            .finish_non_exhaustive()
    }
}

impl LiveUniform {
    /// Create a transient uniform block up to the compute API's 4096-byte limit.
    pub fn new(bytes: usize) -> Result<Self, ComputeError> {
        if !(16..=4096).contains(&bytes) || !bytes.is_multiple_of(16) {
            return Err(ComputeError::Definition("Invalid transient uniform size".into()));
        }
        let neutral: Arc<[u8]> = vec![0; bytes].into();
        Ok(Self {
            bytes,
            state: Arc::new(Mutex::new(UniformFrame {
                data: neutral.clone(),
                valid: None,
                published: false,
            })),
            neutral,
        })
    }

    /// Publish input for the next primary tick. Readers only observe complete blocks.
    pub fn publish(&self, data: Vec<u8>) -> Result<(), ComputeError> {
        self.publish_frame(data, None)
    }

    /// Publish input which returns to zeroes when its lifetime ends. The predicate
    /// runs on the render worker and must only read nonblocking lifetime signals.
    pub fn publish_while(
        &self,
        data: Vec<u8>,
        valid: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<(), ComputeError> {
        self.publish_frame(data, Some(Arc::new(valid)))
    }

    fn publish_frame(
        &self,
        data: Vec<u8>,
        valid: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), ComputeError> {
        if data.len() != self.bytes {
            return Err(ComputeError::Definition(
                "Invalid transient uniform payload size".into(),
            ));
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| ComputeError::Backend("Transient uniform is unavailable".into()))?;
        *state = UniformFrame {
            data: data.into(),
            valid,
            published: true,
        };
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct UniformState {
    authored: Option<Uniforms>,
    live: Option<Arc<[u8]>>,
}

impl UniformState {
    pub(super) fn update(&mut self, invocation: &ComputeInvocation, mut write: impl FnMut(usize, &[u8])) -> bool {
        if !self
            .authored
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(previous, &invocation.uniforms))
        {
            for (&index, data) in invocation.uniforms.iter() {
                if invocation.live_uniform.as_ref().is_some_and(|(slot, _)| *slot == index) {
                    continue;
                }
                if self
                    .authored
                    .as_ref()
                    .is_none_or(|previous| previous.get(&index) != Some(data))
                {
                    write(index, data);
                }
            }
            self.authored = Some(invocation.uniforms.clone());
        }
        let Some((index, input)) = &invocation.live_uniform else {
            return false;
        };
        let frame = match input.state.lock() {
            Ok(state) => state.clone(),
            Err(_) => return false,
        };
        let data = if frame.valid.is_none_or(|valid| valid()) {
            frame.data
        } else {
            input.neutral.clone()
        };
        if self.live.as_ref().is_some_and(|current| Arc::ptr_eq(current, &data)) {
            return false;
        }
        write(*index, &data);
        self.live = Some(data);
        frame.published
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct InstanceKey {
    project: ProjectEpoch,
    pass: PassId,
    program: usize,
    output: usize,
    #[cfg(feature = "extensions")]
    owner: Option<WireCounter>,
}

/// Weak per-device lookup. Only admitted render generations own a physical instance.
pub(crate) struct InstanceCache<T>(HashMap<InstanceKey, Weak<T>>);

impl<T> Default for InstanceCache<T> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<T> InstanceCache<T> {
    pub(crate) fn prune(&mut self) {
        self.0.retain(|_, entry| entry.strong_count() != 0);
    }

    pub(crate) fn prepare<E>(
        &mut self,
        project: ProjectEpoch,
        pass: PassId,
        invocation: &ComputeInvocation,
        create: impl FnOnce() -> Result<T, E>,
    ) -> Result<Rc<T>, E> {
        let key = InstanceKey {
            project,
            pass,
            program: invocation.program_identity(),
            output: invocation.output,
            #[cfg(feature = "extensions")]
            owner: invocation.owner.as_ref().map(|(generation, _)| *generation),
        };
        if let Some(instance) = self.0.get(&key).and_then(Weak::upgrade) {
            return Ok(instance);
        }
        let instance = Rc::new(create()?);
        self.0.insert(key, Rc::downgrade(&instance));
        Ok(instance)
    }
}
