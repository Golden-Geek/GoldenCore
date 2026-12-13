//! Order-independent weighted color, optical depth and premultiplied resolve.
use super::*;

const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DENSITY: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

pub(super) fn targets() -> [Option<wgpu::ColorTargetState>; 2] {
    let add = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    [COLOR, DENSITY].map(|format| {
        Some(wgpu::ColorTargetState {
            format,
            blend: Some(wgpu::BlendState { color: add, alpha: add }),
            write_mask: wgpu::ColorWrites::ALL,
        })
    })
}

pub(super) struct Weighted {
    views: [wgpu::TextureView; 2],
    resolve: wgpu::RenderPipeline,
    inputs: wgpu::BindGroup,
}

impl Weighted {
    pub fn new(device: &wgpu::Device, extent: Extent2D, format: wgpu::TextureFormat) -> Result<Self, BackendError> {
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let views = [COLOR, DENSITY].map(|format| {
            super::super::pipeline::texture(device, extent, format, wgpu::TextureUsages::TEXTURE_BINDING)
                .create_view(&wgpu::TextureViewDescriptor::default())
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Golden Video weighted resolve"),
            source: wgpu::ShaderSource::Wgsl(include_str!("weighted.wgsl").into()),
        });
        let resolve = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Golden Video weighted resolve"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("resolve"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
            eprintln!("[golden-video] rejected weighted resolve: {error}");
            return Err(BackendError::UnsupportedPlan);
        }
        let inputs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Golden Video weighted resolve"),
            layout: &resolve.get_bind_group_layout(0),
            entries: &[0, 1].map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(&views[binding as usize]),
            }),
        });
        Ok(Self { views, resolve, inputs })
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, batch: &Batch) {
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Golden Video transparent surfaces"),
                color_attachments: &self.views.each_ref().map(|view| {
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })
                }),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: batch.depth.as_ref().expect("opaque depth for weighted batch"),
                    depth_ops: None,
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            for draw in batch.draws.iter().filter(|draw| draw.owner.storage.clock.get().ready()) {
                let (_, bindings) = draw.transparent.as_ref().expect("transparent bindings");
                pass.set_pipeline(draw.stages.transparent.as_ref().expect("transparent pipeline"));
                pass.set_bind_group(0, bindings, &[]);
                pass.draw(0..batch.vertices, 0..draw.owner.invocation.layout.elements);
            }
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Golden Video weighted resolve"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &batch.target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &self.inputs, &[]);
        pass.draw(0..3, 0..1);
    }
}
