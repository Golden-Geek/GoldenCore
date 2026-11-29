use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use crate::runtime::DeviceGeneration;
use crate::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};

struct State<T> {
    sequence: u64,
    frame: Option<Arc<LeasedFrame<T>>>,
}

struct LeasedFrame<T> {
    image: T,
    reading: AtomicBool,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl<T> Drop for LeasedFrame<T> {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

pub(crate) struct FrameSample<T> {
    pub sequence: u64,
    frame: Option<Arc<LeasedFrame<T>>>,
}

impl<T> FrameSample<T> {
    /// One in-flight import at a time per producer slot.
    pub fn try_read(self) -> Result<Option<ReadLease<T>>, ()> {
        let Some(frame) = self.frame else {
            return Ok(None);
        };
        frame
            .reading
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| ())?;
        Ok(Some(ReadLease(frame)))
    }
}

pub(crate) struct ReadLease<T>(Arc<LeasedFrame<T>>);

impl<T> ReadLease<T> {
    pub fn image(&self) -> &T {
        &self.0.image
    }
}

impl<T> Drop for ReadLease<T> {
    fn drop(&mut self) {
        self.0.reading.store(false, Ordering::Release);
    }
}

/// Latest browser surface. Readers keep the producer slot leased through GPU completion.
pub struct Stream<T> {
    id: Uuid,
    generation: DeviceGeneration,
    descriptor: TextureDescriptor,
    state: Arc<Mutex<State<T>>>,
}

impl<T> Clone for Stream<T> {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            generation: self.generation,
            descriptor: self.descriptor,
            state: self.state.clone(),
        }
    }
}

impl<T> fmt::Debug for Stream<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameStream")
            .field("id", &self.id)
            .field("descriptor", &self.descriptor)
            .finish_non_exhaustive()
    }
}

impl<T> Stream<T> {
    /// Create a fixed-size stream normalized by the renderer into linear premultiplied RGBA16F.
    pub fn new(extent: Extent2D, generation: DeviceGeneration) -> Self {
        Self {
            id: Uuid::new_v4(),
            generation,
            descriptor: TextureDescriptor {
                extent,
                format: PixelFormat::Rgba16Float,
                color_encoding: ColorEncoding::Linear,
                alpha_mode: AlphaMode::Premultiplied,
            },
            state: Arc::new(Mutex::new(State {
                sequence: 0,
                frame: None,
            })),
        }
    }

    /// Identity retained across plan changes for the same live browser surface.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Logical descriptor exposed to compositing after decoding sRGB on the GPU.
    pub fn descriptor(&self) -> TextureDescriptor {
        self.descriptor
    }

    /// Renderer lifetime that can acquire these frames.
    pub fn generation(&self) -> DeviceGeneration {
        self.generation
    }

    pub(super) fn accepts(&self, descriptor: TextureDescriptor) -> bool {
        descriptor.extent == self.descriptor.extent
            && descriptor.color_encoding == ColorEncoding::Srgb
            && descriptor.alpha_mode == AlphaMode::Opaque
    }

    pub(super) fn publish_image(
        &self,
        image: T,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Result<(), &'static str> {
        self.replace(Some(Arc::new(LeasedFrame {
            image,
            reading: AtomicBool::new(false),
            release: Some(Box::new(release)),
        })))
    }

    /// Withdraw pixels from a stale page or viewport. In-flight leases drain independently.
    pub fn clear(&self) {
        let _ = self.replace(None);
    }

    fn replace(&self, frame: Option<Arc<LeasedFrame<T>>>) -> Result<(), &'static str> {
        let mut state = self.state.lock().map_err(|_| "browser frame stream poisoned")?;
        state.sequence = state.sequence.checked_add(1).ok_or("browser frame stream exhausted")?;
        let old = std::mem::replace(&mut state.frame, frame);
        drop(state);
        drop(old);
        Ok(())
    }

    pub(crate) fn sample(&self) -> Option<FrameSample<T>> {
        let state = self.state.try_lock().ok()?;
        Some(FrameSample {
            sequence: state.sequence,
            frame: state.frame.clone(),
        })
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + std::mem::size_of::<State<T>>()
    }
}
