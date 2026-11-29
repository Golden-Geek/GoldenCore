use objc2::rc::autoreleasepool;
use objc2_metal::{MTLDevice, MTLTextureType};
use wgpu::hal::{self, api::Metal};

use crate::PixelFormat;
use crate::plan::SampleFilter;
use crate::runtime::DeviceGeneration;
use crate::web::io_surface::{Frame, metal_format, storage_mode, texture};

use super::pipeline::{self, Pipelines};
use super::web_frames::{DeviceBinding, DeviceStatus};

/// The Metal device used by the portable renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoSurfaceAdapter {
    /// The registry ID used for the CEF helper's Metal copy queue.
    pub registry_id: u64,
    /// Invalidates exports from a retired renderer.
    pub generation: DeviceGeneration,
}

/// Live IOSurface capability and adapter binding.
pub type IoSurfaceStatus = DeviceStatus<IoSurfaceAdapter>;
/// Shared renderer status for coordinating a browser helper.
pub type IoSurfaceDevice = DeviceBinding<IoSurfaceAdapter>;

pub(super) fn registry_id(gpu: &wgpu::Device) -> Option<u64> {
    // SAFETY: query a property of the live device under the HAL guard.
    let device = unsafe { gpu.as_hal::<Metal>() }?;
    Some(device.raw_device().registryID())
}

pub(super) struct NativeFrame {
    pub source: wgpu::BindGroup,
}

pub(super) fn import(gpu: &wgpu::Device, pipelines: &Pipelines, frame: &Frame) -> Result<NativeFrame, String> {
    let layout = frame.descriptor;
    let format = match layout.format {
        PixelFormat::Bgra8Unorm => wgpu::TextureFormat::Bgra8Unorm,
        PixelFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        _ => return Err("invalid browser IOSurface pixel format".into()),
    };
    let metal_format = metal_format(layout.format).ok_or("invalid browser IOSurface pixel format")?;
    let size = pipeline::size(layout.extent);
    let descriptor = wgpu::TextureDescriptor {
        label: Some("Golden Video browser IOSurface"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    let surface = frame.surface().map_err(|error| error.to_string())?;
    let native = autoreleasepool(|_| {
        // SAFETY: the native texture is made on the same Metal device under its HAL guard.
        let device = unsafe { gpu.as_hal::<Metal>() }.ok_or("no Metal device")?;
        let raw = device.raw_device();
        let texture = texture(raw, &surface, metal_format, storage_mode(raw))?;
        // SAFETY: the native IOSurface texture matches the single 2D layer and mip in descriptor.
        Ok::<_, String>(unsafe {
            hal::metal::Device::texture_from_raw(
                texture,
                format,
                MTLTextureType::Type2D,
                1,
                1,
                hal::CopyExtent {
                    width: size.width,
                    height: size.height,
                    depth: 1,
                },
                None,
            )
        })
    })?;
    // SAFETY: the helper has completed its writes. The native texture is initialized and
    // matches the descriptor. The submission retains its producer lease through GPU completion.
    let texture = unsafe { gpu.create_texture_from_hal::<Metal>(native, &descriptor, wgpu::TextureUses::RESOURCE) };
    let source = pipelines.bind(gpu, &texture.create_view(&Default::default()), SampleFilter::Nearest);
    Ok(NativeFrame { source })
}
