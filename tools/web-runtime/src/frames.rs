use uuid::Uuid;

use crate::pipe::Events;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{FrameBudget, Frames};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{FrameBudget, Frames};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{FrameBudget, Frames};

pub enum Offer {
    #[cfg(windows)]
    Shared(golden_video::web::FrameOffer),
    #[cfg(target_os = "linux")]
    DmaBuf,
    #[cfg(target_os = "macos")]
    IoSurface,
}

impl Offer {
    pub fn notify(self, _page: Uuid, _events: &Events) -> Option<u64> {
        match self {
            #[cfg(windows)]
            Self::Shared(frame) => {
                (!_events.offer(golden_video::web::Event::Frame { page: _page, frame })).then_some(frame.sequence)
            }
            #[cfg(target_os = "linux")]
            Self::DmaBuf => {
                // The packet is already owned by the host socket. An earlier notification
                // suffices if the control pipe is under pressure.
                _events.offer(golden_video::web::Event::DmaBufReady);
                None
            }
            #[cfg(target_os = "macos")]
            Self::IoSurface => {
                _events.offer(golden_video::web::Event::IoSurfaceReady);
                None
            }
        }
    }
}

pub fn start_budget() -> Result<FrameBudget, String> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: the trusted host passes this descriptor exclusively to the browser bootstrap.
        // Adopt it before CEF initializes so subprocesses cannot inherit it across exec.
        let sender = unsafe { golden_video::web::dma_buf::Sender::inherited() }.map_err(|error| error.to_string())?;
        Ok(FrameBudget::new(sender))
    }
    #[cfg(target_os = "macos")]
    {
        let sender = golden_video::web::io_surface::Sender::connect().map_err(|error| error.to_string())?;
        Ok(FrameBudget::new(sender))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Ok(FrameBudget::default())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod unsupported {
    use super::{Offer, Uuid};
    use golden_video::Extent2D;
    use golden_video::web::FrameTransport;

    #[derive(Clone, Default)]
    pub struct FrameBudget;

    pub struct Frames;

    impl Frames {
        pub fn new(_: Uuid, _: FrameTransport, _: FrameBudget) -> Result<Self, String> {
            Err("Accelerated browser transfer is unavailable on this platform".into())
        }

        pub fn paint(&mut self, _: &cef::AcceleratedPaintInfo, _: Extent2D, _: u64) -> Result<Option<Offer>, String> {
            Ok(None)
        }

        pub fn release(&mut self, _: u64) {}
        pub fn reset(&mut self) {}
        pub fn has_leases(&self) -> bool {
            false
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub use unsupported::{FrameBudget, Frames};
