use std::{
    num::NonZeroUsize,
    sync::{Arc, mpsc},
    time::Duration,
};

use golden_extension_runtime::{OperationError, OperationReply, OperationRequest, OperationWorker};
use golden_extensions::ExtensionDiscovery;
use golden_io::{RetirementPool, WorkerNotifier};
use golden_protocol::{UiExtensionOperationRequest, UiExtensionOperationResult};
use thiserror::Error;

use super::{ApplicationError, ControlError, ProductionRuntime, ProjectLifecycle};

/// Maximum encoded input or output for a hosted extension operation.
pub const MAX_EXTENSION_OPERATION_BYTES: usize = golden_extension_runtime::MAX_OPERATION_BYTES;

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
        let guard = reply.project().clone();
        let bytes = reply.into_result()?;
        let value = serde_json::from_slice(&bytes)
            .map_err(|error| ExtensionDispatchError::Guest(format!("extension output is not valid JSON: {error}")))?;
        if !guard.is_current() {
            return Err(ExtensionDispatchError::Retired);
        }
        Ok(UiExtensionOperationResult {
            project_generation: self.generation,
            value,
        })
    }
}

pub(super) fn start_worker(
    catalog: Option<&Arc<ExtensionDiscovery>>,
) -> Result<Option<OperationWorker>, ApplicationError> {
    let Some(catalog) = catalog.filter(|catalog| {
        catalog
            .packages()
            .any(|package| !package.manifest().operations.is_empty())
    }) else {
        return Ok(None);
    };
    let lifetimes = RetirementPool::new(NonZeroUsize::MIN);
    OperationWorker::start(catalog.clone(), &lifetimes, WorkerNotifier::new(|| {}))
        .map(Some)
        .map_err(|error| format!("could not start extension operation worker: {error}").into())
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Queue a JSON operation against the current project. Its result has no implicit authored effects.
    pub fn start_extension_operation(
        &self,
        request: UiExtensionOperationRequest,
    ) -> Result<PendingExtensionOperation, ExtensionDispatchError> {
        let worker = self
            .inner
            .extension_worker
            .as_ref()
            .ok_or(ExtensionDispatchError::Unavailable)?;
        let input = serde_json::to_vec(&request.input)
            .map_err(|error| ExtensionDispatchError::InvalidInput(error.to_string()))?;
        let generation = request.project_generation;
        let guard = self
            .inner
            .control
            .call(move |state| state.extension_project_guard(generation))?
            .output
            .ok_or(ExtensionDispatchError::Retired)?;
        // The reply slot belongs to this invocation.
        let receiver = worker.submit_ticket(OperationRequest {
            request_id: 0,
            operation: request.operation,
            input,
            project: guard,
        })?;
        Ok(PendingExtensionOperation { generation, receiver })
    }
}
