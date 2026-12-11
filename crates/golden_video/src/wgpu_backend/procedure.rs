use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use golden_time::TimeSnapshot;

use crate::plan::RasterParameters;
use crate::procedure::{
    MAX_PROCEDURE_PARAMETERS, MAX_PROCEDURE_TEXTURES, Procedure, ProcedureBlend, ProcedureProgram, WORKGROUP,
    clock::{ProcedureClock, Work},
};
use crate::runtime::{ProjectEpoch, backend::BackendError};
use crate::{Extent2D, PassId, TextureId};

type StorageKey = (ProjectEpoch, PassId, u32, u32, u32);
type StageKey = (usize, wgpu::TextureFormat, ProcedureBlend);

/// Weak indices only. The runtime owns active and completion-retained plans and their pools.
#[derive(Default)]
pub(super) struct Cache {
    storage: HashMap<StorageKey, Weak<Storage>>,
    stages: HashMap<StageKey, Weak<Stages>>,
    empty_texture: Option<wgpu::TextureView>,
}

struct Storage {
    buffer: wgpu::Buffer,
    clock: Cell<ProcedureClock>,
}

struct Stages {
    _code: ProcedureProgram,
    compute_layout: wgpu::BindGroupLayout,
    raster_layout: wgpu::BindGroupLayout,
    setup: Option<wgpu::ComputePipeline>,
    advance: wgpu::ComputePipeline,
    raster: wgpu::RenderPipeline,
}

pub(super) struct Owner {
    invocation: Procedure,
    storage: Rc<Storage>,
}

pub(super) struct Draw {
    owner: Rc<Owner>,
    stages: Rc<Stages>,
    override_prefix: Option<RasterParameters>,
    constants: wgpu::Buffer,
    compute: Option<wgpu::BindGroup>,
    raster: wgpu::BindGroup,
    target: wgpu::TextureView,
    extent: Extent2D,
}

impl Cache {
    pub fn prune(&mut self) {
        self.storage.retain(|_, storage| storage.strong_count() > 0);
        self.stages.retain(|_, stages| stages.strong_count() > 0);
    }

    pub fn owner(
        &mut self,
        device: &wgpu::Device,
        project: ProjectEpoch,
        pass: PassId,
        invocation: &Procedure,
    ) -> Rc<Owner> {
        let layout = invocation.layout;
        let key = (
            project,
            pass,
            layout.elements,
            layout.stride,
            invocation.constant_bytes(),
        );
        let storage = self.storage.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let storage = Rc::new(Storage {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Golden Video structured procedure pool"),
                    size: u64::from(layout.bytes()),
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                }),
                clock: Cell::new(ProcedureClock::default()),
            });
            self.storage.insert(key, Rc::downgrade(&storage));
            storage
        });
        Rc::new(Owner {
            invocation: invocation.clone(),
            storage,
        })
    }

    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        owner: Rc<Owner>,
        target: wgpu::TextureView,
        override_prefix: Option<RasterParameters>,
        textures: &HashMap<TextureId, wgpu::TextureView>,
    ) -> Result<Draw, BackendError> {
        let texture = target.texture();
        let format = texture.format();
        let extent = Extent2D::new(texture.width(), texture.height()).expect("valid procedure target extent");
        let invocation = &owner.invocation;
        let key = (invocation.program_identity(), format, invocation.blend);
        let stages = if let Some(stages) = self.stages.get(&key).and_then(Weak::upgrade) {
            stages
        } else {
            let stages = Rc::new(Stages::new(device, invocation, format)?);
            self.stages.insert(key, Rc::downgrade(&stages));
            stages
        };
        // Different views in one command buffer must not read the last queued write to a
        // shared uniform buffer. Only the structured pool (not uniforms) is shared.
        let constants = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Golden Video procedure draw uniforms"),
            size: u64::from(invocation.constant_bytes()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mask = invocation.wgsl().ok_or(BackendError::UnsupportedPlan)?.textures;
        if override_prefix.is_none() && mask != 0 && self.empty_texture.is_none() {
            self.empty_texture = Some(
                super::pipeline::texture(
                    device,
                    Extent2D::new(1, 1).expect("nonzero fallback extent"),
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureUsages::TEXTURE_BINDING,
                )
                .create_view(&wgpu::TextureViewDescriptor::default()),
            );
        }
        let bind = |layout, binding, mask: u16| {
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constants.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding,
                    resource: owner.storage.buffer.as_entire_binding(),
                },
            ];
            for slot in 0..MAX_PROCEDURE_TEXTURES {
                if mask & (1 << slot) != 0 {
                    let view = match invocation.compute_textures()[slot] {
                        Some(id) => textures.get(&id).ok_or(BackendError::UnsupportedPlan)?,
                        None => self.empty_texture.as_ref().expect("textured procedure fallback"),
                    };
                    entries.push(wgpu::BindGroupEntry {
                        binding: slot as u32 + 3,
                        resource: wgpu::BindingResource::TextureView(view),
                    });
                }
            }
            Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Golden Video procedure draw"),
                layout,
                entries: &entries,
            }))
        };
        let raster = bind(&stages.raster_layout, 2, 0)?;
        let compute = override_prefix
            .is_none()
            .then(|| bind(&stages.compute_layout, 1, mask))
            .transpose()?;
        Ok(Draw {
            owner,
            stages,
            override_prefix,
            constants,
            compute,
            raster,
            target,
            extent,
        })
    }
}

