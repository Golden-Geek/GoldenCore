use serde::{Serialize, de::DeserializeOwned};
use std::sync::{Weak, mpsc};

use super::*;
use crate::extensions::{DiagnosticCode, ExtensionLease, QualifiedId, RegistrySnapshot, guest::RequestQuota};
use golden_protocol::UiNodeMetaDto;
use golden_script::{ScriptAppOperationRequest, ScriptAppOperationResult};

mod guest;
pub(crate) use guest::{GuestCommandRequest, ProjectCommandTurn};

type Invoke<T> = Box<
    dyn FnOnce(&ProductionRuntime<T>, ExtensionOperationGuard) -> Result<ExtensionAppOperationReceipt, ApplicationError>
        + Send,
>;

pub(super) enum ExtensionAppOperationReceipt {
    Ui(Box<AppliedUiTransaction>),
    Script(ScriptAppOperationResult),
}

pub(super) enum ExtensionOperationReply {
    Ui(serde_json::Value),
    Script(ScriptAppOperationResult),
}

/// One app-owned operation backed by a typed extension decision. The host evaluates the
/// decision off the control actor and returns the ordinary application operation receipt.
pub struct ExtensionAppOperation<T: ProjectLifecycle>(Invoke<T>);

impl<T: ProjectLifecycle> ExtensionAppOperation<T> {
    /// Captures the same read-only observation and write proposal used by a native command.
    /// The output must be serializable before the proposed writes may commit.
    pub fn decision<I, O>(
        command: ExtensionDecisionCommand,
        observe: impl Fn(&Engine<T>, NodeId) -> Result<(Option<QualifiedId>, I), String> + Send + 'static,
        propose: impl FnOnce(&Engine<T>, NodeId, &O) -> Result<Vec<ExtensionParameterWrite>, String> + Send + 'static,
    ) -> Self
    where
        I: Clone + PartialEq + Serialize + Send + 'static,
        O: DeserializeOwned + Serialize + Send + 'static,
    {
        Self(Box::new(move |runtime, guard| {
            runtime.apply_extension_app_decision(None, guard, command, observe, propose)
        }))
    }

    pub(crate) fn package_decision<I, O>(
        owner: ExtensionLease,
        command: ExtensionDecisionCommand,
        observe: impl Fn(&Engine<T>, NodeId) -> Result<(Option<QualifiedId>, I), String> + Send + 'static,
        propose: impl FnOnce(&Engine<T>, NodeId, &O) -> Result<Vec<ExtensionParameterWrite>, String> + Send + 'static,
    ) -> Self
    where
        I: Clone + PartialEq + Serialize + Send + 'static,
        O: DeserializeOwned + Serialize + Send + 'static,
    {
        Self(Box::new(move |runtime, guard| {
            runtime.apply_extension_app_decision(Some(owner), guard, command, observe, propose)
        }))
    }
}

pub(super) struct ExtensionOperationWorkers<T: ProjectLifecycle> {
    runtime: Weak<ProductionRuntimeInner<T>>,
    requests: Arc<RequestQuota>,
}

impl<T: ProjectLifecycle> ExtensionOperationWorkers<T> {
    pub(super) fn new(runtime: &ProductionRuntime<T>) -> Self {
        Self {
            runtime: Arc::downgrade(&runtime.inner),
            requests: runtime.inner.extension_app_requests.clone(),
        }
    }

    pub(super) fn submit<R: Send + 'static>(
        &self,
        operation: Result<ExtensionAppOperation<T>, String>,
        bytes: usize,
        guard: impl FnOnce() -> ExtensionOperationGuard,
        complete: impl FnOnce(
            &ProductionRuntime<T>,
            Result<ExtensionAppOperationReceipt, ApplicationError>,
        ) -> Result<R, ApplicationError>
        + Send
        + 'static,
    ) -> Result<mpsc::Receiver<Result<R, ApplicationError>>, ApplicationError> {
        let permit = self.requests.reserve(bytes).map_err(ApplicationError::Extension)?;
        let guard = guard();
        let runtime = self.runtime.clone();
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("golden-extension-app-operation".into())
            .spawn(move || {
                let _permit = permit;
                let Some(inner) = runtime.upgrade() else {
                    let _ = send.send(Err(ApplicationError::Control(ControlError::cancelled())));
                    return;
                };
                let runtime = ProductionRuntime { inner };
                let result = operation
                    .map_err(ApplicationError::Operation)
                    .and_then(|operation| (operation.0)(&runtime, guard));
                let _ = send.send(complete(&runtime, result));
            })?;
        Ok(receive)
    }
}

pub(super) enum ExtensionOperationOwner {
    Ui {
        expected_meta: Option<(NodeId, Box<UiNodeMetaDto>)>,
        client: Option<UiClientLease>,
    },
    Script {
        source: NodeId,
        owner: Weak<()>,
    },
    Guest {
        check: guest::Check,
        deadline: Instant,
    },
}

