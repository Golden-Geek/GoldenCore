//! Record a prepared compute program on the worker's wgpu encoder and device.

use golden_time::TimeSnapshot;

use super::{
    Access, ComputeError, ComputeFormat, ComputeInvocation, ComputeProgram, ComputeProgress, ComputeResource,
    PreparedPass, UniformState,
};
use crate::procedure::clock::{ProcedureClock, Work};

/// Physical resources and reusable dispatches belonging to one wgpu simulation instance.
pub struct PortableCompute {
    program: ComputeProgram,
    resources: Vec<Resource>,
    reset: Vec<Dispatch>,
    step: Vec<Dispatch>,
    clock: ProcedureClock,
    uniforms: UniformState,
    force_step: bool,
    #[cfg(feature = "extensions")]
    revoked: bool,
}

enum Resource {
    Buffer(wgpu::Buffer),
    Texture {
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    },
}

struct Dispatch {
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    workgroups: [u32; 3],
}

impl PortableCompute {
    /// Allocate resources and prepare pipelines on the same device as the existing render worker.
    pub fn new(device: &wgpu::Device, program: ComputeProgram) -> Result<Self, ComputeError> {
        Self::allocate(device, program, None)
    }

    fn allocate(
        device: &wgpu::Device,
        program: ComputeProgram,
        clear_output: Option<usize>,
    ) -> Result<Self, ComputeError> {
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let resources: Vec<_> = program
            .0
            .resources
            .iter()
            .enumerate()
            .map(|(index, spec)| Resource::allocate(device, *spec, clear_output == Some(index)))
            .collect();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Golden compute chain"),
            source: wgpu::ShaderSource::Wgsl(program.0.source.as_ref().into()),
        });
        let prepare = |passes: &[PreparedPass]| {
            passes
                .iter()
                .map(|pass| Dispatch::new(device, &module, pass, &resources))
                .collect()
        };
        let reset = prepare(&program.0.reset);
        let step = prepare(&program.0.step);
        let validation = pollster::block_on(validation.pop());
        let memory = pollster::block_on(memory.pop());
        if let Some(error) = validation.or(memory) {
            return Err(ComputeError::Backend(error.to_string()));
        }
        Ok(Self {
            program,
            resources,
            reset,
            step,
            clock: ProcedureClock::default(),
            uniforms: UniformState::default(),
            force_step: false,
            #[cfg(feature = "extensions")]
            revoked: false,
        })
    }

    pub(crate) fn for_invocation(device: &wgpu::Device, invocation: &ComputeInvocation) -> Result<Self, ComputeError> {
        #[cfg(feature = "extensions")]
        if invocation.owner_guard().is_some() {
            return Self::allocate(device, invocation.program.clone(), Some(invocation.output));
        }
        Self::new(device, invocation.program.clone())
    }

    pub(crate) fn output(&self, invocation: &ComputeInvocation) -> wgpu::TextureView {
        let Resource::Texture { view, .. } = &self.resources[invocation.output] else {
            unreachable!("validated compute output");
        };
        view.clone()
    }

    pub(crate) fn supports(device: &wgpu::Device, invocation: &ComputeInvocation) -> bool {
        let limits = device.limits();
        invocation.max_texture_dimension() <= limits.max_texture_dimension_2d
            && invocation.program.0.resources.iter().all(|resource| match *resource {
                ComputeResource::StorageBuffer { bytes } => {
                    u64::from(bytes) <= limits.max_storage_buffer_binding_size
                        && u64::from(bytes) <= limits.max_buffer_size
                }
                ComputeResource::UniformBuffer { bytes } => {
                    u64::from(bytes) <= limits.max_uniform_buffer_binding_size
                        && u64::from(bytes) <= limits.max_buffer_size
                }
                ComputeResource::Texture { .. } => true,
            })
    }

    pub(crate) fn record_invocation(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        invocation: &ComputeInvocation,
        time: TimeSnapshot,
        primary: bool,
        input: Option<&wgpu::Texture>,
    ) {
        #[cfg(feature = "extensions")]
        if invocation.owner_guard().is_some_and(|guard| !guard.is_current()) {
            if !self.revoked {
                crate::wgpu_backend::clear_rgba(encoder, &self.output(invocation), wgpu::Color::TRANSPARENT);
                self.revoked = true;
            }
            return;
        }
        if invocation.uses_primary_ticks() && !primary && self.clock.ready() {
            return;
        }
        if let (Some((slot, _)), Some(input)) = (invocation.texture_input(), input) {
            let target = self.texture(slot).expect("validated input slot");
            encoder.copy_texture_to_texture(input.as_image_copy(), target.as_image_copy(), target.size());
        }
        let resources = &self.resources;
        let changed = self.uniforms.update(invocation, |index, bytes| {
            let Resource::Buffer(buffer) = &resources[index] else {
                unreachable!("validated uniform index")
            };
            queue.write_buffer(buffer, 0, bytes);
        });
        self.force_step = changed && !invocation.uses_primary_ticks();
        self.record(encoder, time, invocation.paused, invocation.reset_revision);
    }

    /// Upload one full uniform block before recording the next timestamp on this device's queue.
    pub fn write_uniform(&self, queue: &wgpu::Queue, index: usize, data: &[u8]) -> Result<(), ComputeError> {
        self.program.validate_uniform(index, data.len())?;
        let Resource::Buffer(buffer) = &self.resources[index] else {
            unreachable!("uniform resource")
        };
        queue.write_buffer(buffer, 0, data);
        Ok(())
    }

    /// Record zero or more ordered passes in a command encoder from this instance's device.
    /// The render worker must submit the encoder before presenting any consumers of the output.
    pub fn record(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        time: TimeSnapshot,
        paused: bool,
        reset_revision: u64,
    ) -> ComputeProgress {
        let mut work = self.clock.sample(time, paused, reset_revision);
        if std::mem::take(&mut self.force_step) && matches!(work, Work::Hold) {
            work = Work::Step(0);
        }
        let passes = match work {
            Work::Reset => &self.reset,
            Work::Step(_) => &self.step,
            Work::Hold => return work.into(),
        };
        for dispatch in passes {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&dispatch.pipeline);
            pass.set_bind_group(0, &dispatch.bindings, &[]);
            let [x, y, z] = dispatch.workgroups;
            pass.dispatch_workgroups(x, y, z);
        }
        work.into()
    }

    /// Borrow the native texture for the next operation on the same device without advancing it.
    pub fn texture(&self, index: usize) -> Option<&wgpu::Texture> {
        match self.resources.get(index)? {
            Resource::Texture { texture, .. } => Some(texture),
            _ => None,
        }
    }
}

