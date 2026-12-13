use std::cell::Cell;
use wgpu::util::DeviceExt;

use super::canvas::{self, PatternDraw};
use crate::plan::{BlendMode, Layer, LayerSource, OpacityEnvelope, Pattern, SampleFilter, UnitRect};
use crate::{Extent2D, LinearColor, Opacity};
use golden_time::TimeSnapshot;

pub(super) struct Pipelines {
    pub capture: wgpu::RenderPipeline,
    present_rgba: wgpu::RenderPipeline,
    pub premultiply: wgpu::RenderPipeline,
    #[cfg(any(
        all(target_os = "linux", feature = "web-linux-import"),
        all(target_os = "macos", feature = "web-macos-import"),
    ))]
    pub web_opaque: wgpu::RenderPipeline,
    sample_u8: wgpu::RenderPipeline,
    sample_f16: wgpu::RenderPipeline,
    composite_u8: wgpu::RenderPipeline,
    composite_f16: wgpu::RenderPipeline,
    screen_u8: wgpu::RenderPipeline,
    screen_f16: wgpu::RenderPipeline,
    add_u8: wgpu::RenderPipeline,
    additive_light: [wgpu::RenderPipeline; 2],
    blend_u8: wgpu::RenderPipeline,
    blend_f16: wgpu::RenderPipeline,
    mesh_fixed: [wgpu::RenderPipeline; 7],
    mesh_blend: [wgpu::RenderPipeline; 2],
    copy_backdrop: [wgpu::RenderPipeline; 2],
    layout: wgpu::BindGroupLayout,
    layer_layout: wgpu::BindGroupLayout,
    backdrop_layout: wgpu::BindGroupLayout,
    blank_pattern: wgpu::Buffer,
    pub blank_canvas: wgpu::TextureView,
    nearest: wgpu::Sampler,
    linear: wgpu::Sampler,
}

pub(super) const ADDITIVE_LIGHT: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING.alpha,
};

pub(super) const SCREEN: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrc,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING.alpha,
};

