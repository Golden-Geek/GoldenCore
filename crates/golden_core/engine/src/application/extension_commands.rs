use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Serialize, de::DeserializeOwned};

use super::extension_app_operations::{ExtensionAppOperationReceipt, ExtensionOperationGuard, ExtensionOperationReply};
use super::*;
use crate::engine::{CausalBranch, EngineEditError, NodeAttachment};
use crate::extensions::{
    ChoiceRequest, ContractKey, DecisionChoice, DecisionModifiers, DecisionResult, Diagnostic, DiagnosticCode,
    DiagnosticPhase, ExtensionLease, QualifiedId, RegistrySnapshot, WireCounter, modifier_selection_changed,
    modifier_selections,
};
use crate::node::NodeUuid;
use crate::parameter::ParameterEventBehaviour;
use crate::ui_sync::UiAppOperationResult;

const MAX_COMMAND_WRITES: usize = 64;

/// Cancellation owned by the native caller. Once commit begins, the actor owns the outcome.
#[derive(Clone, Default)]
pub struct ExtensionCommandCancellation(Arc<AtomicBool>);

impl ExtensionCommandCancellation {
    /// Marks the command cancelled before its commit admission.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// A native app command that consumes one pure extension decision.
pub struct ExtensionDecisionCommand {
    /// User-facing edit label.
    pub label: String,
    /// Typed decision registered by the owner.
    pub key: ContractKey,
    /// Persistent identity of the command's target.
    pub target: NodeUuid,
    /// The caller can cancel up to the actor's commit admission.
    pub cancellation: ExtensionCommandCancellation,
}

/// An exact typed value proposed by the native app owner for its target subtree.
pub struct ExtensionParameterWrite {
    /// Persistent identity of the parameter.
    pub target: NodeUuid,
    /// Exact authored value, subject to the live parameter domain.
    pub value: ParamValue,
}

/// The authoritative result from the command's committing actor turn.
pub struct ExtensionDecisionReceipt<O> {
    /// Host-issued identity also carried in command diagnostics.
    pub request_id: WireCounter,
    /// Validated result and the route that produced it.
    pub decision: DecisionResult<O>,
    /// Project lifetime in which the decision was committed.
    pub project_generation: ProjectGeneration,
    /// History state and event bounds after committing the command.
    pub acknowledgement: UiAck,
    /// Published observation delta from the same actor turn.
    pub events: UiEventBatch,
}

struct CommandTicket<I> {
    registry: Arc<RegistrySnapshot>,
    project_generation: ProjectGeneration,
    target: NodeAttachment,
    document_revision: u64,
    graph_version: u64,
    choice: DecisionChoice,
    modifiers: DecisionModifiers,
    input: I,
    causal_branch: Option<CausalBranch>,
}

struct CommandCompletion<O> {
    receipt: ExtensionDecisionReceipt<O>,
    preferences_changed: bool,
    operation_reply: Option<ExtensionOperationReply>,
}

type EncodeReply<O> = fn(&DecisionResult<O>) -> Result<serde_json::Value, serde_json::Error>;

fn encode_operation_reply<O: Serialize>(result: &DecisionResult<O>) -> Result<serde_json::Value, serde_json::Error> {
    #[derive(Serialize)]
    struct Reply<'a, O> {
        implementation: &'a QualifiedId,
        requested: &'a Option<QualifiedId>,
        status: crate::extensions::ChoiceStatus,
        output: &'a O,
    }

    serde_json::to_value(Reply {
        implementation: &result.implementation,
        requested: &result.requested,
        status: result.status,
        output: &result.output,
    })
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Runs a native app-owned command from a host thread. The actor captures the input, the
    /// selected pure decision runs off the actor, and a second actor turn validates and commits.
    ///
    /// The callbacks must be bounded and read-only. `observe` is called again at completion
    /// to guard the exact inputs, including values that can change without advancing history.
    /// Only the trusted app owner can supply writes. Guest code receives decision data only.
    pub fn apply_extension_decision<I, O>(
        &self,
        command: ExtensionDecisionCommand,
        observe: impl Fn(&Engine<T>, NodeId) -> Result<(Option<QualifiedId>, I), String> + Send + 'static,
        propose: impl FnOnce(&Engine<T>, NodeId, &O) -> Result<Vec<ExtensionParameterWrite>, String> + Send + 'static,
    ) -> Result<ExtensionDecisionReceipt<O>, ApplicationError>
    where
        I: Clone + PartialEq + Serialize + Send + 'static,
        O: DeserializeOwned + Send + 'static,
    {
        self.apply_extension_decision_inner(None, None, None, command, observe, propose)
            .map(|done| done.receipt)
    }