impl ExtensionOperationOwner {
    fn check<T: ProjectLifecycle>(&self, state: &ProductionState<T>) -> Result<(), (DiagnosticCode, String)> {
        match self {
            Self::Ui { expected_meta, client } => {
                if client.as_ref().is_some_and(UiClientLease::is_closed) {
                    return Err((DiagnosticCode::Cancelled, "UI connection closed".into()));
                }
                if let Some((id, meta)) = expected_meta
                    && state
                        .engine
                        .ui_node_dto_for_event_without_catalog_snapshot(*id)
                        .as_ref()
                        .map(|node| &node.meta)
                        != Some(meta.as_ref())
                {
                    return Err((DiagnosticCode::StaleTarget, "command target metadata changed".into()));
                }
            }
            Self::Script { source, owner } => {
                if owner.strong_count() == 0 || !state.engine.is_effectively_enabled(*source) {
                    return Err((
                        DiagnosticCode::Cancelled,
                        "requesting script is no longer active".into(),
                    ));
                }
            }
            Self::Guest { check, .. } => {
                check().map_err(|error| (error.code, error.message))?;
            }
        }
        Ok(())
    }
}

pub(super) struct ExtensionOperationGuard {
    pub project: ProjectGeneration,
    pub owner: ExtensionOperationOwner,
    pub intent: UiEditIntent,
}

impl ExtensionOperationGuard {
    pub(super) fn check<T: ProjectLifecycle>(
        &self,
        state: &ProductionState<T>,
    ) -> Result<(), (DiagnosticCode, String)> {
        if self.project != state.project_generation() {
            return Err((DiagnosticCode::StaleProject, "project changed".into()));
        }
        self.owner.check(state)?;
        T::validate_ui_intent(&state.engine, &self.intent).map_err(|message| (DiagnosticCode::Rejected, message))
    }

    pub(super) fn admit_reply(&self, value: serde_json::Value) -> Result<ExtensionOperationReply, String> {
        match self.owner {
            ExtensionOperationOwner::Ui { .. } | ExtensionOperationOwner::Guest { .. } => {
                Ok(ExtensionOperationReply::Ui(value))
            }
            ExtensionOperationOwner::Script { .. } => {
                ScriptAppOperationRequest::admit_result(value).map(ExtensionOperationReply::Script)
            }
        }
    }

    pub(super) fn guest_deadline(&self) -> Option<Instant> {
        match self.owner {
            ExtensionOperationOwner::Guest { deadline, .. } => Some(deadline),
            _ => None,
        }
    }

    pub(super) fn check_guest_before_commit(&self) -> Result<(), (DiagnosticCode, String)> {
        if let ExtensionOperationOwner::Guest { check, .. } = &self.owner {
            check().map_err(|error| (error.code, error.message))?;
        }
        Ok(())
    }
}

pub(super) fn extension_app_operation<T: ProjectLifecycle>(
    intent: &UiEditIntent,
    registry: &RegistrySnapshot,
) -> Option<Result<ExtensionAppOperation<T>, String>> {
    let UiEditIntent::InvokeAppOperation {
        namespace,
        operation,
        payload,
    } = intent
    else {
        return None;
    };
    find_extension_app_operation::<T>(namespace, operation, payload, Some(registry))
}

pub(super) fn find_extension_app_operation<T: ProjectLifecycle>(
    namespace: &str,
    operation: &str,
    payload: &serde_json::Value,
    registry: Option<&RegistrySnapshot>,
) -> Option<Result<ExtensionAppOperation<T>, String>> {
    if namespace == "golden.extension-command" {
        return Some(match (operation, registry) {
            ("invoke", Some(registry)) => registry.item_command_operation(payload),
            ("invoke", None) => Err("The extension command registry is unavailable.".into()),
            _ => Err("Unknown extension command operation.".into()),
        });
    }
    if namespace == super::extension_viewport_gesture::NAMESPACE
        || !app_operations::valid_names(namespace, operation)
        || (T::presets_enabled() && namespace == golden_protocol::PRESET_OPERATION_NAMESPACE)
    {
        return None;
    }
    T::extension_app_operation(namespace, operation, payload)
}

pub(super) fn finish_ui_operation<T: ProjectLifecycle>(
    runtime: &ProductionRuntime<T>,
    result: Result<ExtensionAppOperationReceipt, ApplicationError>,
) -> Result<AppliedUiTransaction, ApplicationError> {
    let error = match result {
        Ok(ExtensionAppOperationReceipt::Ui(transaction)) => return Ok(*transaction),
        Ok(ExtensionAppOperationReceipt::Script(_)) => unreachable!("UI request produced a script receipt"),
        Err(error) => error,
    };
    let (code, message) = match error {
        ApplicationError::Extension(diagnostic) => (
            serde_json::to_value(diagnostic.code)
                .expect("diagnostic code is serializable")
                .as_str()
                .expect("diagnostic code is a string")
                .to_owned(),
            diagnostic.message,
        ),
        ApplicationError::Operation(message) => ("invalid_app_operation".into(), message),
        error => return Err(error),
    };
    let snapshot = runtime.read_model().current_snapshot();
    Ok(AppliedUiTransaction {
        project_generation: ProjectGeneration::new(snapshot.project_generation),
        acknowledgement: UiAck {
            success: false,
            status: UiAckStatus::Rejected,
            error_code: Some(code),
            error_message: Some(message),
            earliest_event_time: None,
            latest_event_time: None,
            history: snapshot.history.clone(),
            result: None,
            created_node: None,
        },
        events: UiEventBatch {
            from: Some(snapshot.at),
            to: Some(snapshot.at),
            runtime: None,
            events: Vec::new(),
        },
        preferences_changed: false,
        timing: ApplicationTransactionTiming::default(),
    })
}
