//! Bounded GPU image publication. Only NT handles/immutable leases cross workers.
use super::{AdapterId, inputs::surface::Surface};
use crate::TextureDescriptor;
use crate::scheduling::{FrameBuffer, FramePosition, FrameWindow};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI32, Ordering},
};
use std::time::{Duration, Instant};
pub(super) mod budget;
mod reader;
mod shared_texture;
mod shared_texture_slots;
pub use budget::{
    GpuFrameAllocation, GpuFrameBudget, GpuFrameBudgetSnapshot, SourceUploadSnapshot, SourceUploadTotals,
};
pub(super) use reader::{Imports, ReadLease};
pub use shared_texture::{SharedTextureError, SharedTexturePublisher};
pub use shared_texture_slots::{SharedTextureReader, SharedTextureWriter};
#[cfg(feature = "ffmpeg")]
mod hap;
#[cfg(feature = "ffmpeg")]
mod producer;
#[cfg(feature = "ffmpeg")]
pub use producer::{GpuFrameError, GpuFrameInput, GpuFramePublisher};

struct Fault {
    code: AtomicI32,
    wake: Option<golden_io::WorkerNotifier>,
}
impl Fault {
    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake.notify();
        }
    }
    fn record(&self, code: i32) {
        self.code.store(code, Ordering::Release);
        self.wake();
    }
}

/// Completed immutable RGBA publication. It retains the source slot and its storage budget.
/// It contains no COM interface and cannot be constructed from an uncompleted GPU write.
#[derive(Clone)]
pub struct GpuImage {
    pub(super) software_upload: Option<super::SoftwareUploadTrace>,
    // Share opt-in diagnostic identity across immutable image clones.
    pub(super) submission: Option<Arc<crate::runtime::CompletionToken>>,
    surface: Arc<Surface>,
    adapter: AdapterId,
    fault: Arc<Fault>,
}
impl GpuImage {
    /// Declared encoded RGB/alpha contract of this completed image.
    pub fn descriptor(&self) -> TextureDescriptor {
        self.surface.descriptor
    }
    /// Exact producer adapter. Cross-adapter imports are rejected.
    pub fn adapter(&self) -> AdapterId {
        self.adapter
    }
    pub(super) fn fail(&self, code: i32) {
        self.fault.record(code);
    }
}

#[derive(Clone, Default)]
struct State {
    sequence: u64,
    image: Option<GpuImage>,
    recent: Option<RecentFrame>,
    scheduled: FrameBuffer<(u64, GpuImage, Option<u64>)>,
    epoch: Option<golden_time::TimeEpoch>,
    withheld: bool,
}

#[derive(Clone)]
struct RecentFrame {
    max_age: Duration,
    max_sample_gap: Duration,
    current_at: Option<Instant>,
    previous: Option<(u64, Instant, GpuImage)>,
}

impl RecentFrame {
    fn retire_previous(&mut self) -> Option<GpuImage> {
        self.previous.take().map(|(_, _, image)| image)
    }

    fn advance(&mut self, sequence: u64, mut old: Option<GpuImage>, next_at: Option<Instant>) -> [Option<GpuImage>; 2] {
        let retired = self.retire_previous();
        if let (Some(at), Some(_)) = (self.current_at, next_at) {
            self.previous = old.take().map(|image| (sequence, at, image));
        }
        self.current_at = next_at;
        [old, retired]
    }

    fn successor(&self, (last, sampled_at): (u64, Instant), latest: u64, now: Instant) -> Option<Sample> {
        let (sequence, at, image) = self.previous.as_ref()?;
        // Recover one missed sampling slot. A new consumer, a stalled output or a
        // slower output with a larger gap should go directly to the newest frame.
        if last == 0
            || last.checked_add(1)? != *sequence
            || sequence.checked_add(1)? != latest
            || now.checked_duration_since(sampled_at)? > self.max_sample_gap
            || now.checked_duration_since(*at)? > self.max_age
        {
            return None;
        }
        Some(Sample {
            sequence: *sequence,
            image: Some(image.clone()),
            frame: None,
            position: None,
        })
    }
}
/// One coherent nonblocking renderer observation. None image explicitly withdraws pixels.
pub(super) struct Sample {
    pub sequence: u64,
    pub image: Option<GpuImage>,
    pub frame: Option<super::TimedFrameTrace>,
    pub position: Option<FramePosition>,
}

/// Nonblocking source clock projection at a renderer's common input-sampling instant.
pub trait GpuFrameClock: Send + Sync {
    /// None retains the renderer's prior pixels rather than waiting on another owner.
    fn position_at(&self, instant: Instant) -> Option<FramePosition>;
}

