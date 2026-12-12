use std::{
    io::{self, Write},
    num::NonZeroUsize,
    sync::{Arc, mpsc},
    time::Duration,
};

use golden_extension_runtime::{OperationError, OperationReply, OperationRequest, OperationWorker};
use golden_extensions::ExtensionDiscovery;
use golden_io::{RetirementPool, RevisionGuard, RevisionSource, WorkerNotifier};
use golden_protocol::{UiExtensionOperationRequest, UiExtensionOperationResult};
use thiserror::Error;

use crate::{engine::Engine, node::Node, script::app_operations::PendingScriptAppOperation};

use super::{ApplicationError, ControlError, ProductionRuntime, ProjectLifecycle};

/// Maximum encoded input or output for a hosted extension operation.
pub const MAX_EXTENSION_OPERATION_BYTES: usize = golden_extension_runtime::MAX_OPERATION_BYTES;
pub(super) const SCRIPT_NAMESPACE: &str = "golden.extensions";

/// One project lifetime with access to the host session's worker and compiled modules.
pub(crate) struct ProjectOperationScope {
    worker: Arc<OperationWorker>,
    revision: RevisionSource,
}

impl ProjectOperationScope {
    fn new(worker: Arc<OperationWorker>) -> Self {
        Self {
            worker,
            revision: RevisionSource::default(),
        }
    }

    pub(crate) fn retire(&self) {
        self.revision.advance();
    }

    pub(crate) fn next_project(&self) -> Self {
        Self::new(self.worker.clone())
    }

    fn guard(&self) -> RevisionGuard {
        self.revision.reader().guard_at(0)
    }
}

/// Failure to authorize, run, or decode a hosted extension operation.
#[derive(Debug, Error)]
pub enum ExtensionDispatchError {
    /// There is no operation worker for this host session.
    #[error("extension operations are unavailable")]
    Unavailable,
    /// The caller's project generation no longer owns the session.
    #[error("extension operation belongs to a retired project")]
    Retired,
    /// The bounded queue has no room for another invocation.
    #[error("extension operation queue is full")]
    Busy,
    /// The caller's wait expired.
    #[error("extension operation did not finish in time")]
    TimedOut,
    /// The operation ID is malformed or the payload exceeds the input boundary.
    #[error("{0}")]
    InvalidInput(String),
    /// The module or its output failed host validation.
    #[error("{0}")]
    Guest(String),
    /// The runtime could not admit the request on its control actor.
    #[error(transparent)]
    Control(#[from] ControlError),
}

impl From<OperationError> for ExtensionDispatchError {
    fn from(error: OperationError) -> Self {
        match error {
            OperationError::Retired => Self::Retired,
            OperationError::Busy => Self::Busy,
            OperationError::Closed => Self::Unavailable,
            OperationError::InvalidId | OperationError::InputTooLarge => Self::InvalidInput(error.to_string()),
            _ => Self::Guest(error.to_string()),
        }
    }
}

/// A caller-owned reply to an invocation already queued on the WebAssembly worker.
pub struct PendingExtensionOperation {
    generation: u64,
    receiver: mpsc::Receiver<OperationReply>,
}

impl PendingExtensionOperation {
    /// Wait on the calling thread. Never wait from the control actor or a render callback.
    pub fn wait(self, timeout: Duration) -> Result<UiExtensionOperationResult, ExtensionDispatchError> {
        let reply = self.receiver.recv_timeout(timeout).map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => ExtensionDispatchError::TimedOut,
            mpsc::RecvTimeoutError::Disconnected => ExtensionDispatchError::Unavailable,
        })?;
        Ok(UiExtensionOperationResult {
            project_generation: self.generation,
            value: decode_reply(reply)?,
        })
    }
}