    /// Runs a command as the package that received an observed change. The actor checks its
    /// live observation binding and separate command, write and autonomous permissions.
    pub fn apply_observed_extension_decision<I, O>(
        &self,
        cause: &ExtensionObservationCause,
        command: ExtensionDecisionCommand,
        observe: impl Fn(&Engine<T>, NodeId) -> Result<(Option<QualifiedId>, I), String> + Send + 'static,
        propose: impl FnOnce(&Engine<T>, NodeId, &O) -> Result<Vec<ExtensionParameterWrite>, String> + Send + 'static,
    ) -> Result<ExtensionDecisionReceipt<O>, ApplicationError>
    where
        I: Clone + PartialEq + Serialize + Send + 'static,
        O: DeserializeOwned + Send + 'static,
    {
        self.apply_extension_decision_inner(None, Some(cause.clone()), None, command, observe, propose)
            .map(|done| done.receipt)
    }

    pub(super) fn apply_extension_app_decision<I, O>(
        &self,
        package: Option<ExtensionLease>,
        guard: ExtensionOperationGuard,
        command: ExtensionDecisionCommand,
        observe: impl Fn(&Engine<T>, NodeId) -> Result<(Option<QualifiedId>, I), String> + Send + 'static,
        propose: impl FnOnce(&Engine<T>, NodeId, &O) -> Result<Vec<ExtensionParameterWrite>, String> + Send + 'static,
    ) -> Result<ExtensionAppOperationReceipt, ApplicationError>
    where
        I: Clone + PartialEq + Serialize + Send + 'static,
        O: DeserializeOwned + Serialize + Send + 'static,
    {
        let started = Instant::now();
        let done = self.apply_extension_decision_inner(
            package,
            None,
            Some((Arc::new(guard), encode_operation_reply::<O>)),
            command,
            observe,
            propose,
        )?;
        let value = match done.operation_reply.expect("app operation admitted its reply") {
            ExtensionOperationReply::Ui(value) => value,
            ExtensionOperationReply::Script(reply) => return Ok(ExtensionAppOperationReceipt::Script(reply)),
        };
        let receipt = done.receipt;
        Ok(ExtensionAppOperationReceipt::Ui(Box::new(AppliedUiTransaction {
            project_generation: receipt.project_generation,
            acknowledgement: UiAck {
                result: Some(UiAppOperationResult { value }),
                ..receipt.acknowledgement
            },
            events: receipt.events,
            preferences_changed: done.preferences_changed,
            timing: ApplicationTransactionTiming {
                total: started.elapsed(),
                ..Default::default()
            },
        })))
    }

