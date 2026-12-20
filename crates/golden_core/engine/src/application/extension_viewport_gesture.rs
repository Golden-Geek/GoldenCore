use uuid::Uuid;

use super::{
    ApplicationError, Engine, ExtensionParameterWrite, ProductionState, ProjectLifecycle, UiAck, UiClientLease,
    UiEditIntent, applied_ack_since,
    extension_gestures::{apply_bound_gesture_writes, begin_bound_gesture},
    extension_observation::bind_authorized_scope,
    extension_view::authorize_view,
    rejected_ack,
};
use crate::{
    extensions::{
        AuthoredFieldValue, AuthoredRowValues, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionViewRequest,
        ExtensionViewportAction, ExtensionViewportActionInput, ExtensionViewportAppend, ExtensionViewportAxis,
        ExtensionViewportEdit, ExtensionViewportGestureRequest, ExtensionViewportPointer, ExtensionViewportSample,
        LocalId, PermissionKind, QualifiedId,
    },
    node::{DeclId, Node, NodeId, NodeUuid},
    parameter::{ParamValue, ParameterControlMode, ParameterSnapshot},
};

pub(super) const NAMESPACE: &str = "golden.extension-viewport";

pub(crate) struct ViewportGestureBinding {
    pub(crate) gesture: Uuid,
    view: QualifiedId,
    edit: ExtensionViewportEdit,
}

impl ViewportGestureBinding {
    pub(super) fn is_live<T: Node>(&self, engine: &Engine<T>) -> bool {
        engine
            .extension_registry()
            .and_then(|registry| registry.viewport_edit(&self.view, &self.edit.tool))
            == Some(&self.edit)
    }
}

pub(super) fn is_viewport_gesture(intent: &UiEditIntent) -> bool {
    matches!(intent, UiEditIntent::InvokeAppOperation { namespace, .. } if namespace == NAMESPACE)
}

pub(super) fn apply<T: ProjectLifecycle>(
    state: &mut ProductionState<T>,
    client: Option<&UiClientLease>,
    intent: UiEditIntent,
) -> UiAck {
    let UiEditIntent::InvokeAppOperation { operation, payload, .. } = intent else {
        unreachable!("viewport gesture operation")
    };
    let before = state.engine.ui_event_log().last().map(|event| event.time);
    match apply_gesture(state, client, &operation, payload) {
        Ok(()) => applied_ack_since(&state.engine, before),
        Err(diagnostic) => {
            let code = serde_json::to_value(diagnostic.code).expect("serializable diagnostic code");
            rejected_ack(
                &state.engine,
                code.as_str().expect("string diagnostic code"),
                diagnostic.message,
            )
        }
    }
}

