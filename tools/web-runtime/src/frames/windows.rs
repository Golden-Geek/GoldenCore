use std::collections::BTreeMap;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};

use cef::{AcceleratedPaintInfo, ColorType};
use golden_video::native::{AdapterId, GpuFrameBudget, GpuImage, SharedTexturePublisher};
use golden_video::web::{FrameOffer, FrameTransport};
use golden_video::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};
use uuid::Uuid;

use super::Offer;

#[derive(Clone)]
pub struct FrameBudget(GpuFrameBudget);

impl Default for FrameBudget {
    fn default() -> Self {
        Self(GpuFrameBudget::new(512 * 1024 * 1024))
    }
}

pub struct Frames {
    adapter: AdapterId,
    budget: FrameBudget,
    publisher: Option<SharedTexturePublisher>,
    leased: BTreeMap<u64, GpuImage>,
    sequence: u64,
}

impl Frames {
    pub fn new(_: Uuid, transport: FrameTransport, budget: FrameBudget) -> Result<Self, String> {
        let FrameTransport::D3d11 { low, high } = transport;
        Ok(Self {
            adapter: AdapterId { low, high },
            budget,
            publisher: None,
            leased: BTreeMap::new(),
            sequence: 0,
        })
    }

    pub fn paint(
        &mut self,
        info: &AcceleratedPaintInfo,
        extent: Extent2D,
        revision: u64,
    ) -> Result<Option<Offer>, String> {
        let rect = &info.extra.visible_rect;
        if rect.width as u32 != extent.width() || rect.height as u32 != extent.height() || self.leased.len() >= 2 {
            return Ok(None);
        }
        let origin = [u32::try_from(rect.x), u32::try_from(rect.y)];
        let [Ok(x), Ok(y)] = origin else {
            return Err("Browser provided an invalid texture origin".into());
        };
        let format = match info.format {
            ColorType::BGRA_8888 => PixelFormat::Bgra8Unorm,
            ColorType::RGBA_8888 => PixelFormat::Rgba8Unorm,
            _ => return Err("Browser provided an unsupported texture format".into()),
        };
        if info.shared_texture_handle.is_null() {
            return Err("Browser provided an empty texture handle".into());
        }
        let descriptor = TextureDescriptor {
            extent,
            format,
            color_encoding: ColorEncoding::Srgb,
            alpha_mode: AlphaMode::Opaque,
        };
        if self
            .publisher
            .as_ref()
            .is_none_or(|producer| producer.stream().descriptor() != descriptor)
        {
            self.publisher = None;
            self.publisher = Some(
                SharedTexturePublisher::new(self.adapter, descriptor, &self.budget.0)
                    .map_err(|error| error.to_string())?,
            );
        }
        let publisher = self.publisher.as_mut().unwrap();
        // SAFETY: CEF lends this unkeyed, ready-to-read texture through this callback,
        // and the publisher finishes the GPU copy before the callback returns.
        let copied = unsafe { publisher.copy(BorrowedHandle::borrow_raw(info.shared_texture_handle), [x, y]) }
            .map_err(|error| error.to_string())?;
        if !copied {
            return Ok(None);
        }
        let frame = publisher
            .latest_frame()
            .ok_or("Completed browser texture was withdrawn")?;
        let sequence = self.sequence.checked_add(1).ok_or("Browser frame sequence exhausted")?;
        self.sequence = sequence;
        let handle = frame.shared_texture_handle().as_raw_handle() as usize as u64;
        self.leased.insert(sequence, frame);
        Ok(Some(Offer::Shared(FrameOffer {
            revision,
            sequence,
            descriptor,
            handle,
        })))
    }

    pub fn release(&mut self, sequence: u64) {
        self.leased.remove(&sequence);
    }

    pub fn reset(&mut self) {
        // Old offers remain valid until the host explicitly releases them.
        self.publisher = None;
    }

    pub fn has_leases(&self) -> bool {
        !self.leased.is_empty()
    }
}