    fn apply_extension_decision_inner<I, O>(
        &self,
        package: Option<ExtensionLease>,
        reaction: Option<ExtensionObservationCause>,
        operation: Option<(Arc<ExtensionOperationGuard>, EncodeReply<O>)>,
        command: ExtensionDecisionCommand,
        observe: impl Fn(&Engine<T>, NodeId) -> Result<(Option<QualifiedId>, I), String> + Send + 'static,
        propose: impl FnOnce(&Engine<T>, NodeId, &O) -> Result<Vec<ExtensionParameterWrite>, String> + Send + 'static,
    ) -> Result<CommandCompletion<O>, ApplicationError>
    where
        I: Clone + PartialEq + Serialize + Send + 'static,
        O: DeserializeOwned + Send + 'static,
    {
        let request_id = WireCounter::new(self.inner.next_extension_command.fetch_add(1, Ordering::Relaxed));
        if command.label.trim().is_empty() || command.label.len() > 128 {
            return Err(command_error(
                request_id,
                DiagnosticCode::InvalidPayload,
                "invalid command label",
            ));
        }
        let key = command.key.clone();
        let target_uuid = command.target;
        let cancellation = command.cancellation.clone();
        let admission_reaction = reaction.clone();
        let admission_guard = operation.as_ref().map(|(guard, _)| guard.clone());
        let admission_package = package.clone();
        let control = self.inner.control.handle();
        let (ticket, observe) = control
            .call(move |state| {
                check_admission(state, request_id, &cancellation)?;
                if let Some(guard) = admission_guard {
                    guard
                        .check(state)
                        .map_err(|(code, message)| command_error(request_id, code, message))?;
                }
                let engine = &state.engine;
                let target = engine.node_attachment(target_uuid).ok_or_else(|| {
                    command_error(request_id, DiagnosticCode::StaleTarget, "command target is absent")
                })?;
                let node = target.node;
                check_target(engine, node, request_id)?;
                let registry = engine.extension_registry.clone().ok_or_else(|| {
                    command_error(
                        request_id,
                        DiagnosticCode::Unavailable,
                        "extension registry is unavailable",
                    )
                })?;
                let causal_branch = admission_reaction
                    .as_ref()
                    .map(|cause| cause.admit_reaction(state, &key, target_uuid))
                    .transpose()?;
                let (requested, input) = observe(engine, node)
                    .map_err(|message| command_error(request_id, DiagnosticCode::Rejected, message))?;
                let choice = select_command::<I, O>(&registry, &key, requested.as_ref(), admission_package.as_ref())
                    .map_err(|error| annotate(request_id, error))?;
                let modifiers = command_modifiers(engine, &registry, &key, target_uuid, admission_package.is_some())
                    .map_err(|error| annotate(request_id, error))?;
                Ok::<_, ApplicationError>((
                    CommandTicket {
                        registry,
                        target,
                        project_generation: state.project_generation(),
                        document_revision: engine.current_history_state_id(),
                        graph_version: engine.catalog_graph_version(),
                        choice,
                        modifiers,
                        input,
                        causal_branch,
                    },
                    observe,
                ))
            })?
            .output?;

        if command.cancellation.is_cancelled() {
            return Err(command_error(
                request_id,
                DiagnosticCode::Cancelled,
                "command was cancelled",
            ));
        }
        let decision = match &package {
            Some(owner) => ticket.registry.invoke_package_command::<I, O>(
                &command.key,
                owner,
                ticket.choice.clone(),
                &ticket.input,
                operation.as_ref().and_then(|(guard, _)| guard.guest_deadline()),
            ),
            None => ticket.registry.invoke_resolved::<I, O>(
                &command.key,
                ticket.choice.clone(),
                ticket.input.clone(),
                &ticket.modifiers,
            ),
        };
        let decision = match decision {
            Err(error) if crate::extensions::is_guest_fault(&error) => {
                return Err(annotate(request_id, error));
            }
            other => other,
        };
        let read_model = self.inner.read_model.clone();
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        control
            .call(move |state| {
                check_admission(state, request_id, &command.cancellation)?;
                let project_generation = state.project_generation();
                let before = state.engine.ui_event_log().last().map(|event| event.time);
                let result = (|| {
                    state
                        .engine
                        .settle_edit_notifications(16)
                        .map_err(|error| command_error(request_id, DiagnosticCode::Rejected, error.to_string()))?;
                    let reaction_targets = reaction
                        .as_ref()
                        .map(|cause| cause.reaction_targets(state, &command.key, command.target))
                        .transpose()?;
                    if let Some((guard, _)) = &operation {
                        guard
                            .check(state)
                            .map_err(|(code, message)| command_error(request_id, code, message))?;
                    }
                    let engine = &mut state.engine;
                    if project_generation != ticket.project_generation {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::StaleProject,
                            "project changed",
                        ));
                    }
                    if !engine
                        .extension_registry
                        .as_ref()
                        .is_some_and(|registry| Arc::ptr_eq(registry, &ticket.registry))
                    {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::StaleGeneration,
                            "extension registry changed",
                        ));
                    }
                    if engine.node_attachment(command.target) != Some(ticket.target) {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::StaleTarget,
                            "command target changed",
                        ));
                    }
                    let node = ticket.target.node;
                    check_target(engine, node, request_id)?;
                    let modifiers = command_modifiers(
                        engine,
                        &ticket.registry,
                        &command.key,
                        command.target,
                        package.is_some(),
                    )
                    .map_err(|error| annotate(request_id, error))?;
                    if modifiers != ticket.modifiers {
                        return Err(annotate(request_id, modifier_selection_changed(&command.key)));
                    }
                    if engine.current_history_state_id() != ticket.document_revision
                        || engine.catalog_graph_version() != ticket.graph_version
                    {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::RevisionConflict,
                            "project changed during the decision",
                        ));
                    }
                    let (requested, input) = observe(engine, node)
                        .map_err(|message| command_error(request_id, DiagnosticCode::Rejected, message))?;
                    if requested != ticket.choice.requested || input != ticket.input {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::RevisionConflict,
                            "decision inputs changed",
                        ));
                    }
                    let decision = decision.map_err(|error| annotate(request_id, error))?;
                    let live_route =
                        select_command::<I, O>(&ticket.registry, &command.key, requested.as_ref(), package.as_ref())
                            .map_err(|error| annotate(request_id, error))?;
                    if live_route != ticket.choice {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::StaleGeneration,
                            "decision route changed",
                        ));
                    }
                    let reply = operation
                        .as_ref()
                        .map(|(guard, encode)| {
                            let value = encode(&decision).map_err(|error| error.to_string())?;
                            guard.admit_reply(value)
                        })
                        .transpose()
                        .map_err(|error| command_error(request_id, DiagnosticCode::InvalidPayload, error))?;
                    let writes = propose(engine, node, &decision.output)
                        .map_err(|message| command_error(request_id, DiagnosticCode::Rejected, message))?;
                    if writes.len() > MAX_COMMAND_WRITES {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::InvalidPayload,
                            "command exceeded the parameter write limit",
                        ));
                    }
                    if reaction_targets
                        .as_ref()
                        .is_some_and(|targets| writes.iter().any(|write| !targets.contains(&write.target)))
                    {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::PermissionDenied,
                            "reaction write exceeds the field grant",
                        ));
                    }
                    if command.cancellation.is_cancelled() {
                        return Err(command_error(
                            request_id,
                            DiagnosticCode::Cancelled,
                            "command was cancelled",
                        ));
                    }
                    if let Some((guard, _)) = &operation {
                        guard
                            .check_guest_before_commit()
                            .map_err(|(code, message)| command_error(request_id, code, message))?;
                    }
                    apply_writes(engine, node, &command.label, writes, ticket.causal_branch)
                        .map_err(|error| command_error(request_id, DiagnosticCode::Rejected, error.to_string()))?;
                    Ok((decision, reply))
                })();
                let engine = &mut state.engine;
                let acknowledgement = applied_ack_since(engine, before);
                let capture = read_model
                    .collect_event_batch(engine, before)
                    .isolate_parameter_changes();
                let preferences_changed = operation.is_some()
                    && event_batch_changes_preferences(capture.batch(), &preferences_subtree_node_ids(engine));
                let events = publish_event_capture(&project_document, &read_model, &publication_hook, engine, capture);
                result.map(|(decision, reply)| CommandCompletion {
                    receipt: ExtensionDecisionReceipt {
                        request_id,
                        decision,
                        project_generation,
                        acknowledgement,
                        events,
                    },
                    preferences_changed,
                    operation_reply: reply,
                })
            })?
            .output
    }
}

