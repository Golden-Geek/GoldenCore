use crate::web::frame_stream::Stream;

use super::Frame;

/// Latest macOS browser surface for a single viewport and live renderer generation.
pub type FrameStream = Stream<Frame>;

impl FrameStream {
    /// Publish an authenticated helper frame. The release runs after all GPU readers finish,
    /// or if its descriptor is rejected.
    ///
    /// # Safety
    /// The helper must finish writing the surface before export and wait for this frame's
    /// release before reusing it. The caller checks page identity and viewport revision.
    pub unsafe fn publish(
        &self,
        frame: Frame,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Result<(), &'static str> {
        if !self.accepts(frame.descriptor) {
            drop(frame);
            release();
            return Err("browser IOSurface does not match the stream");
        }
        self.publish_image(frame, release)
    }
}
