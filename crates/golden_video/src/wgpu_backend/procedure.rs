use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use golden_time::TimeSnapshot;

use crate::plan::{ProcedureRaster, ProcedureRasterMode, RasterParameters, RasterPhase};
use crate::procedure::{
    COMPUTE_TEXTURE_START, MAX_PROCEDURE_PARAMETERS, MAX_PROCEDURE_TEXTURES, Procedure, ProcedureBlend,
    ProcedureProgram, RASTER_TEXTURE_START, WORKGROUP,
    clock::{ProcedureClock, Work},
};
use crate::runtime::{ProjectEpoch, backend::BackendError};
use crate::{Extent2D, PassId, TextureId};
mod weighted;

type StorageKey = (ProjectEpoch, PassId, u32, u32, u32, Option<(usize, u64)>);
type StageKey = (
    usize,
    wgpu::TextureFormat,
    ProcedureBlend,
    Option<ProcedureRasterMode>,
    bool,
);
type Surfaces = [wgpu::TextureView; 2];
const SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

/// Weak indices only. The runtime owns active and completion-retained plans and their pools.
#[derive(Default)]
pub(super) struct Cache {
    storage: HashMap<StorageKey, Weak<Storage>>,
    stages: HashMap<StageKey, Weak<Stages>>,
    empty_texture: Option<wgpu::TextureView>,
    depth: HashMap<Extent2D, Weak<wgpu::TextureView>>,
    surfaces: HashMap<Extent2D, Weak<Surfaces>>,
    weighted: HashMap<(Extent2D, wgpu::TextureFormat), Weak<weighted::Weighted>>,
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
    raster: Option<wgpu::RenderPipeline>,
    lighting: Option<wgpu::RenderPipeline>,
    transparent: Option<wgpu::RenderPipeline>,
}

pub(super) struct Owner {
    invocation: Procedure,
    storage: Rc<Storage>,
}

pub(super) struct Draw {
    phase: RasterPhase,
    owner: Rc<Owner>,
    stages: Rc<Stages>,
    override_prefix: Option<RasterParameters>,
    viewport: Option<[u32; 4]>,
    frame: Option<std::sync::Arc<dyn crate::procedure::ProcedureFrameParameters>>,
    constants: wgpu::Buffer,
    compute: Option<wgpu::BindGroup>,
    raster: wgpu::BindGroup,
    lighting: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    transparent: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    target: wgpu::TextureView,
    extent: Extent2D,
}

pub(super) struct Batch {
    clock: Option<crate::plan::RasterClock>,
    draws: Vec<Draw>,
    target: wgpu::TextureView,
    depth: Option<Rc<wgpu::TextureView>>,
    surfaces: Option<Rc<Surfaces>>,
    weighted: Option<Rc<weighted::Weighted>>,
    clear: wgpu::Color,
    vertices: u32,
}

pub(super) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

impl Cache {
    pub fn prune(&mut self) {
        self.storage.retain(|_, storage| storage.strong_count() > 0);
        self.stages.retain(|_, stages| stages.strong_count() > 0);
        self.depth.retain(|_, depth| depth.strong_count() > 0);
        self.surfaces.retain(|_, views| views.strong_count() > 0);
        self.weighted.retain(|_, weighted| weighted.strong_count() > 0);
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
            invocation.storage_owner(),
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
        self.prepare_draw(device, owner, target, override_prefix, textures, None, None)
    }