fn select_command<I: 'static, O: 'static>(
    registry: &RegistrySnapshot,
    key: &ContractKey,
    requested: Option<&QualifiedId>,
    package: Option<&ExtensionLease>,
) -> crate::extensions::ContractResult<DecisionChoice> {
    match package {
        Some(owner) => registry.select_package_command(key, owner),
        None => registry.select_decision::<I, O>(key, ChoiceRequest::Selected(requested)),
    }
}

fn command_modifiers<T: ProjectLifecycle>(
    engine: &Engine<T>,
    registry: &RegistrySnapshot,
    key: &ContractKey,
    target: NodeUuid,
    package_command: bool,
) -> crate::extensions::ContractResult<DecisionModifiers> {
    if package_command {
        return Ok(DecisionModifiers::default());
    }
    registry.modifiers_for(key, Some(target), &modifier_selections(engine)?)
}

fn check_admission<T: ProjectLifecycle>(
    state: &ProductionState<T>,
    request_id: WireCounter,
    cancellation: &ExtensionCommandCancellation,
) -> Result<(), ApplicationError> {
    if cancellation.is_cancelled() {
        return Err(command_error(
            request_id,
            DiagnosticCode::Cancelled,
            "command was cancelled",
        ));
    }
    if let Some(reason) = state.project_pause_error() {
        return Err(command_error(request_id, DiagnosticCode::Unavailable, reason));
    }
    if state.engine.has_active_edit_session() {
        return Err(command_error(
            request_id,
            DiagnosticCode::Busy,
            "an edit session is active",
        ));
    }
    Ok(())
}

