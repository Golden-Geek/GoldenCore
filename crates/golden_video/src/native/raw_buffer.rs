//! Raw shader views of one device-owned byte-address buffer.

use windows::Win32::Graphics::{
    Direct3D::D3D_SRV_DIMENSION_BUFFEREX, Direct3D11::*, Dxgi::Common::DXGI_FORMAT_R32_TYPELESS,
};
use windows::core::Result;

pub(crate) fn views(
    device: &ID3D11Device,
    bytes: u32,
) -> Result<(ID3D11ShaderResourceView, ID3D11UnorderedAccessView)> {
    let (mut buffer, mut read, mut write) = (None, None, None);
    let no_output = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
    // SAFETY: admission supplies a nonzero, four-byte-aligned size. Both views span the same
    // raw buffer and retain it on this device. The owner initializes it before its first draw.
    unsafe {
        device.CreateBuffer(
            &D3D11_BUFFER_DESC {
                ByteWidth: bytes,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS).0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32,
                ..Default::default()
            },
            None,
            Some(&mut buffer),
        )?;
        let buffer = buffer.ok_or_else(no_output)?;
        device.CreateShaderResourceView(
            &buffer,
            Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D_SRV_DIMENSION_BUFFEREX,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    BufferEx: D3D11_BUFFEREX_SRV {
                        FirstElement: 0,
                        NumElements: bytes / 4,
                        Flags: D3D11_BUFFEREX_SRV_FLAG_RAW.0 as u32,
                    },
                },
            }),
            Some(&mut read),
        )?;
        device.CreateUnorderedAccessView(
            &buffer,
            Some(&D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: bytes / 4,
                        Flags: D3D11_BUFFER_UAV_FLAG_RAW.0 as u32,
                    },
                },
            }),
            Some(&mut write),
        )?;
    }
    Ok((read.ok_or_else(no_output)?, write.ok_or_else(no_output)?))
}