impl Pipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Golden Video source"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Golden Video presentation"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let layer_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Golden Video layer parameters"),
            entries: &[LayerDraw::PARAMETER_BYTES, canvas::PACKET_BYTES]
                .into_iter()
                .enumerate()
                .map(|(binding, size)| wgpu::BindGroupLayoutEntry {
                    binding: binding as u32,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size),
                    },
                    count: None,
                })
                .collect::<Vec<_>>(),
        });
        let blank_pattern = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Golden Video unused canvas packet"),
            size: canvas::PACKET_BYTES,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        let blank_canvas = texture(
            device,
            Extent2D::new(1, 1).unwrap(),
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
        let composite_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Golden Video composite"),
            bind_group_layouts: &[Some(&layout), Some(&layer_layout)],
            immediate_size: 0,
        });
        let backdrop_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Golden Video accumulated composite"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let blend_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Golden Video blend with backdrop"),
            bind_group_layouts: &[Some(&layout), Some(&layer_layout), Some(&backdrop_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Golden Video presentation"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!(concat!(env!("OUT_DIR"), "/canvas_font.wgsl")),
                    "\n",
                    include_str!("presentation.wgsl"),
                    "\n",
                    include_str!("canvas.wgsl")
                )
                .into(),
            ),
        });
        let mesh_attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2];
        let vertex_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: 20,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &mesh_attributes,
        })];
        let create_with_vertex = |entry, format, layout, blend, mesh| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(if mesh { "mesh" } else { "fullscreen" }),
                    compilation_options: Default::default(),
                    buffers: if mesh { &vertex_buffers } else { &[] },
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let create = |entry, format, layout, blend| create_with_vertex(entry, format, layout, blend, false);
        let sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        use wgpu::TextureFormat::{Rgba8Unorm, Rgba16Float};
        let formats = [Rgba8Unorm, Rgba16Float];
        let normal = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let plus = wgpu::BlendState { color: add, alpha: add };
        Self {
            capture: create("capture", wgpu::TextureFormat::Bgra8UnormSrgb, &pipeline_layout, None),
            present_rgba: create("capture", wgpu::TextureFormat::Rgba8UnormSrgb, &pipeline_layout, None),
            premultiply: create("premultiply", wgpu::TextureFormat::Rgba16Float, &pipeline_layout, None),
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux-import"),
                all(target_os = "macos", feature = "web-macos-import"),
            ))]
            web_opaque: create("browser", wgpu::TextureFormat::Rgba16Float, &pipeline_layout, None),
            sample_u8: create("sample", wgpu::TextureFormat::Rgba8Unorm, &pipeline_layout, None),
            sample_f16: create("sample", wgpu::TextureFormat::Rgba16Float, &pipeline_layout, None),
            composite_u8: create(
                "composite",
                wgpu::TextureFormat::Rgba8Unorm,
                &composite_layout,
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ),
            composite_f16: create(
                "composite",
                wgpu::TextureFormat::Rgba16Float,
                &composite_layout,
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ),
            screen_u8: create(
                "composite",
                wgpu::TextureFormat::Rgba8Unorm,
                &composite_layout,
                Some(SCREEN),
            ),
            screen_f16: create(
                "composite",
                wgpu::TextureFormat::Rgba16Float,
                &composite_layout,
                Some(SCREEN),
            ),
            add_u8: create(
                "composite",
                wgpu::TextureFormat::Rgba8Unorm,
                &composite_layout,
                Some(wgpu::BlendState { color: add, alpha: add }),
            ),
            additive_light: formats.map(|format| create("composite", format, &composite_layout, Some(ADDITIVE_LIGHT))),
            blend_u8: create("blend", wgpu::TextureFormat::Rgba8Unorm, &blend_layout, None),
            blend_f16: create("blend", wgpu::TextureFormat::Rgba16Float, &blend_layout, None),
            mesh_fixed: [
                (Rgba8Unorm, normal),
                (Rgba16Float, normal),
                (Rgba8Unorm, SCREEN),
                (Rgba16Float, SCREEN),
                (Rgba8Unorm, plus),
                (Rgba8Unorm, ADDITIVE_LIGHT),
                (Rgba16Float, ADDITIVE_LIGHT),
            ]
            .map(|(format, blend)| create_with_vertex("composite", format, &composite_layout, Some(blend), true)),
            mesh_blend: formats.map(|format| create_with_vertex("blend", format, &blend_layout, None, true)),
            copy_backdrop: formats.map(|format| create("copy_backdrop", format, &blend_layout, None)),
            layout,
            layer_layout,
            backdrop_layout,
            blank_pattern,
            blank_canvas,
            nearest: sampler(wgpu::FilterMode::Nearest),
            linear: sampler(wgpu::FilterMode::Linear),
        }
    }

    pub fn sample_for(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        match format {
            wgpu::TextureFormat::Rgba8Unorm => &self.sample_u8,
            wgpu::TextureFormat::Rgba16Float => &self.sample_f16,
            _ => unreachable!("the plan only admits two sample targets"),
        }
    }

    pub fn present_for(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        match format {
            wgpu::TextureFormat::Bgra8UnormSrgb => &self.capture,
            wgpu::TextureFormat::Rgba8UnormSrgb => &self.present_rgba,
            _ => unreachable!("window output selected an sRGB surface format"),
        }
    }

    fn blend_for(&self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        match format {
            wgpu::TextureFormat::Rgba8Unorm => &self.blend_u8,
            wgpu::TextureFormat::Rgba16Float => &self.blend_f16,
            _ => unreachable!("the plan only admits two compositing targets"),
        }
    }

    fn fixed_blend_for(&self, format: wgpu::TextureFormat, blend: BlendMode, mesh: bool) -> &wgpu::RenderPipeline {
        use wgpu::TextureFormat::{Rgba8Unorm, Rgba16Float};
        if mesh {
            let index = match (format, blend) {
                (Rgba8Unorm, BlendMode::Normal) => 0,
                (Rgba16Float, BlendMode::Normal) => 1,
                (Rgba8Unorm, BlendMode::Screen) => 2,
                (Rgba16Float, BlendMode::Screen) => 3,
                (Rgba8Unorm, BlendMode::Add) => 4,
                (Rgba8Unorm, BlendMode::AdditiveLight) => 5,
                (Rgba16Float, BlendMode::AdditiveLight) => 6,
                _ => unreachable!("mesh blend requires a sampled backdrop"),
            };
            return &self.mesh_fixed[index];
        }
        match (format, blend) {
            (Rgba8Unorm, BlendMode::Normal) => &self.composite_u8,
            (Rgba16Float, BlendMode::Normal) => &self.composite_f16,
            (Rgba8Unorm, BlendMode::Screen) => &self.screen_u8,
            (Rgba16Float, BlendMode::Screen) => &self.screen_f16,
            (Rgba8Unorm, BlendMode::Add) => &self.add_u8,
            (Rgba8Unorm, BlendMode::AdditiveLight) => &self.additive_light[0],
            (Rgba16Float, BlendMode::AdditiveLight) => &self.additive_light[1],
            _ => unreachable!("composites requiring a sampled backdrop use the blend pipeline"),
        }
    }

    pub fn bind(&self, device: &wgpu::Device, view: &wgpu::TextureView, filter: SampleFilter) -> wgpu::BindGroup {
        let sampler = match filter {
            SampleFilter::Nearest => &self.nearest,
            SampleFilter::Linear => &self.linear,
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }
}

