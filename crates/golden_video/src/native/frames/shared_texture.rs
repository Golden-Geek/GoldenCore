//! Copy a borrowed producer texture into Golden's immutable D3D11 frame stream.

use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle};
use std::sync::{Arc, atomic::AtomicI32};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::{Common::*, IDXGIKeyedMutex},
};
use windows::core::Interface;

use super::{Fault, GpuFrameBudget, GpuFrameStream, GpuImage, budget::AllocationKind};
use crate::native::{
    AdapterId,
    completion::EventCompletion,
    device::Device,
    inputs::surface::{Slot, acquire},
    texture::format,
};
use crate::runtime::{CompletionToken, DeviceGeneration};
use crate::{PixelFormat, TextureDescriptor};

pub(super) const PUBLICATION_SLOTS: usize = 3;

/// Admission or copy failure for a shared D3D11 input.
#[derive(Debug, thiserror::Error)]
pub enum SharedTextureError {
    /// The producer device does not use the exact admitted adapter.
    #[error("shared texture device does not match the admitted adapter")]
    Adapter,
    /// The source cannot be copied to the admitted output layout.
    #[error("shared texture format, sample count or visible rectangle is unsupported")]
    Layout,
    /// The source budget cannot admit another set of bridge textures.
    #[error("shared texture storage is at capacity")]
    Capacity,
    /// The stream could not accept an otherwise complete frame.
    #[error("shared texture publication failed: {0}")]
    Publication(&'static str),
    /// Exact device, resource import or synchronization failure.
    #[error(transparent)]
    Native(#[from] windows::core::Error),
}

/// Fixed-layout D3D11 ingress for a producer that lends a texture only for a callback.
///
/// Construct and call this on the producer callback thread. Render workers see only
/// the completed, independently owned copies exposed by its stream.
pub struct SharedTexturePublisher {
    device: Device,
    stream: GpuFrameStream,
    slots: Vec<Slot>,
    completion: EventCompletion,
    generation: DeviceGeneration,
    serial: u64,
    fault: Arc<Fault>,
}

impl SharedTexturePublisher {
    /// Admit three fixed-layout slots on the exact adapter used by the producer.
    pub fn new(
        adapter: AdapterId,
        descriptor: TextureDescriptor,
        budget: &GpuFrameBudget,
    ) -> Result<Self, SharedTextureError> {
        Self::with_policy(adapter, descriptor, budget, None)
    }

    /// Keep one prior completed frame to recover a skipped sampling slot within `max_age`.
    /// This admits four GPU slots, covering two published images, one retiring reader and one writer.
    /// Each renderer independently tracks the last frame it used. New consumers and ones that
    /// haven't sampled within `max_sample_gap` receive the latest.
    pub fn with_recent_frame(
        adapter: AdapterId,
        descriptor: TextureDescriptor,
        budget: &GpuFrameBudget,
        max_age: Duration,
        max_sample_gap: Duration,
    ) -> Result<Self, SharedTextureError> {
        Self::with_policy(adapter, descriptor, budget, Some((max_age, max_sample_gap)))
    }

    fn with_policy(
        adapter: AdapterId,
        descriptor: TextureDescriptor,
        budget: &GpuFrameBudget,
        recent: Option<(Duration, Duration)>,
    ) -> Result<Self, SharedTextureError> {
        if !matches!(descriptor.format, PixelFormat::Bgra8Unorm | PixelFormat::Rgba8Unorm)
            || descriptor.extent.width() > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION
            || descriptor.extent.height() > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION
        {
            return Err(SharedTextureError::Layout);
        }
        let count = PUBLICATION_SLOTS + usize::from(recent.is_some());
        let bytes = descriptor
            .byte_len()
            .ok()
            .and_then(|bytes| bytes.checked_mul(count as u64))
            .ok_or(SharedTextureError::Capacity)?;
        let lease = budget
            .claim(bytes, AllocationKind::SharedTextureProducer)
            .ok_or(SharedTextureError::Capacity)?;
        let device = Device::new(adapter)?;
        let slots = (0..count)
            .map(|index| Slot::new_leased(&device, descriptor, index, Some(lease.clone())))
            .collect::<windows::core::Result<_>>()?;
        let completion = EventCompletion::new(&device)?;
        let stream = match recent {
            Some((max_age, max_sample_gap)) => {
                GpuFrameStream::with_recent_frame(descriptor, adapter, max_age, max_sample_gap)
            }
            None => GpuFrameStream::new(descriptor, adapter),
        };
        Ok(Self {
            device,
            stream,
            slots,
            completion,
            generation: DeviceGeneration::new(uuid::Uuid::new_v4(), 1),
            serial: 0,
            fault: Arc::new(Fault {
                code: AtomicI32::new(0),
                wake: None,
            }),
        })
    }

    /// Clone the renderer-facing stream without retaining the publisher or its context.
    pub fn stream(&self) -> GpuFrameStream {
        self.stream.clone()
    }

    /// Retain the last completed frame for an external consumer.
    pub fn latest_frame(&self) -> Option<GpuImage> {
        self.stream.sample_at(Instant::now())?.image
    }

    /// Copy the visible rectangle at `origin` and publish after GPU completion.
    /// Returns false when render workers still retain all destination slots.
    ///
    /// # Safety
    ///
    /// The handle must name a D3D11 NT shared texture on this device's adapter.
    /// The caller must keep it valid, ready for reading and immutable until this call
    /// returns. For textures created with a keyed mutex, use [Self::copy_keyed].
    pub unsafe fn copy(&mut self, handle: BorrowedHandle<'_>, origin: [u32; 2]) -> Result<bool, SharedTextureError> {
        self.copy_shared(handle, origin, None, false)
    }

    /// Attempt a keyed handoff from a synchronized producer. The input must have
    /// been released to `read_key` by its writer. A successful copy releases it to
    /// `return_key`. A busy copy leaves it available at `read_key` for retry.
    pub fn copy_keyed(
        &mut self,
        handle: BorrowedHandle<'_>,
        origin: [u32; 2],
        read_key: u64,
        return_key: u64,
    ) -> Result<bool, SharedTextureError> {
        self.copy_shared(handle, origin, Some((read_key, return_key)), false)
    }

    pub(super) fn copy_stream_slot(
        &mut self,
        handle: BorrowedHandle<'_>,
        read_key: u64,
        return_key: u64,
    ) -> Result<bool, SharedTextureError> {
        self.copy_shared(handle, [0, 0], Some((read_key, return_key)), true)
    }

    fn copy_shared(
        &mut self,
        handle: BorrowedHandle<'_>,
        origin: [u32; 2],
        keys: Option<(u64, u64)>,
        retain_until_terminal: bool,
    ) -> Result<bool, SharedTextureError> {
        use std::sync::atomic::Ordering::Acquire;
        let fault = self.fault.code.load(Acquire);
        if fault != 0 {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(fault)).into());
        }
        let device: ID3D11Device1 = self.device.device.cast()?;
        // SAFETY: the callback caller leases the handle for the entire copy.
        let source: ID3D11Texture2D = unsafe { device.OpenSharedResource1(HANDLE(handle.as_raw_handle()))? };
        let descriptor = self.stream.descriptor();
        let mut layout = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: the imported texture is alive; GetDesc initializes its descriptor.
        unsafe { source.GetDesc(&mut layout) };
        let region = copy_region(layout, origin, descriptor)?;
        let is_keyed = layout.MiscFlags & D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32 != 0;
        if is_keyed != keys.is_some() {
            return Err(SharedTextureError::Layout);
        }
        let input = if let Some((read_key, return_key)) = keys {
            let mutex: IDXGIKeyedMutex = source.cast()?;
            if !acquire(&mutex, read_key)? {
                return Ok(false);
            }
            Some(InputAccess {
                mutex,
                read_key,
                return_key,
                released: false,
            })
        } else {
            None
        };
        let serial = self.serial.checked_add(1).ok_or(SharedTextureError::Capacity)?;
        let token = CompletionToken {
            device: self.generation,
            serial,
        };
        let mut acquired = None;
        for slot in &self.slots {
            if slot.acquire_free()? {
                acquired = Some(slot);
                break;
            }
        }
        let Some(slot) = acquired else { return Ok(false) };

        self.serial = serial;
        {
            let _submitted = self.completion.begin(&self.device, token);
            // SAFETY: both resources belong to this context and the checked box
            // covers the full destination. The source lease outlives GPU completion.
            unsafe {
                self.device
                    .context
                    .CopySubresourceRegion(&slot.texture.texture, 0, 0, 0, 0, &source, 0, Some(&region));
            }
        }
        loop {
            match self.completion.completed(&self.device, self.generation) {
                Ok(completed) if completed.serial >= serial => break,
                Err(error) if !retain_until_terminal || self.device.removed() => return Err(error.into()),
                // The native helper's control owner has its own deadline and can terminate
                // the process, but this worker retains the copy until completion or device loss.
                Ok(_) | Err(_) => {}
            }
            std::thread::sleep(Duration::from_micros(100));
        }
        let input_release = input.map(InputAccess::finish).transpose();
        // SAFETY: acquire_free acquired this slot, and the GPU copy completed above.
        unsafe { slot.mutex.ReleaseSync(1)? };
        input_release?;
        self.stream
            .publish(Some(GpuImage {
                software_upload: None,
                submission: None,
                surface: slot.surface.clone(),
                adapter: self.device.adapter,
                fault: self.fault.clone(),
            }))
            .map_err(SharedTextureError::Publication)?;
        Ok(true)
    }
}