    pub fn batch(
        &mut self,
        device: &wgpu::Device,
        owners: &HashMap<TextureId, Rc<Owner>>,
        target: wgpu::TextureView,
        draw: &ProcedureRaster,
        textures: &HashMap<TextureId, wgpu::TextureView>,
    ) -> Result<Batch, BackendError> {
        let extent = Extent2D::new(target.texture().width(), target.texture().height()).expect("validated target");
        let surfaces = draw.deferred.then(|| {
            self.surfaces.get(&extent).and_then(Weak::upgrade).unwrap_or_else(|| {
                let pair = Rc::new(std::array::from_fn(|_| {
                    super::pipeline::texture(device, extent, SURFACE_FORMAT, wgpu::TextureUsages::TEXTURE_BINDING)
                        .create_view(&wgpu::TextureViewDescriptor::default())
                }));
                self.surfaces.insert(extent, Rc::downgrade(&pair));
                pair
            })
        });
        let mut draws = Vec::with_capacity(draw.sources.len() * draw.tile_count());
        for (index, tile) in draw.tiles.iter().enumerate() {
            let viewport = draw.viewport(extent, index);
            for source in draw.sources.iter() {
                let owner = owners.get(source).cloned().ok_or(BackendError::UnsupportedPlan)?;
                let mut prepared = self.prepare_draw(
                    device,
                    owner,
                    target.clone(),
                    Some(tile.parameters.clone()),
                    textures,
                    Some(draw),
                    surfaces.as_deref().filter(|_| draws.is_empty()),
                )?;
                prepared.frame = tile.frame.clone();
                prepared.phase = draw.first_phase();
                if draw.tile_count() > 1 {
                    prepared.viewport = Some(viewport);
                    prepared.extent = Extent2D::new(viewport[2], viewport[3]).expect("validated tile");
                }
                draws.push(prepared);
            }
        }
        let depth = draw.mode.uses_depth().then(|| {
            self.depth.get(&extent).and_then(Weak::upgrade).unwrap_or_else(|| {
                let depth = Rc::new(
                    super::pipeline::texture(device, extent, DEPTH_FORMAT, wgpu::TextureUsages::empty())
                        .create_view(&wgpu::TextureViewDescriptor::default()),
                );
                self.depth.insert(extent, Rc::downgrade(&depth));
                depth
            })
        });
        let weighted = if draw.mode.weighted() {
            let key = (extent, target.texture().format());
            Some(if let Some(shared) = self.weighted.get(&key).and_then(Weak::upgrade) {
                shared
            } else {
                let shared = Rc::new(weighted::Weighted::new(device, extent, key.1)?);
                self.weighted.insert(key, Rc::downgrade(&shared));
                shared
            })
        } else {
            None
        };
        Ok(Batch {
            clock: draw.update_rate().map(crate::plan::RasterClock::new),
            draws,
            target,
            depth,
            surfaces,
            weighted,
            vertices: draw.vertices,
            clear: super::pipeline::to_wgpu_color(draw.clear),
        })
    }