fn check_target<T: ProjectLifecycle>(
    engine: &Engine<T>,
    target: NodeId,
    request_id: WireCounter,
) -> Result<(), ApplicationError> {
    if !engine.is_descendant_of(target, engine.root) || !engine.is_effectively_enabled(target) {
        return Err(command_error(
            request_id,
            DiagnosticCode::StaleTarget,
            "command target is not active",
        ));
    }
    if engine.authored_extension_type(target).is_some() {
        engine
            .authored_extension_lease(target)
            .map_err(|error| annotate(request_id, error))?;
    }
    Ok(())
}

fn apply_writes<T: ProjectLifecycle>(
    engine: &mut Engine<T>,
    target: NodeId,
    label: &str,
    writes: Vec<ExtensionParameterWrite>,
    causal_branch: Option<CausalBranch>,
) -> Result<(), EngineEditError> {
    if writes.is_empty() {
        return Ok(());
    }
    let apply = |engine: &mut Engine<T>| write_extension_parameters(engine, target, writes);
    let changes = engine.apply_implicit_ui_edit_session(label, "__extension-command", None, |engine| {
        if let Some(branch) = causal_branch {
            engine
                .stage_causal_changes(branch, |engine| {
                    apply(engine)?;
                    engine.settle_edit_notifications(16)
                })
                .map(Some)
        } else {
            apply(engine).map(|()| None)
        }
    })?;
    if let Some(changes) = changes {
        engine.publish_causal_changes(changes);
    }
    Ok(())
}

pub(super) fn write_extension_parameters<T: ProjectLifecycle>(
    engine: &mut Engine<T>,
    target: NodeId,
    writes: Vec<ExtensionParameterWrite>,
) -> Result<(), EngineEditError> {
    let reject = |node, message| EngineEditError::NodeMutationRejected {
        edit_index: 0,
        operation: "ApplyExtensionDecision",
        node,
        node_type: "application".into(),
        message,
    };
    let mut changed = false;
    for write in writes {
        let node = engine
            .node_id_by_uuid(write.target)
            .filter(|node| engine.is_descendant_of(*node, target) && engine.is_effectively_enabled(*node))
            .ok_or_else(|| reject(target, "command write target is outside the active subtree".into()))?;
        let current = engine
            .nodes
            .get(node)
            .and_then(Node::engine_param_snapshot)
            .ok_or_else(|| reject(node, "command write target must be a parameter".into()))?;
        if current.read_only {
            return Err(reject(node, "parameter is read-only".into()));
        }
        let normalized = current
            .constraints
            .normalize_ref(&write.value)
            .map_err(|message| reject(node, message))?;
        if normalized.as_ref() != &write.value
            || engine.prepare_set_param_value(0, node, write.value.clone())? != write.value
        {
            return Err(reject(node, "command proposal requires normalization".into()));
        }
        let unchanged = current.value == write.value;
        let intent = UiEditIntent::SetParam {
            node,
            value: write.value,
            behaviour: ParameterEventBehaviour::Append,
        };
        T::validate_ui_intent(engine, &intent).map_err(|message| reject(node, message))?;
        if !unchanged {
            let acknowledgement = engine.apply_ui_intent_from_client(intent, None);
            if !acknowledgement.success {
                return Err(reject(
                    node,
                    acknowledgement
                        .error_message
                        .unwrap_or_else(|| "parameter edit rejected".into()),
                ));
            }
            changed = true;
        }
    }
    if changed {
        T::settle_pending_operations(engine).map_err(|message| reject(target, message))?;
    }
    Ok(())
}

fn command_error(request_id: WireCounter, code: DiagnosticCode, message: impl Into<String>) -> ApplicationError {
    annotate(
        request_id,
        Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message)),
    )
}

fn annotate(request_id: WireCounter, mut diagnostic: Box<Diagnostic>) -> ApplicationError {
    diagnostic.request_id = Some(request_id);
    ApplicationError::Extension(diagnostic)
}
