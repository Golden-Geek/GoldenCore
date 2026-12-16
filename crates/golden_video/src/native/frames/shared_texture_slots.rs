//! Host-owned D3D11 texture slots for an approved out-of-process producer.

use std::{
    marker::PhantomData,
    num::NonZeroU64,
    os::windows::io::{AsHandle, AsRawHandle, OwnedHandle},
    rc::Rc,
    time::Instant,
};

use golden_io::owned_process::{ControlPipe, OwnedProcess, shared_handles};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::{
            Direct3D11::*,
            Dxgi::{IDXGIDevice, IDXGIKeyedMutex},
        },
    },
    core::Interface,
};

use super::{GpuFrameBudget, GpuFrameStream, SharedTextureError, SharedTexturePublisher, budget::AllocationKind};
use crate::{
    AlphaMode, ColorEncoding, PixelFormat, TextureDescriptor,
    native::{
        AdapterId,
        device::Device,
        inputs::surface::{Slot, acquire},
        texture::format,
    },
};

const MAX_SLOTS: usize = 8;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const WRITER_KEY: u64 = 0;
const READER_KEY: u64 = 1;

/// A fixed set of GPU input slots and an independent render publication pool.
/// Hold this owner until the helper detaches or its process tree has retired.
pub struct SharedTextureReader {
    slots: Vec<Slot>,
    publisher: SharedTexturePublisher,
    // Keep the allocating device alive while its slots can be imported.
    _device: Device,
}

impl SharedTextureReader {
    /// Logical bytes charged for helper input slots and the immutable render pool.
    pub fn required_storage_bytes(descriptor: TextureDescriptor, count: usize) -> Result<u64, SharedTextureError> {
        let input = checked_bytes(descriptor, count)?;
        Ok(input + input / count as u64 * super::shared_texture::PUBLICATION_SLOTS as u64)
    }
    /// Admit both input and render storage against the caller's live adapter budget.
    pub fn new(
        adapter: AdapterId,
        descriptor: TextureDescriptor,
        count: usize,
        budget: &GpuFrameBudget,
    ) -> Result<Self, SharedTextureError> {
        let bytes = checked_bytes(descriptor, count)?;
        let lease = budget
            .claim(bytes, AllocationKind::SharedTextureProducer)
            .ok_or(SharedTextureError::Capacity)?;
        let device = Device::new(adapter)?;
        let slots = (0..count)
            .map(|index| Slot::new_leased(&device, descriptor, index, Some(lease.clone())))
            .collect::<windows::core::Result<_>>()?;
        let publisher = SharedTexturePublisher::new(adapter, descriptor, budget)?;
        Ok(Self {
            slots,
            publisher,
            _device: device,
        })
    }

    /// Send only this stream's handles immediately after its negotiated offer. A failure
    /// fences the channel. The owner must wait for process-tree retirement before reuse.
    pub fn send(
        &self,
        process: &OwnedProcess,
        pipe: &mut ControlPipe,
        key: NonZeroU64,
        deadline: Instant,
    ) -> std::io::Result<()> {
        let handles: Vec<_> = self.slots.iter().map(|slot| slot.surface.handle.as_handle()).collect();
        shared_handles::send(process, pipe, key, &handles, deadline)
    }

    /// Duplicate the bounded transfer handles for the helper's control-channel owner.
    /// The texture owner must still retain the reader through detach or process retirement.
    pub fn duplicate_handles(&self) -> std::io::Result<Vec<OwnedHandle>> {
        self.slots.iter().map(|slot| slot.surface.handle.try_clone()).collect()
    }

    /// Bounded immutable publication for Golden's render workers.
    pub fn stream(&self) -> GpuFrameStream {
        self.publisher.stream()
    }

    /// Copy an announced slot on the ingress worker and return its writer key after
    /// GPU completion. False retains the reader key and means retry or discard.
    pub fn copy_frame(&mut self, slot: u8) -> Result<bool, SharedTextureError> {
        let input = self.slots.get(usize::from(slot)).ok_or(SharedTextureError::Layout)?;
        self.publisher
            .copy_stream_slot(input.surface.handle.as_handle(), READER_KEY, WRITER_KEY)
    }

    /// Return an announced slot without publishing an image. Wire release still
    /// requires this handoff when a ready signal crosses close or a frame is skipped.
    pub fn discard_frame(&self, slot: u8) -> Result<bool, SharedTextureError> {
        let input = self.slots.get(usize::from(slot)).ok_or(SharedTextureError::Layout)?;
        if !acquire(&input.mutex, READER_KEY)? {
            return Ok(false);
        }
        // SAFETY: this reader owns the mutex and submitted no work against the slot.
        unsafe { input.mutex.ReleaseSync(WRITER_KEY)? };
        Ok(true)
    }
}