impl GpuImage {
    /// Borrow the NT handle of this completed, immutable texture. Keep the image
    /// lease until remote consumers acknowledge completion, even if the handle
    /// has been duplicated into another process. An unpublished-to-renderers
    /// frame starts at keyed-mutex key 1. Golden's renderers may consume it and
    /// leave it at key 0, so use an independent publisher for exclusive export.
    pub fn shared_texture_handle(&self) -> BorrowedHandle<'_> {
        self.surface.handle.as_handle()
    }
}

struct InputAccess {
    mutex: IDXGIKeyedMutex,
    read_key: u64,
    return_key: u64,
    released: bool,
}

impl InputAccess {
    fn finish(mut self) -> windows::core::Result<()> {
        self.released = true;
        // SAFETY: this guard owns the input mutex and the GPU copy has completed.
        unsafe { self.mutex.ReleaseSync(self.return_key) }
    }
}

impl Drop for InputAccess {
    fn drop(&mut self) {
        if !self.released {
            // SAFETY: this guard acquired the mutex but never returned its read turn.
            let _ = unsafe { self.mutex.ReleaseSync(self.read_key) };
        }
    }
}

impl Drop for SharedTexturePublisher {
    fn drop(&mut self) {
        let _ = self.stream.publish(None);
    }
}

fn copy_region(
    layout: D3D11_TEXTURE2D_DESC,
    [left, top]: [u32; 2],
    descriptor: TextureDescriptor,
) -> Result<D3D11_BOX, SharedTextureError> {
    let extent = descriptor.extent;
    let right = left.checked_add(extent.width()).ok_or(SharedTextureError::Layout)?;
    let bottom = top.checked_add(extent.height()).ok_or(SharedTextureError::Layout)?;
    if right > layout.Width
        || bottom > layout.Height
        || layout.MipLevels != 1
        || layout.ArraySize != 1
        || layout.SampleDesc.Count != 1
        || !compatible_format(descriptor.format, layout.Format)
    {
        return Err(SharedTextureError::Layout);
    }
    Ok(D3D11_BOX {
        left,
        top,
        front: 0,
        right,
        bottom,
        back: 1,
    })
}

fn compatible_format(target: PixelFormat, source: DXGI_FORMAT) -> bool {
    source == format(target)
        || matches!(
            (target, source),
            (
                PixelFormat::Bgra8Unorm,
                DXGI_FORMAT_B8G8R8A8_TYPELESS | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            ) | (
                PixelFormat::Rgba8Unorm,
                DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
            )
        )
}

#[cfg(test)]
mod tests;
