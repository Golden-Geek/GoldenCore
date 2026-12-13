//! CPU operations for Golden extensions. The worker owns guest code and memory.

mod guest;

pub use guest::CompiledOperation;

use std::{
    mem::size_of,
    num::NonZeroUsize,
    sync::{Arc, mpsc},
};

use golden_extensions::{ExtensionDiscovery, split_qualified_id};
use golden_io::{
    BoundedWorker, PendingDrain, PendingSendError, RetirementPool, RevisionGuard, WorkerLimits, WorkerNotifier,
    WorkerStartError,
};
use thiserror::Error;

/// Maximum request and response size for an operation.
pub const MAX_OPERATION_BYTES: usize = 1024 * 1024;
const MAX_QUEUED_BYTES: usize = 8 * MAX_OPERATION_BYTES;
const MAX_QUEUED_ITEMS: usize = 32;

/// An invocation captures immutable input and the project revision that authorized it.
pub struct OperationRequest {
    pub request_id: u64,
    pub operation: String,
    pub input: Vec<u8>,
    pub project: RevisionGuard,
}

/// Outcome delivered to the owner of the document transaction.
pub struct OperationReply {
    pub request_id: u64,
    project: RevisionGuard,
    result: Result<Vec<u8>, OperationError>,
}

impl OperationReply {
    /// Access the captured fence so the host can recheck it at commit time.
    pub fn project(&self) -> &RevisionGuard {
        &self.project
    }

    /// Read the result if its project revision is still current.
    pub fn into_result(self) -> Result<Vec<u8>, OperationError> {
        if self.project.is_current() {
            self.result
        } else {
            Err(OperationError::Retired)
        }
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum OperationError {
    #[error("extension operation `{0}` is unavailable")]
    Unavailable(String),
    #[error("extension operation ID is invalid")]
    InvalidId,
    #[error("extension operation input exceeds {MAX_OPERATION_BYTES} bytes")]
    InputTooLarge,
    #[error("extension operation output exceeds {MAX_OPERATION_BYTES} bytes")]
    OutputTooLarge,
    #[error("extension operation queue is full")]
    Busy,
    #[error("extension operation worker has stopped")]
    Closed,
    #[error("extension operation belongs to a retired project")]
    Retired,
    #[error("extension operation CPU runtime failed to start: {0}")]
    Initialization(String),
    #[error("extension module failed to compile: {0}")]
    Compilation(String),
    #[error("extension module exceeds the size limit")]
    ModuleTooLarge,
    #[error("extension modules cannot have imports")]
    Imports,
    #[error("extension module does not implement the operation ABI: {0}")]
    Abi(String),
    #[error("extension operation exhausted its instruction budget")]
    Fuel,
    #[error("extension operation trapped: {0}")]
    Trap(String),
}

/// One app-owned worker serving an immutable snapshot of installed packages.
pub struct OperationWorker {
    worker: BoundedWorker<Invocation, OperationReply>,
}

struct Invocation {
    request: OperationRequest,
    ticket: Option<mpsc::SyncSender<OperationReply>>,
}

impl OperationWorker {
    /// Start a dedicated worker with bounded queues and the host's retirement and wake mechanisms.
    pub fn start(
        catalog: Arc<ExtensionDiscovery>,
        lifetimes: &RetirementPool,
        notifier: WorkerNotifier,
    ) -> Result<Self, WorkerStartError> {
        let limits = WorkerLimits {
            command_items: MAX_QUEUED_ITEMS,
            command_weight: MAX_QUEUED_BYTES,
            event_items: MAX_QUEUED_ITEMS,
            event_weight: MAX_QUEUED_BYTES,
        };
        let worker = BoundedWorker::<Invocation, OperationReply>::spawn_notified(
            "golden-extension-operations",
            lifetimes,
            limits,
            notifier,
            move |context| {
                let mut guest = guest::GuestEngine::new();
                while let Some(Invocation { request, ticket }) = context.receive() {
                    let result = if request.project.is_current() {
                        match &mut guest {
                            Ok(guest) => guest.invoke(&catalog, &request),
                            Err(error) => Err(error.clone()),
                        }
                    } else {
                        Err(OperationError::Retired)
                    };
                    let weight = size_of::<OperationReply>()
                        + match &result {
                            Ok(bytes) => bytes.capacity(),
                            Err(error) => error.retained_bytes(),
                        };
                    let reply = OperationReply {
                        request_id: request.request_id,
                        project: request.project,
                        result,
                    };
                    if let Some(ticket) = ticket {
                        // The caller owns a single reply slot. Disconnecting never blocks the worker.
                        let _ = ticket.try_send(reply);
                    } else if context.publish_weighted(reply, weight).is_err() {
                        break;
                    }
                }
            },
        )?;
        Ok(Self { worker })
    }

    /// Enqueue work without waiting for compilation, guest execution or reply capacity.
    pub fn submit(&self, request: OperationRequest) -> Result<(), OperationError> {
        self.enqueue(request, None)
    }

    /// Direct one reply to a caller-owned slot instead of the shared event queue.
    pub fn submit_ticket(&self, request: OperationRequest) -> Result<mpsc::Receiver<OperationReply>, OperationError> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.enqueue(request, Some(sender))?;
        Ok(receiver)
    }

    fn enqueue(
        &self,
        request: OperationRequest,
        ticket: Option<mpsc::SyncSender<OperationReply>>,
    ) -> Result<(), OperationError> {
        if !request.project.is_current() {
            return Err(OperationError::Retired);
        }
        if request.input.len() > MAX_OPERATION_BYTES {
            return Err(OperationError::InputTooLarge);
        }
        if split_qualified_id(&request.operation).is_none() {
            return Err(OperationError::InvalidId);
        }
        let weight = size_of::<Invocation>() + request.operation.capacity() + request.input.capacity();
        self.worker
            .send_weighted(Invocation { request, ticket }, weight)
            .map_err(|error| match error {
                PendingSendError::Full(_) => OperationError::Busy,
                PendingSendError::Disconnected(_) => OperationError::Closed,
            })
    }

    /// Drain up to the supplied number of replies without blocking.
    pub fn drain(&self, output: &mut Vec<OperationReply>, budget: NonZeroUsize) -> PendingDrain {
        self.worker.drain_events(output, budget)
    }
}

impl OperationError {
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Unavailable(message)
            | Self::Initialization(message)
            | Self::Compilation(message)
            | Self::Abi(message)
            | Self::Trap(message) => message.capacity(),
            _ => 0,
        }
    }
}