pub(super) enum Draw {
    Clear(wgpu::TextureView, wgpu::Color),
    Sample {
        target: wgpu::TextureView,
        pipeline: wgpu::RenderPipeline,
        source: wgpu::BindGroup,
    },
    Composite(CompositeDraw),
    Procedure(super::procedure::Draw),
    ProcedureBatch(super::procedure::Batch),
    Compute(
        std::rc::Rc<std::cell::RefCell<crate::compute::portable::PortableCompute>>,
        crate::compute::ComputeInvocation,
        Option<wgpu::Texture>,
    ),
}

impl Draw {
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, now: TimeSnapshot, primary: bool) {
        match self {
            Self::Clear(target, color) => clear(encoder, target, *color),
            Self::Sample {
                target,
                pipeline,
                source,
            } => sample(encoder, target, pipeline, source),
            Self::Composite(composite) => composite.encode(encoder, queue, now),
            Self::Procedure(procedure) => procedure.encode(encoder, queue, now),
            Self::ProcedureBatch(batch) => batch.encode(encoder, queue, now),
            Self::Compute(owner, invocation, input) => {
                owner
                    .borrow_mut()
                    .record_invocation(encoder, queue, invocation, now, primary, input.as_ref())
            }
        }
    }
}

pub(super) struct CompositeDraw {
    target: wgpu::TextureView,
    layers: Vec<LayerDraw>,
    method: BlendDraw,
}

enum BlendDraw {
    Fixed(Vec<wgpu::RenderPipeline>),
    Sampled {
        scratch: wgpu::TextureView,
        backdrops: [wgpu::BindGroup; 2],
        pipeline: wgpu::RenderPipeline,
        mesh_pipeline: wgpu::RenderPipeline,
        copy: wgpu::RenderPipeline,
    },
}

impl CompositeDraw {
    pub fn needs_backdrop(format: wgpu::TextureFormat, mode: BlendMode) -> bool {
        mode == BlendMode::Multiply || (mode == BlendMode::Add && format == wgpu::TextureFormat::Rgba16Float)
    }

