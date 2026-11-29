use std::cell::{Cell, RefCell};
use std::os::fd::BorrowedFd;
use std::rc::Rc;

use cef::{AcceleratedPaintInfo, ColorType};
use golden_video::web::FrameTransport;
use golden_video::web::dma_buf::{BorrowedImage, CopyDevice, PlaneLayout, Sender, Target};
use golden_video::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};
use uuid::Uuid;

use super::Offer;

const FRAME_BYTES: u64 = 512 * 1024 * 1024;
const SLOT_COUNT: usize = 2;

#[derive(Clone)]
pub struct FrameBudget(Rc<Shared>);

struct Shared {
    sender: Sender,
    device: RefCell<Option<(u16, Rc<CopyDevice>)>>,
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

    fn device(&self, node: u16) -> Result<Rc<CopyDevice>, String> {
        let mut device = self.0.device.borrow_mut();
        if let Some((existing, copy)) = device.as_ref() {
            return if *existing == node {
                Ok(copy.clone())
            } else {
                Err("Browser GPU changed within one helper".into())
            };
        }
        let copy = CopyDevice::open(node)?;
        *device = Some((node, copy.clone()));
        Ok(copy)
    }
}

struct Charge {
    budget: FrameBudget,
    bytes: u64,
}

impl Charge {
    fn grow(&mut self, bytes: u64) -> bool {
        if bytes <= self.bytes {
            return true;
        }
        let used = &self.budget.0.used;
        let Some(next) = used
            .get()
            .checked_add(bytes - self.bytes)
            .filter(|&next| next <= FRAME_BYTES)
        else {
            return false;
        };
        used.set(next);
        self.bytes = bytes;
        true
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        let used = &self.budget.0.used;
        used.set(used.get() - self.bytes);
    }
}

struct Slot {
    target: Target,
    lease: Option<u64>,
    _charge: Charge,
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
        let FrameTransport::DmaBuf { render_node } = transport else {
            return Err("Select a Linux browser GPU".into());
        };
        let device = budget.device(render_node)?;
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
            return Err("Browser provided an invalid texture origin".into());
        };
        let format = match info.format {
            ColorType::BGRA_8888 => PixelFormat::Bgra8Unorm,
            ColorType::RGBA_8888 => PixelFormat::Rgba8Unorm,
            _ => return Err("Browser provided an unsupported texture format".into()),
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
        let count = usize::try_from(info.plane_count)
            .ok()
            .filter(|&count| (1..=info.planes.len()).contains(&count))
            .ok_or("Browser provided an invalid DMA-BUF plane count")?;
        let coded = &info.extra.coded_size;
        let coded = Extent2D::new(
            u32::try_from(coded.width).unwrap_or(0),
            u32::try_from(coded.height).unwrap_or(0),
        )
        .map_err(|_| "Browser provided an invalid DMA-BUF coded size")?;
        let mut planes = Vec::with_capacity(count);
        for plane in &info.planes[..count] {
            if plane.fd < 0 || plane.size == 0 || plane.offset.checked_add(plane.size).is_none() {
                return Err("Browser provided an invalid DMA-BUF plane".into());
            }
            // SAFETY: CEF owns these fds for the paint callback only. EGL finishes reading
            // them in this invocation and the descriptors never leave the helper.
            let fd = unsafe { BorrowedFd::borrow_raw(plane.fd) };
            planes.push((
                PlaneLayout {
                    offset: plane.offset,
                    pitch: plane.stride,
                },
                fd,
            ));
        }
        let slot = &mut self.slots[index];
        let source = BorrowedImage {
            extent: coded,
            format,
            modifier: info.modifier,
            planes: &planes,
        };
        self.device.copy(source, [x, y], &slot.target)?;
        let sequence = self.sequence.checked_add(1).ok_or("Browser frame sequence exhausted")?;
        if !self
            .budget
            .0
            .sender
            .try_send(self.page, revision, sequence, slot.target.image())
            .map_err(|error| error.to_string())?
        {
            return Ok(None);
        }
        self.sequence = sequence;
        slot.lease = Some(sequence);
        Ok(Some(Offer::DmaBuf))
    }

    fn available_slot(&mut self, descriptor: TextureDescriptor) -> Result<Option<usize>, String> {
        if let Some(index) = self.slots.iter().position(|slot| slot.lease.is_none()) {
            return Ok(Some(index));
        }
        if self.slots.len() >= SLOT_COUNT {
            return Ok(None);
        }
        let mut charge = Charge {
            budget: self.budget.clone(),
            bytes: 0,
        };
        if !charge.grow(descriptor.byte_len().map_err(|error| error.to_string())?) {
            return Ok(None);
        }
        let target = self.device.allocate(descriptor)?;
        let bytes = target
            .image()
            .planes()
            .map(|(plane, _)| plane.offset + u64::from(plane.pitch) * u64::from(descriptor.extent.height()))
            .sum();
        if !charge.grow(bytes) {
            return Ok(None);
        }
        let index = self.slots.len();
        self.slots.push(Slot {
            target,
            lease: None,
            _charge: charge,
        });
        Ok(Some(index))
    }

    pub fn release(&mut self, sequence: u64) {
        if let Some(index) = self.slots.iter().position(|slot| slot.lease == Some(sequence)) {
            if Some(self.slots[index].target.image().descriptor()) == self.descriptor {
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
