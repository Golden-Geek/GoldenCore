use std::cell::{Cell, RefCell};
use std::rc::Rc;

use cef::{AcceleratedPaintInfo, ColorType};
use golden_video::web::FrameTransport;
use golden_video::web::io_surface::{CopyDevice, Sender, Target};
use golden_video::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};
use uuid::Uuid;

use super::Offer;

const FRAME_BYTES: u64 = 512 * 1024 * 1024;
const SLOT_COUNT: usize = 2;

#[derive(Clone)]
pub struct FrameBudget(Rc<Shared>);

struct Shared {
    sender: Sender,
    device: RefCell<Option<(u64, Rc<CopyDevice>)>>,
    used: Cell<u64>,
}

impl FrameBudget {
    pub fn new(sender: Sender) -> Self {
        Self(Rc::new(Shared {
            sender,
            device: RefCell::new(None),
            used: Cell::new(0),
        }))
    }

    fn device(&self, registry_id: u64) -> Result<Rc<CopyDevice>, String> {
        let mut device = self.0.device.borrow_mut();
        if let Some((existing, copy)) = device.as_ref() {
            return if *existing == registry_id {
                Ok(copy.clone())
            } else {
                Err("Browser GPU changed within one helper".into())
            };
        }
        let copy = Rc::new(CopyDevice::open(registry_id)?);
        *device = Some((registry_id, copy.clone()));
        Ok(copy)
    }

    fn has_capacity(&self, bytes: u64) -> bool {
        bytes <= FRAME_BYTES - self.0.used.get()
    }
}

struct Slot {
    budget: FrameBudget,
    target: Target,
    descriptor: TextureDescriptor,
    lease: Option<u64>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let used = &self.budget.0.used;
        used.set(used.get() - self.target.allocated_bytes());
    }
}

pub struct Frames {
    page: Uuid,
    budget: FrameBudget,
    device: Rc<CopyDevice>,
    descriptor: Option<TextureDescriptor>,
    slots: Vec<Slot>,
    sequence: u64,
}

impl Frames {
    pub fn new(page: Uuid, transport: FrameTransport, budget: FrameBudget) -> Result<Self, String> {
        let FrameTransport::IoSurface { registry_id } = transport else {
            return Err("Select a macOS browser GPU".into());
        };
        let device = budget.device(registry_id)?;
        Ok(Self {
            page,
            budget,
            device,
            descriptor: None,
            slots: Vec::new(),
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
        if u32::try_from(rect.width) != Ok(extent.width()) || u32::try_from(rect.height) != Ok(extent.height()) {
            return Ok(None);
        }
        let [Ok(x), Ok(y)] = [u32::try_from(rect.x), u32::try_from(rect.y)] else {
            return Err("Browser provided an invalid IOSurface origin".into());
        };
        let format = match info.format {
            ColorType::BGRA_8888 => PixelFormat::Bgra8Unorm,
            ColorType::RGBA_8888 => PixelFormat::Rgba8Unorm,
            _ => return Err("Browser provided an unsupported IOSurface format".into()),
        };
        let descriptor = TextureDescriptor {
            extent,
            format,
            color_encoding: ColorEncoding::Srgb,
            alpha_mode: AlphaMode::Opaque,
        };
        if self.descriptor != Some(descriptor) {
            self.reset();
            self.descriptor = Some(descriptor);
        }
        let Some(index) = self.available_slot(descriptor)? else {
            return Ok(None);
        };
        let slot = &mut self.slots[index];
        // SAFETY: CEF owns this IOSurface for this invocation. CopyDevice completes the GPU
        // copy before returning, and the host only receives a send right to the owned target.
        unsafe { self.device.copy(info.shared_texture_io_surface, [x, y], &slot.target) }?;
        let sequence = self.sequence.checked_add(1).ok_or("Browser frame sequence exhausted")?;
        if !self
            .budget
            .0
            .sender
            .try_send(self.page, revision, sequence, descriptor, slot.target.surface())
            .map_err(|error| error.to_string())?
        {
            return Ok(None);
        }
        self.sequence = sequence;
        slot.lease = Some(sequence);
        Ok(Some(Offer::IoSurface))
    }

    fn available_slot(&mut self, descriptor: TextureDescriptor) -> Result<Option<usize>, String> {
        if let Some(index) = self.slots.iter().position(|slot| slot.lease.is_none()) {
            return Ok(Some(index));
        }
        if self.slots.len() >= SLOT_COUNT
            || !self
                .budget
                .has_capacity(descriptor.byte_len().map_err(|error| error.to_string())?)
        {
            return Ok(None);
        }
        let target = self.device.allocate(descriptor)?;
        let bytes = target.allocated_bytes();
        if !self.budget.has_capacity(bytes) {
            return Ok(None);
        }
        let used = &self.budget.0.used;
        used.set(used.get() + bytes);
        let index = self.slots.len();
        self.slots.push(Slot {
            budget: self.budget.clone(),
            target,
            descriptor,
            lease: None,
        });
        Ok(Some(index))
    }

    pub fn release(&mut self, sequence: u64) {
        if let Some(index) = self.slots.iter().position(|slot| slot.lease == Some(sequence)) {
            if Some(self.slots[index].descriptor) == self.descriptor {
                self.slots[index].lease = None;
            } else {
                self.slots.swap_remove(index);
            }
        }
    }

    pub fn reset(&mut self) {
        self.descriptor = None;
        self.slots.retain(|slot| slot.lease.is_some());
    }

    pub fn has_leases(&self) -> bool {
        self.slots.iter().any(|slot| slot.lease.is_some())
    }
}