    pub fn new<'a>(
        device: &wgpu::Device,
        pipelines: &Pipelines,
        target: wgpu::TextureView,
        extent: Extent2D,
        format: wgpu::TextureFormat,
        layers: impl Iterator<Item = (&'a Layer, &'a wgpu::TextureView)>,
    ) -> Self {
        let layers = layers
            .map(|(layer, view)| LayerDraw::new(device, pipelines, layer, view))
            .collect::<Vec<_>>();
        let method = if layers.iter().any(|layer| Self::needs_backdrop(format, layer.blend)) {
            let scratch = texture(device, extent, format, wgpu::TextureUsages::TEXTURE_BINDING)
                .create_view(&wgpu::TextureViewDescriptor::default());
            let backdrops = [&target, &scratch].map(|view| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pipelines.backdrop_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    }],
                })
            });
            BlendDraw::Sampled {
                scratch,
                backdrops,
                pipeline: pipelines.blend_for(format).clone(),
                mesh_pipeline: pipelines.mesh_blend[usize::from(format != wgpu::TextureFormat::Rgba8Unorm)].clone(),
                copy: pipelines.copy_backdrop[usize::from(format != wgpu::TextureFormat::Rgba8Unorm)].clone(),
            }
        } else {
            BlendDraw::Fixed(
                layers
                    .iter()
                    .map(|layer| {
                        pipelines
                            .fixed_blend_for(format, layer.blend, layer.mesh.is_some())
                            .clone()
                    })
                    .collect(),
            )
        };
        Self { target, layers, method }
    }

    fn encode(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, now: TimeSnapshot) {
        for layer in &self.layers {
            layer.update(queue, now);
        }
        match &self.method {
            BlendDraw::Fixed(pipelines) => {
                let mut render = pass(encoder, &self.target, wgpu::Color::TRANSPARENT);
                for (layer, pipeline) in self.layers.iter().zip(pipelines) {
                    render.set_pipeline(pipeline);
                    layer.draw(&mut render);
                }
            }
            BlendDraw::Sampled {
                scratch,
                backdrops,
                pipeline,
                mesh_pipeline,
                copy,
            } => {
                let views = [&self.target, scratch];
                // Start on the side that leaves the last layer in the public target.
                let mut previous = self.layers.len() % 2;
                clear(encoder, views[previous], wgpu::Color::TRANSPARENT);
                for layer in &self.layers {
                    let next = 1 - previous;
                    let mut render = pass(encoder, views[next], wgpu::Color::TRANSPARENT);
                    render.set_pipeline(if layer.mesh.is_some() { copy } else { pipeline });
                    render.set_bind_group(2, &backdrops[previous], &[]);
                    if layer.mesh.is_some() {
                        layer.bind(&mut render);
                        render.draw(0..3, 0..1);
                        render.set_pipeline(mesh_pipeline);
                    }
                    layer.draw(&mut render);
                    previous = next;
                }
            }
        }
    }
}

pub(super) struct LayerDraw {
    source: wgpu::BindGroup,
    parameters: wgpu::BindGroup,
    constants: wgpu::Buffer,
    initialization: Cell<Option<[u8; Self::PARAMETER_BYTES as usize]>>,
    opacity: Opacity,
    envelope: Option<OpacityEnvelope>,
    previous_opacity: Cell<Option<f32>>,
    blend: BlendMode,
    mesh: Option<(wgpu::Buffer, u32)>,
    pattern: Option<PatternDraw>,
}

impl LayerDraw {
    const PARAMETER_BYTES: u64 = 80;
    const OPACITY_OFFSET: usize = 64;
    pub fn resource_bytes(max_in_flight: u64) -> u64 {
        Self::PARAMETER_BYTES * (1 + max_in_flight)
    }

