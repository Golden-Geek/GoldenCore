use serde::{Serialize, de::DeserializeOwned};

use super::*;
use crate::extensions::{DiagnosticCode, QualifiedId};
use golden_protocol::UiNodeMetaDto;

type Invoke<T> = Box<
    dyn FnOnce(&ProductionRuntime<T>, ExtensionOperationGuard) -> Result<AppliedUiTransaction, ApplicationError> + Send,
>;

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
            runtime.apply_extension_app_decision(guard, command, observe, propose)
        }))
    }

    pub(super) fn invoke(
        self,
        runtime: &ProductionRuntime<T>,
        guard: ExtensionOperationGuard,
    ) -> Result<AppliedUiTransaction, ApplicationError> {
        (self.0)(runtime, guard)
    }
}

pub(super) struct ExtensionOperationGuard {
    pub project: ProjectGeneration,
    pub expected_meta: Option<(NodeId, Box<UiNodeMetaDto>)>,
    pub client: Option<UiClientLease>,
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
        if self.client.as_ref().is_some_and(UiClientLease::is_closed) {
            return Err((DiagnosticCode::Cancelled, "UI connection closed".into()));
        }
        if let Some((id, meta)) = &self.expected_meta
            && state
                .engine
                .ui_node_dto_for_event_without_catalog_snapshot(*id)
                .as_ref()
                .map(|node| &node.meta)
                != Some(meta.as_ref())
        {
            return Err((DiagnosticCode::StaleTarget, "command target metadata changed".into()));
        }
        T::validate_ui_intent(&state.engine, &self.intent).map_err(|message| (DiagnosticCode::Rejected, message))
    }
}

pub(super) fn extension_app_operation<T: ProjectLifecycle>(
    intent: &UiEditIntent,
) -> Option<Result<ExtensionAppOperation<T>, String>> {
    let UiEditIntent::InvokeAppOperation {
        namespace,
        operation,
        payload,
    } = intent
    else {
        return None;
    };
    if !app_operations::valid_names(namespace, operation)
        || (T::presets_enabled() && namespace == golden_protocol::PRESET_OPERATION_NAMESPACE)
    {
        return None;
    }
    T::extension_app_operation(namespace, operation, payload)
}

pub(super) fn operation_rejection<T: ProjectLifecycle>(
    runtime: &ProductionRuntime<T>,
    error: ApplicationError,
) -> Result<AppliedUiTransaction, ApplicationError> {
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