pub(super) fn start_worker(
    catalog: Option<&Arc<ExtensionDiscovery>>,
) -> Result<Option<ProjectOperationScope>, ApplicationError> {
    let Some(catalog) = catalog.filter(|catalog| {
        catalog
            .packages()
            .any(|package| !package.manifest().operations.is_empty())
    }) else {
        return Ok(None);
    };
    let lifetimes = RetirementPool::new(NonZeroUsize::MIN);
    OperationWorker::start(catalog.clone(), &lifetimes, WorkerNotifier::new(|| {}))
        .map(|worker| Some(ProjectOperationScope::new(Arc::new(worker))))
        .map_err(|error| format!("could not start extension operation worker: {error}").into())
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Queue a JSON operation against the current project. Its result has no implicit authored effects.
    pub fn start_extension_operation(
        &self,
        request: UiExtensionOperationRequest,
    ) -> Result<PendingExtensionOperation, ExtensionDispatchError> {
        let input = encode_input(&request.input)?;
        let generation = request.project_generation;
        let (worker, project) = self
            .inner
            .control
            .call(move |state| {
                if state.project_generation().get() != generation || state.project_pause_error().is_some() {
                    return Err(ExtensionDispatchError::Retired);
                }
                let operations = state
                    .engine
                    .extension_operations
                    .as_ref()
                    .ok_or(ExtensionDispatchError::Unavailable)?;
                Ok((operations.worker.clone(), operations.guard()))
            })?
            .output?;
        // The reply slot belongs to this invocation.
        let receiver = worker.submit_ticket(OperationRequest {
            request_id: 0,
            operation: request.operation,
            input,
            project,
        })?;
        Ok(PendingExtensionOperation { generation, receiver })
    }
}

pub(super) fn poll_script_operation<T: Node>(
    engine: &Engine<T>,
    pending: &mut PendingScriptAppOperation,
) -> Option<Result<serde_json::Value, ExtensionDispatchError>> {
    if let Some(ticket) = &pending.extension_reply {
        return match ticket.try_recv() {
            Ok(reply) => Some(decode_reply(reply)),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(ExtensionDispatchError::Unavailable)),
        };
    }
    let submit = || {
        let operations = engine
            .extension_operations
            .as_ref()
            .ok_or(ExtensionDispatchError::Unavailable)?;
        let invalid = || ExtensionDispatchError::InvalidInput("expected an extension operation and JSON input".into());
        let invocation = pending
            .request
            .payload()
            .as_object()
            .filter(|fields| fields.len() == 2)
            .ok_or_else(invalid)?;
        let operation = invocation
            .get("operation")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(invalid)?;
        let input = encode_input(invocation.get("input").ok_or_else(invalid)?)?;
        Ok(operations.worker.submit_ticket(OperationRequest {
            request_id: 0,
            operation: operation.to_owned(),
            input,
            project: operations.guard(),
        })?)
    };
    match submit() {
        Ok(ticket) => {
            pending.extension_reply = Some(ticket);
            None
        }
        Err(error) => Some(Err(error)),
    }
}

fn decode_reply(reply: OperationReply) -> Result<serde_json::Value, ExtensionDispatchError> {
    let guard = reply.project().clone();
    let bytes = reply.into_result()?;
    let value = serde_json::from_slice(&bytes)
        .map_err(|error| ExtensionDispatchError::Guest(format!("extension output is not valid JSON: {error}")));
    if !guard.is_current() {
        return Err(ExtensionDispatchError::Retired);
    }
    value
}

fn encode_input(value: &serde_json::Value) -> Result<Vec<u8>, ExtensionDispatchError> {
    #[derive(Default)]
    struct BoundedJson(Vec<u8>);

    impl Write for BoundedJson {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > MAX_EXTENSION_OPERATION_BYTES - self.0.len() {
                return Err(io::Error::other(OperationError::InputTooLarge));
            }
            self.0.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut buffer = BoundedJson::default();
    serde_json::to_writer(&mut buffer, value)
        .map_err(|error| ExtensionDispatchError::InvalidInput(error.to_string()))?;
    Ok(buffer.0)
}
