use std::{
    collections::{BTreeSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use crate::extensions::{
    ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, LocalId, WireCounter,
    guest::{QuotaPermit, RequestQuota},
    native_helper::{NativeStreamFrame, NativeStreamLayout},
};

#[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
pub(in super::super) mod gpu;

#[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
mod owner;
#[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
pub(super) use owner::OwnerStreams;

const STREAMS_PER_HELPER: usize = 4;
const MAPPING_BUDGET_PER_HELPER: usize = 128 * 1024 * 1024;
// Cover allocation rounding on each supported desktop OS.
const MAPPING_GRANULARITY: usize = 64 * 1024;

/// A frame copied from a native helper mapping into app-owned bytes.
#[derive(Debug)]
pub struct NativeStreamSample {
    /// Increasing sequence in this stream.
    pub sequence: WireCounter,
    /// The used payload bytes in the negotiated format.
    pub bytes: Vec<u8>,
}

/// One local consumer of a bounded native helper stream in a published generation.
/// Dropping the subscription returns unread slots and requests mapping retirement.
pub struct NativeStreamSubscription {
    lease: ExtensionLease,
    mailbox: Arc<Mutex<Mailbox>>,
}

impl NativeStreamSubscription {
    /// Takes the oldest frame and returns its slot to the helper. `None` includes an offer
    /// awaiting acceptance. A declined or retired stream returns a diagnostic.
    pub fn try_receive(&self) -> ContractResult<Option<NativeStreamSample>> {
        self.lease.check()?;
        let mut mailbox = self.mailbox.lock().expect("native stream mailbox poisoned");
        if let Some(fault) = &mailbox.fault {
            return Err(fault.clone());
        }
        let sample = mailbox.frames.pop_front().map(|(frame, bytes)| {
            mailbox.released.push(frame);
            NativeStreamSample {
                sequence: frame.sequence,
                bytes,
            }
        });
        self.lease.check()?;
        Ok(sample)
    }
}

impl Drop for NativeStreamSubscription {
    fn drop(&mut self) {
        self.mailbox.lock().expect("native stream mailbox poisoned").close();
    }
}

#[derive(Default)]
struct Mailbox {
    closed: bool,
    fault: Option<Box<Diagnostic>>,
    frames: VecDeque<(NativeStreamFrame, Vec<u8>)>,
    released: Vec<NativeStreamFrame>,
}

impl Mailbox {
    fn close(&mut self) {
        self.closed = true;
        self.released.extend(self.frames.drain(..).map(|(frame, _)| frame));
    }
}

pub(super) struct StreamTraffic {
    scopes: BTreeSet<LocalId>,
    negotiated: AtomicBool,
    requests: mpsc::SyncSender<StreamRequest>,
    owner_budget: Arc<RequestQuota>,
    host_budget: Arc<RequestQuota>,
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    pub(super) gpu: gpu::GpuTraffic,
}

pub(super) struct StreamRequest {
    scope: LocalId,
    layout: NativeStreamLayout,
    backing: RequestBacking,
    // Both permits stay in the owner until explicit detach or verified tree retirement.
    _permits: [QuotaPermit; 2],
}

enum RequestBacking {
    Mapping(Arc<Mutex<Mailbox>>),
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    Gpu(gpu::GpuRequest),
}

impl StreamTraffic {
    #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
    pub(super) fn new(
        scopes: BTreeSet<LocalId>,
        host_budget: Arc<RequestQuota>,
        #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))] gpu: gpu::GpuTraffic,
    ) -> (Self, mpsc::Receiver<StreamRequest>) {
        let (requests, receiver) = mpsc::sync_channel(STREAMS_PER_HELPER);
        (
            Self {
                scopes,
                negotiated: AtomicBool::new(false),
                requests,
                owner_budget: Arc::new(RequestQuota::new(STREAMS_PER_HELPER, MAPPING_BUDGET_PER_HELPER)),
                host_budget,
                #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
                gpu,
            },
            receiver,
        )
    }

    #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
    pub(super) fn can_offer(&self) -> bool {
        !self.scopes.is_empty()
    }

    #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
    pub(super) fn set_negotiated(&self, negotiated: bool) {
        self.negotiated.store(negotiated, Ordering::Release);
    }

    pub(super) fn subscribe(
        &self,
        lease: &ExtensionLease,
        scope: &LocalId,
        layout: NativeStreamLayout,
    ) -> ContractResult<NativeStreamSubscription> {
        lease.check()?;
        if !self.scopes.contains(scope) {
            return Err(issue(
                DiagnosticCode::PermissionDenied,
                "native shared stream scope is not approved",
            ));
        }
        if !self.negotiated.load(Ordering::Acquire) {
            return Err(issue(
                DiagnosticCode::Unavailable,
                "helper did not negotiate shared streams",
            ));
        }
        let capacity = layout
            .capacity_bytes()
            .ok_or_else(|| issue(DiagnosticCode::Rejected, "native stream layout is outside its bounds"))?
            as usize;
        // Charge both the mapped pages and the worst-case copy queue of one frame per slot.
        let bytes = capacity.next_multiple_of(MAPPING_GRANULARITY) + capacity;
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        self.enqueue(scope, layout, RequestBacking::Mapping(mailbox.clone()), bytes)?;
        let subscription = NativeStreamSubscription {
            lease: lease.clone(),
            mailbox,
        };
        lease.check()?;
        Ok(subscription)
    }

    fn enqueue(
        &self,
        scope: &LocalId,
        layout: NativeStreamLayout,
        backing: RequestBacking,
        bytes: usize,
    ) -> ContractResult<()> {
        let reserve = |quota: &Arc<RequestQuota>| {
            quota
                .reserve(bytes)
                .map_err(|_| issue(DiagnosticCode::Busy, "native stream capacity exhausted"))
        };
        let request = StreamRequest {
            scope: scope.clone(),
            layout,
            backing,
            _permits: [reserve(&self.owner_budget)?, reserve(&self.host_budget)?],
        };
        self.requests.try_send(request).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => issue(DiagnosticCode::Busy, "native stream queue is full"),
            mpsc::TrySendError::Disconnected(_) => {
                issue(DiagnosticCode::Unavailable, "native stream owner disconnected")
            }
        })
    }
}

fn issue(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}