/// Result of bounded scheduled publication. Busy returns the completed image for retry.
pub enum GpuFramePublication {
    /// Displaced storage must be destroyed after releasing the outer owner lock.
    Published([Option<GpuImage>; 3]),
    /// Two unexpired windows are already retained; no publication occurred.
    Busy(GpuImage),
}

/// How a scheduled source handles gaps between completed presentation windows.
#[derive(Clone, Copy, Debug, Default)]
pub enum GpuFrameSampling {
    /// Expose only the current clock window.
    #[default]
    Due,
    /// During forward playback, expose the latest past image when no current image is ready.
    ForwardHold,
}

/// Fixed-descriptor GPU source with immediate or bounded timestamp-based publication.
#[derive(Clone)]
pub struct GpuFrameStream {
    id: uuid::Uuid,
    descriptor: TextureDescriptor,
    adapter: AdapterId,
    publication: Arc<Publication>,
    clock: Option<Arc<dyn GpuFrameClock>>,
    sampling: GpuFrameSampling,
    timing: Option<super::timing::Clock>,
    live: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

/// Writers serialize their bounded update, but a renderer can always read the last
/// complete publication without contending with the next one.
struct Publication {
    writer: Mutex<()>,
    current: arc_swap::ArcSwap<State>,
}

impl std::fmt::Debug for GpuFrameStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuFrameStream")
            .field("descriptor", &self.descriptor)
            .field("adapter", &self.adapter)
            .finish_non_exhaustive()
    }
}
impl GpuFrameStream {
    /// Create an empty source; the producer must admit storage before publishing images.
    pub fn new(descriptor: TextureDescriptor, adapter: AdapterId) -> Self {
        Self::with_state(descriptor, adapter, State::default())
    }
    fn with_state(descriptor: TextureDescriptor, adapter: AdapterId, state: State) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            descriptor,
            adapter,
            publication: Arc::new(Publication {
                writer: Mutex::new(()),
                current: arc_swap::ArcSwap::from_pointee(state),
            }),
            clock: None,
            sampling: GpuFrameSampling::default(),
            timing: None,
            live: None,
        }
    }
    fn with_recent_frame(
        descriptor: TextureDescriptor,
        adapter: AdapterId,
        max_age: Duration,
        max_sample_gap: Duration,
    ) -> Self {
        let recent = Some(RecentFrame {
            max_age,
            max_sample_gap,
            current_at: None,
            previous: None,
        });
        Self::with_state(
            descriptor,
            adapter,
            State {
                recent,
                ..State::default()
            },
        )
    }
    /// Opaque publication lifetime, shared by clones and independent of renderer generations.
    pub fn id(&self) -> uuid::Uuid {
        self.id
    }

    /// Immutable sampled RGB contract installed with a plan.
    pub fn descriptor(&self) -> TextureDescriptor {
        self.descriptor
    }
    /// Adapter required by every source image and renderer import.
    pub fn adapter(&self) -> AdapterId {
        self.adapter
    }
    /// Binds this consumer view to a nonblocking, permanently revocable lifetime.
    /// Revocation withdraws the image even from a clone installed in a render plan.
    pub fn guarded_by(mut self, is_live: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        let previous = self.live.take();
        self.live = Some(Arc::new(move || {
            is_live() && previous.as_ref().is_none_or(|guard| guard())
        }));
        self
    }
    /// Release obsolete committed slots before allocating an image for a new clock epoch.
    /// Existing renderers retain their copied pixels; this is not an explicit withdrawal.
    /// Dispose the returned immutable images after releasing any outer owner lock.
    pub fn begin_epoch(&self, epoch: golden_time::TimeEpoch) -> Result<[Option<GpuImage>; 3], &'static str> {
        let _writer = self
            .publication
            .writer
            .lock()
            .map_err(|_| "GPU image stream poisoned")?;
        let mut state = self.publication.current.load().as_ref().clone();
        if state.epoch == Some(epoch) {
            return Ok([None, None, None]);
        }
        state.epoch = Some(epoch);
        state.withheld = true;
        let old = state.image.take();
        let [a, b] = state.retire_pending();
        self.publication.current.store(Arc::new(state));
        Ok([old, a, b])
    }
    /// Publish only a completed image, or withdraw. Dispose displaced storage outside locks.
    pub fn publish(&self, image: Option<GpuImage>) -> Result<(), &'static str> {
        self.replace(image).map(drop)
    }
    /// Replace under an owner's epoch fence, returning old handle/storage ownership so it
    /// can be disposed after that outer control lock is released.
    pub fn replace(&self, image: Option<GpuImage>) -> Result<[Option<GpuImage>; 3], &'static str> {
        if image
            .as_ref()
            .is_some_and(|image| image.descriptor() != self.descriptor || image.adapter != self.adapter)
        {
            return Err("GPU stream image contract changed");
        }
        let _writer = self
            .publication
            .writer
            .lock()
            .map_err(|_| "GPU image stream poisoned")?;
        let mut state = self.publication.current.load().as_ref().clone();
        let prior = state.sequence;
        let sequence = prior.checked_add(1).ok_or("GPU stream sequence exhausted")?;
        let publishing = image.is_some();
        let old = std::mem::replace(&mut state.image, image);
        let retired = if let Some(recent) = &mut state.recent {
            let [old, previous] = recent.advance(prior, old, publishing.then(Instant::now));
            [old, previous, None]
        } else {
            let [a, b] = state.retire_pending();
            [old, a, b]
        };
        state.sequence = sequence;
        state.withheld = false;
        self.publication.current.store(Arc::new(state));
        Ok(retired)
    }
    /// Queue a completed frame without making it visible before its presentation window.
    pub fn replace_scheduled(
        &self,
        image: GpuImage,
        window: FrameWindow,
        now: FramePosition,
    ) -> Result<GpuFramePublication, &'static str> {
        if self.clock.is_none() || image.descriptor() != self.descriptor || image.adapter != self.adapter {
            return Err("scheduled GPU stream contract changed");
        }
        let _writer = self
            .publication
            .writer
            .lock()
            .map_err(|_| "GPU image stream poisoned")?;
        let mut state = self.publication.current.load().as_ref().clone();
        let sequence = state.sequence.checked_add(1).ok_or("GPU stream sequence exhausted")?;
        let published = self.timing.and_then(|clock| clock.stamp());
        let result = match state.scheduled.publish(window, (sequence, image, published), now) {
            Ok(retired) => {
                state.sequence = sequence;
                state.withheld = false;
                let [a, b] = retired;
                let old = state.image.take();
                self.publication.current.store(Arc::new(state));
                GpuFramePublication::Published([old, a.map(|(_, image, _)| image), b.map(|(_, image, _)| image)])
            }
            Err((_, image, _)) => GpuFramePublication::Busy(image),
        };
        Ok(result)
    }
    #[cfg(test)]
    pub(super) fn sample(&self) -> Option<Sample> {
        self.sample_at(Instant::now())
    }
    pub(super) fn sample_at(&self, instant: Instant) -> Option<Sample> {
        self.sample_after(instant, None)
    }
    pub(super) fn sample_after(&self, instant: Instant, last: Option<(u64, Instant)>) -> Option<Sample> {
        if self.live.as_ref().is_some_and(|guard| !guard()) {
            return Some(Sample {
                sequence: u64::MAX,
                image: None,
                frame: None,
                position: None,
            });
        }
        let state = self.publication.current.load();
        if state.withheld {
            return None;
        }
        if !state.scheduled.is_empty() {
            let now = self.clock.as_ref()?.position_at(instant)?;
            let (window, (sequence, image, published)) = match self.sampling {
                GpuFrameSampling::Due => state.scheduled.sample(now),
                GpuFrameSampling::ForwardHold => state.scheduled.sample_or_forward_hold(now),
            }?;
            return Some(Sample {
                sequence: *sequence,
                image: Some(image.clone()),
                position: Some(now),
                frame: Some(super::TimedFrameTrace {
                    pts_nanos: window.pts().as_nanos(),
                    start_nanos: window.start().as_nanos(),
                    end_nanos: window.end().map(|end| end.as_nanos()),
                    publication_qpc: *published,
                }),
            });
        }
        Some(state.immediate(instant, last))
    }
    pub(crate) fn retained_bytes(&self) -> usize {
        size_of::<Publication>() + size_of::<State>() + 4 * size_of::<usize>()
    }
}

impl State {
    fn retire_pending(&mut self) -> [Option<GpuImage>; 2] {
        if let Some(recent) = &mut self.recent {
            recent.current_at = None;
            return [recent.retire_previous(), None];
        }
        self.scheduled.clear().map(|frame| frame.map(|(_, image, _)| image))
    }

    fn immediate(&self, instant: Instant, last: Option<(u64, Instant)>) -> Sample {
        if let Some(recent) = &self.recent
            && let Some(last) = last
            && let Some(sample) = recent.successor(last, self.sequence, instant)
        {
            return sample;
        }
        Sample {
            sequence: self.sequence,
            image: self.image.clone(),
            frame: None,
            position: None,
        }
    }
}

#[cfg(test)]
pub(in crate::native) mod tests;