    pub fn new(device: &wgpu::Device, pipelines: &Pipelines, layer: &Layer, view: &wgpu::TextureView) -> Self {
        let mapping = layer.mapping.as_ref();
        let mesh = mapping.and_then(|mapping| {
            let mesh = mapping.mesh()?;
            let bytes: Vec<_> = mesh
                .vertices()
                .iter()
                .flat_map(|vertex| {
                    vertex
                        .in_clip_space(mapping.viewport())
                        .into_iter()
                        .flat_map(f32::to_le_bytes)
                })
                .collect();
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Golden Video warp mesh"),
                contents: &bytes,
                usage: wgpu::BufferUsages::VERTEX,
            });
            Some((buffer, mesh.vertices().len() as u32))
        });
        let inverse = mapping.filter(|_| mesh.is_none()).map_or(
            [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
            crate::plan::ProjectiveMapping::inverse_rows,
        );
        let crop = mapping.map_or(UnitRect::FULL, crate::plan::ProjectiveMapping::crop);
        let mut bytes = [0; Self::PARAMETER_BYTES as usize];
        let data = inverse
            .into_iter()
            .flatten()
            .chain([crop.x, crop.y, crop.width, crop.height]);
        for (target, value) in bytes.chunks_exact_mut(4).zip(data) {
            target.copy_from_slice(&value.to_le_bytes());
        }
        let blend_code: u32 = match layer.blend {
            BlendMode::Normal => 0,
            BlendMode::Add => 1,
            BlendMode::Multiply => 2,
            BlendMode::Screen => 3,
            BlendMode::AdditiveLight => 4,
        };
        bytes[68..72].copy_from_slice(&blend_code.to_le_bytes());
        let pattern = match &layer.source {
            LayerSource::Texture(_) => None,
            LayerSource::Pattern(pattern) => {
                let image = match pattern {
                    Pattern::Canvas(canvas) => canvas.image().map(|image| image.descriptor()),
                    _ => None,
                };
                bytes[72..76].copy_from_slice(&1u32.to_le_bytes());
                bytes[76..80].copy_from_slice(&canvas::flags(image, layer.filter).to_le_bytes());
                Some(PatternDraw::new(device, pattern))
            }
        };
        let filter = if pattern.is_some() {
            SampleFilter::Linear
        } else {
            layer.filter
        };
        let constants = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Golden Video layer geometry and opacity"),
            size: Self::PARAMETER_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let parameters = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipelines.layer_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constants.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: pattern
                        .as_ref()
                        .map_or(&pipelines.blank_pattern, |draw| &draw.buffer)
                        .as_entire_binding(),
                },
            ],
        });
        Self {
            source: pipelines.bind(device, view, filter),
            parameters,
            constants,
            initialization: Cell::new(Some(bytes)),
            opacity: layer.opacity,
            envelope: layer.opacity_envelope.clone(),
            previous_opacity: Cell::new(None),
            blend: layer.blend,
            mesh,
            pattern,
        }
    }

    fn update(&self, queue: &wgpu::Queue, now: TimeSnapshot) {
        if let Some(pattern) = &self.pattern {
            pattern.update(queue, now);
        }
        let opacity = self.opacity.get()
            * self
                .envelope
                .as_ref()
                .map_or(1.0, |envelope| envelope.sample(now).get());
        let previous = self.previous_opacity.replace(Some(opacity));
        let updated = opacity.to_le_bytes();
        if let Some(mut initial) = self.initialization.take() {
            initial[Self::OPACITY_OFFSET..][..4].copy_from_slice(&updated);
            queue.write_buffer(&self.constants, 0, &initial);
        } else if previous != Some(opacity) {
            queue.write_buffer(&self.constants, Self::OPACITY_OFFSET as u64, &updated);
        }
    }

    fn bind(&self, render: &mut wgpu::RenderPass<'_>) {
        render.set_bind_group(0, &self.source, &[]);
        render.set_bind_group(1, &self.parameters, &[]);
    }

    fn draw(&self, render: &mut wgpu::RenderPass<'_>) {
        self.bind(render);
        if let Some((buffer, count)) = &self.mesh {
            render.set_vertex_buffer(0, buffer.slice(..));
            render.draw(0..*count, 0..1);
        } else {
            render.draw(0..3, 0..1);
        }
    }
}

pub(super) fn upload_buffer(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    // Map this buffer directly. WGPU's implicit staging otherwise queues writes at unmap,
    // before runtime admission decides whether the prepared revision will ever submit.
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: true,
    })
}

pub(super) fn sample(
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    source: &wgpu::BindGroup,
) {
    let mut render = pass(encoder, target, wgpu::Color::TRANSPARENT);
    render.set_pipeline(pipeline);
    render.set_bind_group(0, source, &[]);
    render.draw(0..3, 0..1);
}

pub(super) fn clear(encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, color: wgpu::Color) {
    drop(pass(encoder, target, color));
}

fn pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    color: wgpu::Color,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(color),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

pub(super) fn texture(
    device: &wgpu::Device,
    extent: Extent2D,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: size(extent),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

pub(super) fn size(extent: Extent2D) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: extent.width(),
        height: extent.height(),
        depth_or_array_layers: 1,
    }
}

pub(super) fn to_wgpu_color(color: LinearColor) -> wgpu::Color {
    let [r, g, b, a] = color.components().map(f64::from);
    wgpu::Color { r, g, b, a }
}
