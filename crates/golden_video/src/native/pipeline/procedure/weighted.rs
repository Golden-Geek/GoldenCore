//! Per-extent scratch for weighted, depth-tested transparency.
use super::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT};

pub(super) struct Weighted {
    color: Attachment,
    density: Attachment,
    add: ID3D11BlendState,
    test: ID3D11DepthStencilState,
    resolve: ID3D11PixelShader,
}

impl Weighted {
    pub fn new(device: &ID3D11Device, extent: crate::Extent2D) -> Result<Self> {
        let mut add = None;
        let mut test = None;
        let mut resolve = None;
        let mut blend = D3D11_BLEND_DESC::default();
        // Both targets add every channel. In particular alpha holds the weight sum.
        blend.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_ONE,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_ONE,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        // SAFETY: precompiled fixed shader and immutable state objects on this device.
        unsafe {
            device.CreateBlendState(&blend, Some(&mut add))?;
            device.CreateDepthStencilState(
                &D3D11_DEPTH_STENCIL_DESC {
                    DepthEnable: true.into(),
                    DepthWriteMask: D3D11_DEPTH_WRITE_MASK_ZERO,
                    DepthFunc: D3D11_COMPARISON_LESS,
                    ..Default::default()
                },
                Some(&mut test),
            )?;
            device.CreatePixelShader(super::super::shaders::WEIGHTED_PIXEL, None, Some(&mut resolve))?;
        }
        Ok(Self {
            color: Attachment::new(device, extent, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
            density: Attachment::new(device, extent, DXGI_FORMAT_R16_FLOAT)?,
            add: add.ok_or_else(missing_output)?,
            test: test.ok_or_else(missing_output)?,
            resolve: resolve.ok_or_else(missing_output)?,
        })
    }

    pub fn clear(&self, context: &ID3D11DeviceContext) {
        // SAFETY: the previous resolve unbound both sampled views.
        unsafe {
            context.ClearRenderTargetView(&self.color.target, &[0.0; 4]);
            context.ClearRenderTargetView(&self.density.target, &[0.0; 4]);
        }
    }

    pub fn bind(&self, context: &ID3D11DeviceContext, depth: &ID3D11DepthStencilView) {
        // SAFETY: all attachments have the same extent and sample count.
        unsafe {
            context.OMSetDepthStencilState(&self.test, 0);
            context.OMSetBlendState(&self.add, None, u32::MAX);
            context.OMSetRenderTargets(
                Some(&[Some(self.color.target.clone()), Some(self.density.target.clone())]),
                depth,
            );
        }
    }

    pub fn resolve(&self, context: &ID3D11DeviceContext, pipeline: &Pipeline, output: &Texture) {
        let extent = output.descriptor.extent;
        // SAFETY: the draws have released both render targets. Bind the independent
        // destination, then unbind all scratch views before the next batch.
        unsafe {
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.GSSetShader(None, None);
            context.HSSetShader(None, None);
            context.DSSetShader(None, None);
            context.VSSetShader(&pipeline.vertex, None);
            context.PSSetShader(&self.resolve, None);
            context.OMSetDepthStencilState(None, 0);
            context.OMSetBlendState(&pipeline.source_over, None, u32::MAX);
            context.OMSetRenderTargets(Some(&[Some(output.rtv.clone())]), None);
            context.RSSetState(&pipeline.rasterizer);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: extent.width() as f32,
                Height: extent.height() as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            context.RSSetScissorRects(Some(&[super::super::RECT {
                left: 0,
                top: 0,
                right: extent.width() as i32,
                bottom: extent.height() as i32,
            }]));
            context.PSSetShaderResources(
                0,
                Some(&[Some(self.color.read.clone()), Some(self.density.read.clone())]),
            );
            context.Draw(3, 0);
            context.PSSetShaderResources(0, Some(&[None, None]));
            context.OMSetRenderTargets(None, None);
            context.VSSetShader(None, None);
            context.PSSetShader(None, None);
        }
    }
}
