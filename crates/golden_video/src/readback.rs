//! Bounded handoff from a renderer to a CPU preview consumer.

use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};

use golden_io::WorkerNotifier;

use crate::OutputId;
use crate::runtime::{CompletionToken, PlanIdentity};

/// A readback whose extent is taken from the texture selected by the installed render plan.
/// The same slot can produce differently sized frames over its lifetime.
pub struct PlanReadback {
    /// Output identity declared in the plan.
    pub id: OutputId,
    /// Nonblocking destination for the completed pixels.
    pub frames: ReadbackSink,
}

/// A CPU consumer with room for one completed frame awaiting pickup.
#[derive(Clone, Debug)]
pub struct ReadbackSink {
    sender: SyncSender<ReadbackFrame>,
    notifier: Option<WorkerNotifier>,
}

/// CPU-owned image with the publication fence of the GPU pass that produced it.
pub struct ReadbackFrame {
    /// Plan that populated staging, which may differ from the current active plan.
    pub plan: PlanIdentity,
    /// GPU submission that produced these pixels, independent of when the CPU received them.
    pub submission: CompletionToken,
    /// Tightly packed top-down opaque sRGB BGRA8 rows.
    pub pixels: Vec<u8>,
}

/// Creates an owned BGRA8 frame handoff. A slow receiver cannot enqueue more frames.
pub fn readback_channel() -> (ReadbackSink, Receiver<ReadbackFrame>) {
    let (sender, receiver) = sync_channel(1);
    (ReadbackSink { sender, notifier: None }, receiver)
}

impl ReadbackSink {
    /// Wake the CPU consumer after a frame enters the bounded queue.
    pub fn with_notifier(mut self, notifier: WorkerNotifier) -> Self {
        self.notifier = Some(notifier);
        self
    }

    /// Offers a completed frame without blocking or losing ownership on failure.
    pub fn try_send(&self, frame: ReadbackFrame) -> Result<(), TrySendError<ReadbackFrame>> {
        self.sender.try_send(frame)?;
        if let Some(notifier) = &self.notifier {
            notifier.notify();
        }
        Ok(())
    }
}
