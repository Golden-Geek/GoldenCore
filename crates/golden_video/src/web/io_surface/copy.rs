use std::ffi::c_void;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained};
use objc2_io_surface::{
    IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue,
    MTLCopyAllDevices, MTLDevice, MTLOrigin, MTLSize, MTLStorageMode, MTLTexture,
};

use crate::{Extent2D, TextureDescriptor};

use super::metal::{metal_format, storage_mode, texture};
use super::{fourcc, valid_descriptor};

/// Browser-side Metal queue, bound to the renderer's device.
pub struct CopyDevice {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    storage: MTLStorageMode,
}

/// Reusable output storage owned by Golden, independent of CEF's pool.
pub struct Target {
    surface: CFRetained<IOSurfaceRef>,
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    descriptor: TextureDescriptor,
}

impl Target {
    /// Surface offered to the host until its frame lease is released.
    pub fn surface(&self) -> &IOSurfaceRef {
        &self.surface
    }

    /// Actual bytes allocated, including row padding.
    pub fn allocated_bytes(&self) -> u64 {
        self.surface.alloc_size() as u64
    }
}

impl CopyDevice {
    /// Use the same Metal device as the host, even if it differs from the system default.
    pub fn open(registry_id: u64) -> Result<Self, String> {
        let device = MTLCopyAllDevices()
            .iter()
            .find(|device| device.registryID() == registry_id)
            .ok_or("The host's Metal device is unavailable to the browser")?;
        let queue = device
            .newCommandQueue()
            .ok_or("Could not create browser Metal command queue")?;
        let storage = storage_mode(&device);
        Ok(Self { device, queue, storage })
    }

    /// Allocate an IOSurface and a compatible Metal view for direct GPU writes.
    pub fn allocate(&self, descriptor: TextureDescriptor) -> Result<Target, String> {
        if !valid_descriptor(descriptor) {
            return Err("Invalid browser IOSurface descriptor".into());
        }
        let width = CFNumber::new_i64(i64::from(descriptor.extent.width()));
        let height = CFNumber::new_i64(i64::from(descriptor.extent.height()));
        let format = CFNumber::new_i64(i64::from(fourcc(descriptor.format).expect("validated format")));
        let element = CFNumber::new_i64(4);
        // SAFETY: these are the IOSurface framework's immutable dictionary keys.
        let keys = unsafe {
            [
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfacePixelFormat,
                kIOSurfaceBytesPerElement,
            ]
        };
        let properties = CFDictionary::from_slices(&keys, &[&*width, &*height, &*format, &*element]);
        // SAFETY: the well-known keys take CFNumber values in the units used above.
        let surface =
            unsafe { IOSurfaceRef::new(properties.as_opaque()) }.ok_or("Could not allocate browser IOSurface")?;
        let format = metal_format(descriptor.format).ok_or("Unsupported browser IOSurface format")?;
        let texture = autoreleasepool(|_| texture(&self.device, &surface, format, self.storage))?;
        Ok(Target {
            surface,
            texture,
            descriptor,
        })
    }

    /// Copy the visible region while CEF still owns the paint buffer. Only the target can be published.
    ///
    /// # Safety
    /// `source` must point to a valid IOSurface borrowed for this accelerated paint callback.
    pub unsafe fn copy(&self, source: *mut c_void, origin: [u32; 2], target: &Target) -> Result<(), String> {
        let raw = std::ptr::NonNull::new(source.cast::<IOSurfaceRef>()).ok_or("CEF provided a null IOSurface")?;
        // SAFETY: the caller guarantees the CEF surface remains valid until this method returns.
        let source = unsafe { raw.as_ref() };
        let extent = target.descriptor.extent;
        let source_extent = Extent2D::new(
            u32::try_from(source.width()).unwrap_or(0),
            u32::try_from(source.height()).unwrap_or(0),
        )
        .map_err(|_| "CEF provided an invalid IOSurface extent")?;
        let [x, y] = origin;
        if x.checked_add(extent.width())
            .is_none_or(|right| right > source_extent.width())
            || y.checked_add(extent.height())
                .is_none_or(|bottom| bottom > source_extent.height())
            || source.plane_count() != 0
            || source.bytes_per_element() != 4
        {
            return Err("CEF provided an invalid IOSurface paint region".into());
        }

        autoreleasepool(|_| {
            let format = metal_format(target.descriptor.format).ok_or("Unsupported browser IOSurface format")?;
            let source = texture(&self.device, source, format, self.storage)?;
            let command = self
                .queue
                .commandBuffer()
                .ok_or("Could not create browser Metal command buffer")?;
            let blit = command
                .blitCommandEncoder()
                .ok_or("Could not create browser Metal blit encoder")?;
            // SAFETY: textures use exactly the same format with one layer and mip. The origins
            // and extent fit the source plane and the complete output texture respectively.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    &source,
                    0,
                    0,
                    MTLOrigin { x: x as usize, y: y as usize, z: 0 },
                    MTLSize { width: extent.width() as usize, height: extent.height() as usize, depth: 1 },
                    &target.texture,
                    0,
                    0,
                    MTLOrigin { x: 0, y: 0, z: 0 },
                );
            }
            if self.storage == MTLStorageMode::Managed {
                // SAFETY: this managed destination has one slice and one mip. Flush cached
                // writes to the IOSurface backing before export.
                unsafe { blit.synchronizeTexture_slice_level(&target.texture, 0, 0) };
            }
            blit.endEncoding();
            command.commit();
            command.waitUntilCompleted();
            if command.status() != MTLCommandBufferStatus::Completed {
                return Err("Metal could not copy the CEF IOSurface".into());
            }
            Ok(())
        })
    }
}
