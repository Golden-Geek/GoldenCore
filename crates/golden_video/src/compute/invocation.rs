use std::{
    collections::{BTreeMap, HashMap},
    rc::{Rc, Weak},
    sync::Arc,
};

use crate::{AlphaMode, ColorEncoding, Extent2D, PassId, TextureDescriptor, runtime::ProjectEpoch};

use super::{Access, Binding, ComputeError, ComputeProgram, ComputeResource, Prepared, PreparedPass};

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

    /// The render pass must declare this exact extent, format and color contract.
    pub fn output_descriptor(&self) -> TextureDescriptor {
        self.descriptor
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

#[derive(Default)]
pub(super) struct UniformState(Option<Uniforms>);

impl UniformState {
    pub(super) fn update(&mut self, invocation: &ComputeInvocation, mut write: impl FnMut(usize, &[u8])) {
        if self
            .0
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(previous, &invocation.uniforms))
        {
            return;
        }
        for (&index, data) in invocation.uniforms.iter() {
            if self
                .0
                .as_ref()
                .is_none_or(|previous| previous.get(&index) != Some(data))
            {
                write(index, data);
            }
        }
        self.0 = Some(invocation.uniforms.clone());
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct InstanceKey {
    project: ProjectEpoch,
    pass: PassId,
    program: usize,
    output: usize,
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
        };
        if let Some(instance) = self.0.get(&key).and_then(Weak::upgrade) {
            return Ok(instance);
        }
        let instance = Rc::new(create()?);
        self.0.insert(key, Rc::downgrade(&instance));
        Ok(instance)
    }
}