/// Helper-side imported slots on its exact producer device. Use only on the
/// thread that owns the producer's immediate context.
pub struct SharedTextureWriter {
    slots: Vec<(ID3D11Texture2D, IDXGIKeyedMutex)>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    descriptor: TextureDescriptor,
    _thread: PhantomData<Rc<()>>,
}

impl SharedTextureWriter {
    /// Import the handles from the exact offer and close the duplicates once imported.
    pub fn open(
        device: ID3D11Device,
        expected: AdapterId,
        descriptor: TextureDescriptor,
        handles: Vec<OwnedHandle>,
    ) -> Result<Self, SharedTextureError> {
        checked_bytes(descriptor, handles.len())?;
        // SAFETY: these queries borrow the owned device and its adapter.
        let observed = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? }.AdapterLuid;
        if (observed.LowPart, observed.HighPart) != (expected.low, expected.high) {
            return Err(SharedTextureError::Adapter);
        }
        let importer: ID3D11Device1 = device.cast()?;
        let slots = handles
            .into_iter()
            .map(|handle| {
                // SAFETY: this process owns the handle until import returns. DXGI checks its type and adapter.
                let texture: ID3D11Texture2D = unsafe { importer.OpenSharedResource1(HANDLE(handle.as_raw_handle()))? };
                let layout = texture_layout(&texture);
                let shared = (D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX).0 as u32;
                if !matches_image(layout, descriptor)
                    || layout.MiscFlags != shared
                    || layout.Usage != D3D11_USAGE_DEFAULT
                {
                    return Err(SharedTextureError::Layout);
                }
                let mutex = texture.cast()?;
                Ok((texture, mutex))
            })
            .collect::<Result<_, SharedTextureError>>()?;
        // SAFETY: the live device owns this immediate context. The caller serializes access on its thread.
        let context = unsafe { device.GetImmediateContext()? };
        Ok(Self {
            slots,
            device,
            context,
            descriptor,
            _thread: PhantomData,
        })
    }

    /// Copy a complete frame from the producer's own unshared texture, then hand the slot to the reader.
    /// Only call this for a wire-free slot and announce ready only on `Ok(true)`.
    pub fn write_from(&mut self, slot: u8, source: &ID3D11Texture2D) -> Result<bool, SharedTextureError> {
        let (target, mutex) = self.slots.get(usize::from(slot)).ok_or(SharedTextureError::Layout)?;
        // SAFETY: the source is a retained D3D11 interface.
        if unsafe { source.GetDevice()? } != self.device {
            return Err(SharedTextureError::Adapter);
        }
        let layout = texture_layout(source);
        let sharing = (D3D11_RESOURCE_MISC_SHARED
            | D3D11_RESOURCE_MISC_SHARED_NTHANDLE
            | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX)
            .0 as u32;
        if !matches_image(layout, self.descriptor)
            || !matches!(layout.Usage, D3D11_USAGE_DEFAULT | D3D11_USAGE_IMMUTABLE)
            || layout.MiscFlags & sharing != 0
        {
            return Err(SharedTextureError::Layout);
        }
        if !acquire(mutex, WRITER_KEY)? {
            return Ok(false);
        }
        // SAFETY: both textures belong to this context with matching layouts. The keyed
        // mutex excludes the consumer and the copy is submitted before the key is returned.
        unsafe {
            self.context.CopyResource(target, source);
            self.context.Flush();
            mutex.ReleaseSync(READER_KEY)?;
        }
        Ok(true)
    }
}

fn checked_bytes(descriptor: TextureDescriptor, slots: usize) -> Result<u64, SharedTextureError> {
    if !(1..=MAX_SLOTS).contains(&slots)
        || descriptor.format != PixelFormat::Bgra8Unorm
        || descriptor.color_encoding != ColorEncoding::Srgb
        || descriptor.alpha_mode != AlphaMode::Straight
        || descriptor.extent.width() > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION
        || descriptor.extent.height() > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION
    {
        return Err(SharedTextureError::Layout);
    }
    descriptor
        .byte_len()
        .ok()
        .and_then(|bytes| bytes.checked_mul(slots as u64))
        .filter(|&bytes| bytes <= MAX_BYTES)
        .ok_or(SharedTextureError::Capacity)
}

fn texture_layout(texture: &ID3D11Texture2D) -> D3D11_TEXTURE2D_DESC {
    let mut layout = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: the interface is live and GetDesc initializes the layout.
    unsafe { texture.GetDesc(&mut layout) };
    layout
}

fn matches_image(layout: D3D11_TEXTURE2D_DESC, descriptor: TextureDescriptor) -> bool {
    layout.Width == descriptor.extent.width()
        && layout.Height == descriptor.extent.height()
        && layout.MipLevels == 1
        && layout.ArraySize == 1
        && layout.SampleDesc.Count == 1
        && layout.SampleDesc.Quality == 0
        && layout.Format == format(descriptor.format)
}

#[cfg(all(test, feature = "extensions"))]
#[path = "../../../tests/fixtures/native_d3d11_stream.rs"]
mod tests;
