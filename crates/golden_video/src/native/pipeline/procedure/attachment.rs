//! Shader-readable transient attachments shared by the procedure raster phases.
use super::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

pub(super) struct Attachment {
    pub(super) target: ID3D11RenderTargetView,
    pub(super) read: ID3D11ShaderResourceView,
}

impl Attachment {
    pub(super) fn new(device: &ID3D11Device, extent: crate::Extent2D, format: DXGI_FORMAT) -> Result<Self> {
        let mut texture = None;
        let mut target = None;
        let mut read = None;
        // SAFETY: single mip, single sample and the extent admitted with this depth view.
        unsafe {
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: extent.width(),
                    Height: extent.height(),
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut texture),
            )?;
            let texture = texture.ok_or_else(missing_output)?;
            device.CreateRenderTargetView(&texture, None, Some(&mut target))?;
            device.CreateShaderResourceView(&texture, None, Some(&mut read))?;
        }
        Ok(Self {
            target: target.ok_or_else(missing_output)?,
            read: read.ok_or_else(missing_output)?,
        })
    }
}