fn apply_gesture<T: ProjectLifecycle>(
    state: &mut ProductionState<T>,
    client: Option<&UiClientLease>,
    operation: &str,
    payload: serde_json::Value,
) -> Result<(), Diagnostic> {
    let client = client
        .filter(|client| client.client_instance_id().is_some() && !client.is_closed())
        .ok_or_else(|| {
            reject(
                DiagnosticCode::PermissionDenied,
                "viewport edits require a live workbench connection",
            )
        })?;
    if operation != "gesture" {
        return Err(reject(DiagnosticCode::InvalidPayload, "unknown viewport operation"));
    }
    let request = serde_json::from_value(payload)
        .map_err(|_| reject(DiagnosticCode::InvalidPayload, "invalid viewport gesture"))?;
    match request {
        ExtensionViewportGestureRequest::Begin { gesture, view, tool } => {
            if view.include_source || view.attachment.is_none() {
                return Err(reject(
                    DiagnosticCode::InvalidPayload,
                    "viewport gesture requires an attached view",
                ));
            }
            let (declaration, owner, _) = authorize_view(state, &view).map_err(gesture_error)?;
            let edit = state
                .engine
                .extension_registry()
                .and_then(|registry| registry.viewport_edit(&view.id, &tool))
                .cloned()
                .ok_or_else(|| {
                    reject(
                        DiagnosticCode::PermissionDenied,
                        "the tool has no approved project edit",
                    )
                })?;
            let field = DeclId(edit.field.as_str().to_owned());
            let scope = bind_authorized_scope(
                state,
                owner.clone(),
                declaration.declaration.id.clone(),
                NodeUuid(view.target),
                [field.clone()].into(),
            )
            .map_err(gesture_error)?;
            let (node, _) = scope.field(&field).expect("bound viewport field");
            editable_snapshot(&state.engine, node)?;
            let binding = ViewportGestureBinding {
                gesture,
                view: view.id,
                edit,
            };
            begin_bound_gesture(
                state,
                client,
                scope,
                format!("__extension-viewport-{gesture}"),
                format!("Edit {}", declaration.declaration.label),
                Some(binding),
            )
            .map_err(gesture_error)?;
        }
        ExtensionViewportGestureRequest::Update { gesture, x, y } => {
            if ![x, y].into_iter().all(|coordinate| (0.0..=1.0).contains(&coordinate)) {
                return Err(reject(
                    DiagnosticCode::InvalidPayload,
                    "invalid normalized viewport coordinates",
                ));
            }
            let owner = state.viewport_gesture(client, gesture).ok_or_else(stale_gesture)?;
            let edit = &owner.viewport.as_ref().expect("viewport gesture").edit;
            let field = DeclId(edit.field.as_str().to_owned());
            let (node, target) = owner.scope.field(&field).expect("bound viewport field");
            let fraction = match edit.axis {
                ExtensionViewportAxis::X => x,
                ExtensionViewportAxis::Y => y,
            };
            let position = (edit.min * (1.0 - fraction) + edit.max * fraction).clamp(edit.min, edit.max);
            let snapshot = editable_snapshot(&state.engine, node)?;
            let value = match snapshot.value {
                ParamValue::Float(_) => ParamValue::Float(position),
                ParamValue::Int(_) => ParamValue::Int(position.round() as i32),
                _ => unreachable!("checked viewport parameter type"),
            };
            let value = snapshot
                .constraints
                .normalize_ref(&value)
                .map_err(|message| reject(DiagnosticCode::Rejected, message))?
                .into_owned();
            apply_bound_gesture_writes(state, &owner, vec![ExtensionParameterWrite { target, value }])
                .map_err(gesture_error)?;
        }
        ExtensionViewportGestureRequest::End { gesture } => {
            state.viewport_gesture(client, gesture).ok_or_else(stale_gesture)?;
            state.finish_extension_ui_session();
        }
        ExtensionViewportGestureRequest::Action { view, action, input } => {
            apply_action(state, client, &view, &action, input)?;
        }
        ExtensionViewportGestureRequest::Pointer {
            view,
            tool,
            gesture,
            input,
        } => {
            if view.include_source || view.attachment.is_none() {
                return Err(reject(
                    DiagnosticCode::InvalidPayload,
                    "pointer input requires an attached view",
                ));
            }
            if let ExtensionViewportPointer::Begin { sample } | ExtensionViewportPointer::Move { sample } = &input
                && !sample.is_normalized()
            {
                return Err(reject(
                    DiagnosticCode::InvalidPayload,
                    "invalid normalized viewport sample",
                ));
            }
            let (prepared, _, attachment) = authorize_view(state, &view).map_err(gesture_error)?;
            let approved = state.engine.extension_registry().is_some_and(|registry| {
                registry.viewport_permission(prepared, PermissionKind::Command)
                    && prepared
                        .declaration
                        .actions
                        .iter()
                        .any(|action| matches!(action, ExtensionViewportAction::Pointer { id } if id == &tool))
            });
            if !approved {
                return Err(reject(
                    DiagnosticCode::PermissionDenied,
                    "the viewport pointer tool is not approved",
                ));
            }
            T::apply_extension_viewport_pointer(
                &state.engine,
                &view.id,
                attachment.node,
                &tool,
                client,
                gesture,
                input,
            )
            .map_err(|error| reject(DiagnosticCode::Rejected, error))?;
        }
    }
    Ok(())
}

