use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLDevice, MTLGPUFamily, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};

use crate::PixelFormat;

pub fn metal_format(format: PixelFormat) -> Option<MTLPixelFormat> {
    match format {
        PixelFormat::Bgra8Unorm => Some(MTLPixelFormat::BGRA8Unorm),
        PixelFormat::Rgba8Unorm => Some(MTLPixelFormat::RGBA8Unorm),
        _ => None,
    }
}

pub fn storage_mode(device: &ProtocolObject<dyn MTLDevice>) -> MTLStorageMode {
    if device.supportsFamily(MTLGPUFamily::Apple1) {
        MTLStorageMode::Shared
    } else {
        MTLStorageMode::Managed
    }
}

pub fn texture(
    device: &ProtocolObject<dyn MTLDevice>,
    surface: &IOSurfaceRef,
    format: MTLPixelFormat,
    storage: MTLStorageMode,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
    // SAFETY: dimensions come from the IOSurface and callers only supply supported 32-bit formats.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format,
            surface.width(),
            surface.height(),
            false,
        )
    };
    descriptor.setUsage(MTLTextureUsage::ShaderRead);
    descriptor.setStorageMode(storage);
    device
        .newTextureWithDescriptor_iosurface_plane(&descriptor, surface, 0)
        .ok_or_else(|| "Could not create Metal view of browser IOSurface".into())
}