impl Resource {
    fn allocate(device: &wgpu::Device, spec: ComputeResource, renderable: bool) -> Self {
        let buffer = |bytes, usage| {
            Self::Buffer(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Golden compute resource"),
                size: u64::from(bytes),
                usage,
                mapped_at_creation: false,
            }))
        };
        match spec {
            ComputeResource::StorageBuffer { bytes } => buffer(bytes, wgpu::BufferUsages::STORAGE),
            ComputeResource::UniformBuffer { bytes } => {
                buffer(bytes, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST)
            }
            ComputeResource::Texture { width, height, format } => {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Golden compute texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: format.wgpu(),
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::COPY_DST
                        | if renderable {
                            wgpu::TextureUsages::RENDER_ATTACHMENT
                        } else {
                            wgpu::TextureUsages::empty()
                        },
                    view_formats: &[],
                });
                let view = texture.create_view(&Default::default());
                Self::Texture { texture, view }
            }
        }
    }
}

impl Dispatch {
    fn new(device: &wgpu::Device, module: &wgpu::ShaderModule, pass: &PreparedPass, resources: &[Resource]) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&pass.entry),
            entries: &pass
                .bindings
                .iter()
                .map(|binding| wgpu::BindGroupLayoutEntry {
                    binding: binding.number,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: binding.access.wgpu(),
                    count: None,
                })
                .collect::<Vec<_>>(),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&pass.entry),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(&pass.entry),
            layout: Some(&pipeline_layout),
            module,
            entry_point: Some(&pass.entry),
            compilation_options: Default::default(),
            cache: None,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&pass.entry),
            layout: &layout,
            entries: &pass
                .bindings
                .iter()
                .map(|binding| wgpu::BindGroupEntry {
                    binding: binding.number,
                    resource: match &resources[binding.resource] {
                        Resource::Buffer(buffer) => buffer.as_entire_binding(),
                        Resource::Texture { view, .. } => wgpu::BindingResource::TextureView(view),
                    },
                })
                .collect::<Vec<_>>(),
        });
        Self {
            pipeline,
            bindings,
            workgroups: pass.workgroups,
        }
    }
}

impl ComputeFormat {
    fn wgpu(self) -> wgpu::TextureFormat {
        match self {
            Self::R32Float => wgpu::TextureFormat::R32Float,
            Self::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
            Self::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        }
    }
}

impl Access {
    fn wgpu(self) -> wgpu::BindingType {
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        match self {
            Self::Uniform => buffer(wgpu::BufferBindingType::Uniform),
            Self::ReadBuffer | Self::WriteBuffer => buffer(wgpu::BufferBindingType::Storage {
                read_only: self == Self::ReadBuffer,
            }),
            Self::ReadTexture => wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            Self::WriteTexture(format) => wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: format.wgpu(),
                view_dimension: wgpu::TextureViewDimension::D2,
            },
        }
    }
}
