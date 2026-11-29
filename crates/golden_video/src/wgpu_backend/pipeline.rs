use std::cell::Cell;

use crate::plan::{BlendMode, Layer, OpacityEnvelope, SampleFilter, UnitRect};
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
    blend_u8: wgpu::RenderPipeline,
    blend_f16: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    layer_layout: wgpu::BindGroupLayout,
    backdrop_layout: wgpu::BindGroupLayout,
    nearest: wgpu::Sampler,
    linear: wgpu::Sampler,
}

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
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(LayerDraw::PARAMETER_BYTES),
                },
                count: None,
            }],
        });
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
            source: wgpu::ShaderSource::Wgsl(include_str!("presentation.wgsl").into()),
        });
        let create = |entry, format, layout, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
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
        let sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        let screen = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrc,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING.alpha,
        };
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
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
                Some(screen),
            ),
            screen_f16: create(
                "composite",
                wgpu::TextureFormat::Rgba16Float,
                &composite_layout,
                Some(screen),
            ),
            add_u8: create(
                "composite",
                wgpu::TextureFormat::Rgba8Unorm,
                &composite_layout,
                Some(wgpu::BlendState { color: add, alpha: add }),
            ),
            blend_u8: create("blend", wgpu::TextureFormat::Rgba8Unorm, &blend_layout, None),
            blend_f16: create("blend", wgpu::TextureFormat::Rgba16Float, &blend_layout, None),
            layout,
            layer_layout,
            backdrop_layout,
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

    fn fixed_blend_for(&self, format: wgpu::TextureFormat, blend: BlendMode) -> &wgpu::RenderPipeline {
        use wgpu::TextureFormat::{Rgba8Unorm, Rgba16Float};
        match (format, blend) {
            (Rgba8Unorm, BlendMode::Normal) => &self.composite_u8,
            (Rgba16Float, BlendMode::Normal) => &self.composite_f16,
            (Rgba8Unorm, BlendMode::Screen) => &self.screen_u8,
            (Rgba16Float, BlendMode::Screen) => &self.screen_f16,
            (Rgba8Unorm, BlendMode::Add) => &self.add_u8,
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
}

impl Draw {
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, queue: &wgpu::Queue, now: TimeSnapshot) {
        match self {
            Self::Clear(target, color) => clear(encoder, target, *color),
            Self::Sample {
                target,
                pipeline,
                source,
            } => sample(encoder, target, pipeline, source),
            Self::Composite(composite) => composite.encode(encoder, queue, now),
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
            }
        } else {
            BlendDraw::Fixed(
                layers
                    .iter()
                    .map(|layer| pipelines.fixed_blend_for(format, layer.blend).clone())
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
            } => {
                let views = [&self.target, scratch];
                // Start on the side that leaves the last layer in the public target.
                let mut previous = self.layers.len() % 2;
                clear(encoder, views[previous], wgpu::Color::TRANSPARENT);
                for layer in &self.layers {
                    let next = 1 - previous;
                    let mut render = pass(encoder, views[next], wgpu::Color::TRANSPARENT);
                    render.set_pipeline(pipeline);
                    render.set_bind_group(2, &backdrops[previous], &[]);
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
}

impl LayerDraw {
    const PARAMETER_BYTES: u64 = 80;
    const OPACITY_OFFSET: usize = 64;
    pub fn resource_bytes(max_in_flight: u64) -> u64 {
        Self::PARAMETER_BYTES * (1 + max_in_flight)
    }

    pub fn new(device: &wgpu::Device, pipelines: &Pipelines, layer: &Layer, view: &wgpu::TextureView) -> Self {
        let (inverse, crop) = layer.mapping.map_or_else(
            || {
                (
                    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
                    UnitRect::FULL,
                )
            },
            |mapping| (mapping.inverse_rows(), mapping.crop()),
        );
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
        };
        bytes[68..72].copy_from_slice(&blend_code.to_le_bytes());
        let constants = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Golden Video layer geometry and opacity"),
            size: Self::PARAMETER_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let parameters = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipelines.layer_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: constants.as_entire_binding(),
            }],
        });
        Self {
            source: pipelines.bind(device, view, layer.filter),
            parameters,
            constants,
            initialization: Cell::new(Some(bytes)),
            opacity: layer.opacity,
            envelope: layer.opacity_envelope,
            previous_opacity: Cell::new(None),
            blend: layer.blend,
        }
    }

    fn update(&self, queue: &wgpu::Queue, now: TimeSnapshot) {
        let opacity = self.opacity.get() * self.envelope.map_or(1.0, |envelope| envelope.sample(now).get());
        let previous = self.previous_opacity.replace(Some(opacity));
        let updated = opacity.to_le_bytes();
        if let Some(mut initial) = self.initialization.take() {
            initial[Self::OPACITY_OFFSET..][..4].copy_from_slice(&updated);
            queue.write_buffer(&self.constants, 0, &initial);
        } else if previous != Some(opacity) {
            queue.write_buffer(&self.constants, Self::OPACITY_OFFSET as u64, &updated);
        }
    }

    fn draw(&self, render: &mut wgpu::RenderPass<'_>) {
        render.set_bind_group(0, &self.source, &[]);
        render.set_bind_group(1, &self.parameters, &[]);
        render.draw(0..3, 0..1);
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