impl Stages {
    fn new(device: &wgpu::Device, invocation: &Procedure, format: wgpu::TextureFormat) -> Result<Self, BackendError> {
        let code = invocation.wgsl().ok_or(BackendError::UnsupportedPlan)?;
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let make_layout = |visibility, binding, read_only, mask: u16| {
            let mut entries = vec![
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility,
                    count: None,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(u64::from(invocation.constant_bytes())),
                    },
                },
                wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility,
                    count: None,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(u64::from(invocation.layout.stride)),
                    },
                },
            ];
            entries.extend(
                (0..MAX_PROCEDURE_TEXTURES)
                    .filter(|slot| mask & (1 << slot) != 0)
                    .map(|slot| wgpu::BindGroupLayoutEntry {
                        binding: slot as u32 + 3,
                        visibility,
                        count: None,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                    }),
            );
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Golden Video procedure ABI"),
                entries: &entries,
            })
        };
        let compute_layout = make_layout(wgpu::ShaderStages::COMPUTE, 1, false, code.textures);
        let raster_layout = make_layout(wgpu::ShaderStages::VERTEX_FRAGMENT, 2, true, 0);
        let pipeline = |layout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Golden Video procedure"),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            })
        };
        let compute_pipeline = pipeline(&compute_layout);
        let raster_pipeline = pipeline(&raster_layout);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Golden Video procedure"),
            source: wgpu::ShaderSource::Wgsl(code.text.as_ref().into()),
        });
        let compute = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&compute_pipeline),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let setup = code.has_setup.then(|| compute("setup"));
        let advance = compute("advance");
        let raster = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Golden Video procedure raster"),
            layout: Some(&raster_pipeline),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("pixel"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(match invocation.blend {
                        ProcedureBlend::Alpha => wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
                        ProcedureBlend::AdditiveLight => super::pipeline::ADDITIVE_LIGHT,
                        ProcedureBlend::Screen => super::pipeline::SCREEN,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(error) = pollster::block_on(errors.pop()) {
            eprintln!("[golden-video] rejected GPU procedure pipeline: {error}");
            return Err(BackendError::UnsupportedPlan);
        }
        Ok(Self {
            _code: invocation.program.clone(),
            compute_layout,
            raster_layout,
            setup,
            advance,
            raster,
        })
    }
}

impl Draw {
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, time: TimeSnapshot) {
        let invocation = &self.owner.invocation;
        let mut clock = self.owner.storage.clock.get();
        let work = if self.compute.is_some() {
            let work = clock.sample(time, invocation.paused, invocation.reset_revision);
            self.owner.storage.clock.set(clock);
            work
        } else {
            if !clock.ready() {
                super::pipeline::clear(encoder, &self.target, wgpu::Color::TRANSPARENT);
                return;
            }
            Work::Hold
        };
        let dt = if let Work::Step(ns) = work {
            ns as f32 * 1.0e-9
        } else {
            0.0
        };
        let mut registers = [[0f32; 4]; 2 + MAX_PROCEDURE_PARAMETERS];
        registers[0] = [
            self.extent.width() as f32,
            self.extent.height() as f32,
            dt,
            (work == Work::Reset) as u8 as f32,
        ];
        registers[1] = [
            invocation.layout.elements as f32,
            time.show_position().as_nanos() as f32 * 1.0e-9,
            clock.elapsed_ns() as f32 * 1.0e-9,
            0.0,
        ];
        registers[2..2 + invocation.parameter_count()].copy_from_slice(&invocation.parameters);
        if let Some(prefix) = &self.override_prefix {
            prefix.apply(&mut registers[2..]);
        }
        let mut bytes = [0u8; (2 + MAX_PROCEDURE_PARAMETERS) * 16];
        for (destination, value) in bytes.chunks_exact_mut(4).zip(registers.iter().flatten()) {
            destination.copy_from_slice(&value.to_le_bytes());
        }
        queue.write_buffer(&self.constants, 0, &bytes[..invocation.constant_bytes() as usize]);
        if let Some(bindings) = &self.compute
            && work != Work::Hold
        {
            let dispatch = |encoder: &mut wgpu::CommandEncoder, pipeline, count| {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bindings, &[]);
                pass.dispatch_workgroups(count, 1, 1);
            };
            if let Some(setup) = &self.stages.setup {
                dispatch(encoder, setup, 1);
            }
            dispatch(
                encoder,
                &self.stages.advance,
                invocation.layout.elements.div_ceil(WORKGROUP),
            );
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.stages.raster);
        pass.set_bind_group(0, &self.raster, &[]);
        pass.draw(0..invocation.layout.vertices, 0..invocation.layout.elements);
    }
}
