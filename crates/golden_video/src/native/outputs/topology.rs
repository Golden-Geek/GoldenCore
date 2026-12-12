use std::sync::{Arc, Mutex, mpsc};

use golden_time::RationalRate;

use super::OutputBinding;
use crate::runtime::RuntimeConfig;

/// A replaceable native consumer and its output cadence. A Window must carry the
/// lease for the exact HWND used by its binding.
#[derive(Clone)]
pub struct OutputAttachment {
    pub(crate) binding: OutputBinding,
    pub(crate) rate: RationalRate,
    pub(crate) lease: Option<Arc<dyn Send + Sync>>,
}

impl OutputAttachment {
    /// Describes a non-window consumer. The renderer validates the complete set.
    pub fn new(binding: OutputBinding, rate: RationalRate) -> Self {
        Self {
            binding,
            rate,
            lease: None,
        }
    }

    /// Retains the host object which owns the binding's raw window handle.
    ///
    /// # Safety
    /// The lease must keep the binding's exact HWND valid until dropped, and the
    /// host must prevent other renderers from attaching to that window.
    pub unsafe fn with_window_lease(mut self, lease: Arc<dyn Send + Sync>) -> Self {
        self.lease = Some(lease);
        self
    }

    /// True while another attachment clone retains the lease. A host may keep an
    /// independent clone so final window destruction runs on its own worker.
    pub fn window_lease_retained(&self) -> bool {
        self.lease.as_ref().is_some_and(|lease| Arc::strong_count(lease) > 1)
    }
}

pub(crate) struct Request {
    pub outputs: Vec<OutputAttachment>,
    pub runtime: RuntimeConfig,
    pub result: mpsc::SyncSender<Result<(), String>>,
}

#[derive(Clone, Default)]
pub(crate) struct Mailbox(Arc<Mutex<Option<Request>>>);

impl Mailbox {
    pub(crate) fn enqueue(
        &self,
        outputs: Vec<OutputAttachment>,
        runtime: RuntimeConfig,
    ) -> Result<mpsc::Receiver<Result<(), String>>, String> {
        if outputs.len() > runtime.plan_limits.max_outputs {
            return Err("Too many native output attachments".into());
        }
        let mut pending = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if pending.is_some() {
            return Err("A native output update is already pending".into());
        }
        let (result, receiver) = mpsc::sync_channel(1);
        *pending = Some(Request {
            outputs,
            runtime,
            result,
        });
        Ok(receiver)
    }

    pub(crate) fn take(&self) -> Option<Request> {
        self.0.lock().unwrap_or_else(|error| error.into_inner()).take()
    }
}