fn apply_action<T: ProjectLifecycle>(
    state: &mut ProductionState<T>,
    client: &UiClientLease,
    view: &ExtensionViewRequest,
    id: &LocalId,
    input: ExtensionViewportActionInput,
) -> Result<(), Diagnostic> {
    if view.include_source || view.attachment.is_none() {
        return Err(reject(
            DiagnosticCode::InvalidPayload,
            "viewport action requires an attached view",
        ));
    }
    let (attachment, action, label) = {
        let (prepared, _, attachment) = authorize_view(state, view).map_err(gesture_error)?;
        let action = state
            .engine
            .extension_registry()
            .filter(|registry| registry.viewport_write_granted(prepared))
            .and_then(|_| prepared.declaration.actions.iter().find(|action| action.id() == id))
            .ok_or_else(|| reject(DiagnosticCode::PermissionDenied, "the viewport action is not approved"))?;
        let label = match (action, &input) {
            (ExtensionViewportAction::Command { label, .. }, ExtensionViewportActionInput::Command) => label.clone(),
            (ExtensionViewportAction::Stroke { max_samples, .. }, ExtensionViewportActionInput::Stroke { samples })
                if (1..=*max_samples as usize).contains(&samples.len())
                    && samples.iter().all(ExtensionViewportSample::is_normalized) =>
            {
                format!("Stroke in {}", prepared.declaration.label)
            }
            _ => return Err(reject(DiagnosticCode::InvalidPayload, "invalid viewport action input")),
        };
        (attachment, action.clone(), label)
    };
    if state.engine.has_active_edit_session() {
        return Err(reject(
            DiagnosticCode::Deferred,
            "finish the active edit before committing a viewport action",
        ));
    }
    let node = attachment.node;
    let error = |message| crate::engine::EngineEditError::NodeMutationRejected {
        edit_index: 0,
        operation: "ExtensionViewportAction",
        node,
        node_type: "extension viewport".into(),
        message,
    };
    state
        .engine
        .apply_implicit_ui_edit_session(
            &label,
            "__extension-viewport-action",
            client.client_instance_id(),
            |engine| {
                match (&action, input) {
                    (
                        ExtensionViewportAction::Stroke {
                            append: Some(binding), ..
                        },
                        ExtensionViewportActionInput::Stroke { samples },
                    ) => {
                        append_stroke(engine, node, binding, &samples).map_err(error)?;
                    }
                    (
                        ExtensionViewportAction::Command { clear: Some(path), .. },
                        ExtensionViewportActionInput::Command,
                    ) => {
                        let collection = authored_node(engine, node, path).map_err(error)?;
                        for edit in engine.prepare_authored_collection_clear(collection)? {
                            engine.edits.push(edit);
                        }
                    }
                    (_, input) => {
                        T::apply_extension_viewport_action(engine, &view.id, node, &action, input).map_err(error)?
                    }
                }
                engine.settle_edit_notifications(16)?;
                T::settle_pending_operations(engine).map_err(error)
            },
        )
        .map_err(|error| reject(DiagnosticCode::Rejected, error.to_string()))
}

fn append_stroke<T: Node>(
    engine: &mut Engine<T>,
    target: NodeId,
    binding: &ExtensionViewportAppend,
    samples: &[ExtensionViewportSample],
) -> Result<(), String> {
    let collection = authored_node(engine, target, &binding.collection)?;
    let mut row = AuthoredRowValues::new();
    for (field, path) in &binding.copy {
        let source = authored_node(engine, target, path)?;
        let value = engine
            .nodes
            .get(source)
            .and_then(Node::engine_param_snapshot)
            .ok_or("the viewport source parameter is unavailable")?
            .value;
        row.insert(field.clone(), AuthoredFieldValue::Parameter(value));
    }
    let sample_rows = samples
        .iter()
        .map(|sample| {
            binding
                .samples
                .fields
                .iter()
                .map(|(field, lane)| (field.clone(), AuthoredFieldValue::Parameter(lane.parameter(sample))))
                .collect()
        })
        .collect();
    row.insert(
        binding.samples.collection.clone(),
        AuthoredFieldValue::Collection(sample_rows),
    );
    let (_, edit) = engine
        .prepare_authored_collection_append(collection, &binding.label, row)
        .map_err(|error| error.to_string())?;
    engine.edits.push(edit);
    Ok(())
}

fn authored_node<T: Node>(engine: &Engine<T>, target: NodeId, path: &[LocalId]) -> Result<NodeId, String> {
    let node = path.iter().try_fold(target, |parent, id| {
        crate::app::live_child_by_decl(engine, parent, id.as_str())
    });
    node.filter(|node| engine.is_effectively_enabled(*node))
        .ok_or_else(|| "the viewport field is missing or disabled".into())
}

fn editable_snapshot<T: Node>(engine: &Engine<T>, node: NodeId) -> Result<ParameterSnapshot, Diagnostic> {
    engine
        .nodes
        .get(node)
        .and_then(Node::engine_param_snapshot)
        .filter(|snapshot| {
            !snapshot.read_only
                && snapshot.control.mode == ParameterControlMode::Manual
                && matches!(snapshot.value, ParamValue::Float(_) | ParamValue::Int(_))
                && engine.is_effectively_enabled(node)
        })
        .ok_or_else(|| {
            reject(
                DiagnosticCode::PermissionDenied,
                "the viewport parameter is unavailable for editing",
            )
        })
}

fn stale_gesture() -> Diagnostic {
    reject(
        DiagnosticCode::StaleTarget,
        "the viewport gesture no longer owns the edit session",
    )
}

fn gesture_error(error: ApplicationError) -> Diagnostic {
    match error {
        ApplicationError::Extension(diagnostic) => *diagnostic,
        error => reject(DiagnosticCode::Rejected, error.to_string()),
    }
}

fn reject(code: DiagnosticCode, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(DiagnosticPhase::Invoke, code, message)
}