    fn prepare_draw(
        &mut self,
        device: &wgpu::Device,
        owner: Rc<Owner>,
        target: wgpu::TextureView,
        override_prefix: Option<RasterParameters>,
        textures: &HashMap<TextureId, wgpu::TextureView>,
        batch: Option<&ProcedureRaster>,
        lighting_inputs: Option<&Surfaces>,
    ) -> Result<Draw, BackendError> {
        let texture = target.texture();
        let format = texture.format();
        let extent = Extent2D::new(texture.width(), texture.height()).expect("valid procedure target extent");
        let invocation = &owner.invocation;
        // Compute-only owners never render to their placeholder target. A later
        // depth-writing view must compile against its actual attachment layout.
        let mode = (batch.is_some() || override_prefix.is_some() || invocation.raster_enabled)
            .then(|| batch.map_or(ProcedureRasterMode::BlendedTriangles, |draw| draw.mode));
        let deferred = batch.is_some_and(|draw| draw.deferred);
        let key = (invocation.program_identity(), format, invocation.blend, mode, deferred);
        let stages = if let Some(stages) = self.stages.get(&key).and_then(Weak::upgrade) {
            stages
        } else {
            let stages = Rc::new(Stages::new(device, invocation, format, mode, deferred)?);
            self.stages.insert(key, Rc::downgrade(&stages));
            stages
        };
        // Different views in one command buffer must not read the last queued write to a
        // shared uniform buffer. Only the structured pool (not uniforms) is shared.
        let make_constants = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Golden Video procedure draw uniforms"),
                size: u64::from(invocation.constant_bytes()),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let code = invocation.wgsl().ok_or(BackendError::UnsupportedPlan)?;
        if (code.textures | code.raster_textures) != 0 && self.empty_texture.is_none() {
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
        let bind = |constants: &wgpu::Buffer,
                    layout,
                    binding,
                    start,
                    mask: u16,
                    inputs: &[Option<TextureId>; MAX_PROCEDURE_TEXTURES],
                    surfaces: Option<&Surfaces>| {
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
                    let view = match (inputs[slot], surfaces) {
                        (Some(id), _) => textures.get(&id).ok_or(BackendError::UnsupportedPlan)?,
                        (None, Some(pair)) if matches!(slot, 1 | 2) => &pair[slot - 1],
                        _ => self.empty_texture.as_ref().expect("textured procedure fallback"),
                    };
                    entries.push(wgpu::BindGroupEntry {
                        binding: slot as u32 + start,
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
        let raster_bindings = |constants: &wgpu::Buffer, surfaces: Option<&Surfaces>| {
            bind(
                constants,
                &stages.raster_layout,
                2,
                RASTER_TEXTURE_START,
                code.raster_textures,
                batch.map_or(&[None; MAX_PROCEDURE_TEXTURES], |draw| &draw.textures),
                surfaces,
            )
        };
        let constants = make_constants();
        let raster = raster_bindings(&constants, None)?;
        let lighting = if let Some(inputs) = lighting_inputs {
            let buffer = make_constants();
            let bindings = raster_bindings(&buffer, Some(inputs))?;
            Some((buffer, bindings))
        } else {
            None
        };
        let transparent = if stages.transparent.is_some() {
            let buffer = make_constants();
            let bindings = raster_bindings(&buffer, None)?;
            Some((buffer, bindings))
        } else {
            None
        };
        let compute = override_prefix
            .is_none()
            .then(|| {
                bind(
                    &constants,
                    &stages.compute_layout,
                    1,
                    COMPUTE_TEXTURE_START,
                    code.textures,
                    invocation.compute_textures(),
                    None,
                )
            })
            .transpose()?;
        Ok(Draw {
            phase: RasterPhase::Direct,
            owner,
            stages,
            override_prefix,
            viewport: None,
            frame: None,
            constants,
            compute,
            raster,
            lighting,
            transparent,
            target,
            extent,
        })
    }
}

impl Stages {
    fn new(
        device: &wgpu::Device,
        invocation: &Procedure,
        format: wgpu::TextureFormat,
        mode: Option<ProcedureRasterMode>,
        deferred: bool,
    ) -> Result<Self, BackendError> {
        let depth = mode.is_some_and(ProcedureRasterMode::uses_depth);
        let code = invocation.wgsl().ok_or(BackendError::UnsupportedPlan)?;
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let make_layout = |visibility, binding, read_only, start, mask: u16| {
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
                        binding: slot as u32 + start,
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
        let compute_layout = make_layout(
            wgpu::ShaderStages::COMPUTE,
            1,
            false,
            COMPUTE_TEXTURE_START,
            code.textures,
        );
        let raster_layout = make_layout(
            wgpu::ShaderStages::VERTEX_FRAGMENT,
            2,
            true,
            RASTER_TEXTURE_START,
            code.raster_textures,
        );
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
        let make_raster = |mode: ProcedureRasterMode, phase: RasterPhase| {
            let targets = [Some(wgpu::ColorTargetState {
                format,
                blend: if phase == RasterPhase::Additive {
                    Some(super::pipeline::ADDITIVE_LIGHT)
                } else {
                    (!depth).then(|| match invocation.blend {
                        ProcedureBlend::Alpha => wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
                        ProcedureBlend::AdditiveLight => super::pipeline::ADDITIVE_LIGHT,
                        ProcedureBlend::Screen => super::pipeline::SCREEN,
                    })
                },
                write_mask: wgpu::ColorWrites::ALL,
            })];
            let weighted = weighted::targets();
            let surfaces = [SURFACE_FORMAT; 2].map(|format| {
                Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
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
                    targets: match phase {
                        RasterPhase::Transparent => &weighted,
                        RasterPhase::Surfaces => &surfaces,
                        _ => &targets,
                    },
                }),
                primitive: wgpu::PrimitiveState {
                    topology: if mode.is_strip() {
                        wgpu::PrimitiveTopology::TriangleStrip
                    } else {
                        wgpu::PrimitiveTopology::TriangleList
                    },
                    ..Default::default()
                },
                depth_stencil: depth.then_some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(matches!(phase, RasterPhase::Surfaces | RasterPhase::Direct)),
                    depth_compare: Some(if matches!(phase, RasterPhase::Lighting | RasterPhase::Additive) {
                        wgpu::CompareFunction::Always
                    } else {
                        wgpu::CompareFunction::Less
                    }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let raster = mode.map(|mode| {
            make_raster(
                mode,
                if mode == ProcedureRasterMode::AdditiveStrip {
                    RasterPhase::Additive
                } else if deferred {
                    RasterPhase::Surfaces
                } else {
                    RasterPhase::Direct
                },
            )
        });
        let lighting = mode
            .filter(|_| deferred)
            .map(|mode| make_raster(mode, RasterPhase::Lighting));
        let transparent = mode
            .filter(|mode| mode.weighted())
            .map(|mode| make_raster(mode, RasterPhase::Transparent));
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
            lighting,
            transparent,
        })
    }
}

impl Draw {
    fn ready(&self) -> bool {
        self.owner.invocation.current() && self.owner.storage.clock.get().ready()
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, time: TimeSnapshot) {
        let invocation = &self.owner.invocation;
        if !invocation.current() {
            super::pipeline::clear(encoder, &self.target, wgpu::Color::TRANSPARENT);
            return;
        }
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
        self.write_uniforms(queue, time, clock, work, None);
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
        if self.compute.is_some() && !invocation.raster_enabled {
            super::pipeline::clear(encoder, &self.target, wgpu::Color::TRANSPARENT);
            return;
        }
        let mut pass = raster_pass(encoder, &self.target, None, None, wgpu::Color::TRANSPARENT, None);
        self.draw(&mut pass, invocation.layout.vertices);
    }

    fn write_uniforms(
        &self,
        queue: &wgpu::Queue,
        time: TimeSnapshot,
        clock: ProcedureClock,
        work: Work,
        frame: Option<&dyn crate::procedure::ProcedureFrameParameters>,
    ) {
        let invocation = &self.owner.invocation;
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
            self.phase.register(),
        ];
        registers[2..2 + invocation.parameter_count()].copy_from_slice(&invocation.parameters);
        if let Some(prefix) = &self.override_prefix {
            prefix.apply(&mut registers[2..]);
        }
        if let Some(frame) = frame.or_else(|| {
            (self.compute.is_some() && work != Work::Hold)
                .then(|| invocation.frame_parameters.as_deref())
                .flatten()
        }) {
            frame.apply(time, &mut registers[2..2 + invocation.parameter_count()]);
        }
        let mut bytes = [0u8; (2 + MAX_PROCEDURE_PARAMETERS) * 16];
        for (destination, value) in bytes.chunks_exact_mut(4).zip(registers.iter().flatten()) {
            destination.copy_from_slice(&value.to_le_bytes());
        }
        queue.write_buffer(&self.constants, 0, &bytes[..invocation.constant_bytes() as usize]);
        if let Some((lighting, _)) = &self.lighting {
            bytes[28..32].copy_from_slice(&RasterPhase::Lighting.register().to_le_bytes());
            queue.write_buffer(lighting, 0, &bytes[..invocation.constant_bytes() as usize]);
        }
        if let Some((transparent, _)) = &self.transparent {
            // Same frame snapshot for both phases. Only register 1.w changes.
            bytes[28..32].copy_from_slice(&RasterPhase::Transparent.register().to_le_bytes());
            queue.write_buffer(transparent, 0, &bytes[..invocation.constant_bytes() as usize]);
        }
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, vertices: u32) {
        if let Some([x, y, width, height]) = self.viewport {
            pass.set_viewport(x as f32, y as f32, width as f32, height as f32, 0.0, 1.0);
            pass.set_scissor_rect(x, y, width, height);
        }
        pass.set_pipeline(self.stages.raster.as_ref().expect("raster pipeline for a drawing pass"));
        pass.set_bind_group(0, &self.raster, &[]);
        let instances = if self.phase == RasterPhase::Fullscreen {
            1
        } else {
            self.owner.invocation.layout.elements
        };
        pass.draw(0..vertices, 0..instances);
    }
}

fn raster_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    surfaces: Option<&Surfaces>,
    depth: Option<&wgpu::TextureView>,
    clear: wgpu::Color,
    depth_store: Option<wgpu::StoreOp>,
) -> wgpu::RenderPass<'a> {
    let views = surfaces.map_or(std::slice::from_ref(target), |pair| pair.as_slice());
    let attachments: [_; 2] = std::array::from_fn(|i| {
        views.get(i).map(|view| wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(if surfaces.is_some() {
                    wgpu::Color::TRANSPARENT
                } else {
                    clear
                }),
                store: wgpu::StoreOp::Store,
            },
        })
    });
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &attachments[..views.len()],
        depth_stencil_attachment: depth.map(|view| wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: depth_store.map(|store| wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}

impl Batch {
    pub(super) fn due(&self, time: TimeSnapshot, origin: golden_time::MonotonicTime) -> bool {
        // Each prepared batch owns a distinct persistent color target.
        self.clock.as_ref().is_none_or(|clock| clock.due(time, origin))
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, time: TimeSnapshot) {
        let ready = self.draws.iter().filter(|draw| draw.ready());
        for draw in ready.clone() {
            draw.write_uniforms(
                queue,
                time,
                draw.owner.storage.clock.get(),
                Work::Hold,
                draw.frame.as_deref(),
            );
        }
        let mut pass = raster_pass(
            encoder,
            &self.target,
            self.surfaces.as_deref(),
            self.depth.as_deref(),
            self.clear,
            Some(if self.weighted.is_some() || self.surfaces.is_some() {
                wgpu::StoreOp::Store
            } else {
                wgpu::StoreOp::Discard
            }),
        );
        for draw in ready {
            draw.draw(&mut pass, self.vertices);
        }
        drop(pass);
        if self.surfaces.is_some() {
            // The common fragment entry writes frag_depth. Bind depth read-only
            // for lighting so the next transparent pass sees the opaque samples.
            let mut pass = raster_pass(encoder, &self.target, None, self.depth.as_deref(), self.clear, None);
            let draw = &self.draws[0];
            if draw.ready() {
                let (_, bindings) = draw.lighting.as_ref().expect("deferred inputs on the first source");
                pass.set_pipeline(draw.stages.lighting.as_ref().expect("deferred lighting pipeline"));
                pass.set_bind_group(0, bindings, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        if let Some(weighted) = &self.weighted {
            weighted.encode(encoder, self);
        }
    }
}
