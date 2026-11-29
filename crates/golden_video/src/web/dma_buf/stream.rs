use crate::web::frame_stream::Stream;

use super::{Frame, Image};

#[cfg(test)]
#[path = "../../../tests/web_dma_buf/stream.rs"]
mod tests;

/// Latest Linux browser surface for a single viewport and live renderer generation.
pub type FrameStream = Stream<Image>;

impl FrameStream {
    /// Replace the latest image. The nonblocking release callback runs when the stream and all
    /// in-flight readers are done, including when the image is rejected.
    ///
    /// # Safety
    /// An admitted image must be a valid DMA-BUF on the bound GPU with the exact reported layout.
    /// The producer must have completed its writes and wait for `release` before reusing or
    /// reoffering the storage. The caller also checks page identity and viewport revision.
    pub unsafe fn publish(
        &self,
        frame: Frame,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Result<(), &'static str> {
        if !self.accepts(frame.image.descriptor()) || frame.image.planes().len() != 1 {
            drop(frame);
            release();
            return Err("browser DMA-BUF does not match the stream");
        }
        self.publish_image(frame.image, release)
    }
}
