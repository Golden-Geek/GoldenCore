use std::{
    mem::size_of,
    sync::{Arc, atomic::Ordering},
};

use super::{
    ApplicationError, Engine, ExtensionCommandCancellation, ExtensionParameterWrite, ProductionRuntime,
    ProductionState, ProjectGeneration, ProjectLifecycle, UiAck, UiClientLease, UiEditIntent, UiEventBatch,
    applied_ack_since, apply_ui_intent_to_engine,
    extension_commands::write_extension_parameters,
    extension_observation::{ProjectScopeBinding, ScopeUse, bind_scope, check_binding, scope_fields},
    extension_viewport_gesture::ViewportGestureBinding,
    publish_event_capture,
};
use crate::engine::EngineEditError;
use crate::extensions::{Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, LocalId};
use crate::node::{DeclId, Node, NodeUuid};
use crate::parameter::ParamValue;

const MAX_UPDATE_FIELDS: usize = 64;
const MAX_UPDATE_BYTES: usize = 256 * 1024;

/// One host-admitted edit session, bound to the exact panel and extension attachment.
pub struct ExtensionGesture {
    owner: Arc<ExtensionGestureOwner>,
    panel: UiClientLease,
}

impl Drop for ExtensionGesture {
    fn drop(&mut self) {
        self.owner.cancel.cancel();
    }
}

/// Acknowledgement and the observation delta from the gesture's actor turn.
pub struct ExtensionGestureReceipt {
    /// Project lifetime in which the operation took effect.
    pub project_generation: ProjectGeneration,
    /// Authoritative history and event bounds.
    pub acknowledgement: UiAck,
    /// Events published after this operation committed.
    pub events: UiEventBatch,
}

pub(crate) struct ExtensionGestureOwner {
    pub(super) scope: ProjectScopeBinding,
    cancel: ExtensionCommandCancellation,
    pub(crate) viewport: Option<ViewportGestureBinding>,
}

impl ExtensionGestureOwner {
    pub(crate) fn is_live<T: Node>(&self, engine: &Engine<T>, generation: ProjectGeneration) -> bool {
        !self.cancel.is_cancelled()
            && self.scope.is_live(engine, generation)
            && self.viewport.as_ref().is_none_or(|binding| binding.is_live(engine))
    }
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Opens one ordinary Golden edit session for a user gesture dispatched by the native panel host.
    /// The panel connection, extension lease, target and direct fields must all be live.
    pub fn begin_extension_gesture(
        &self,
        owner: &ExtensionLease,
        panel: &UiClientLease,
        scope: LocalId,
        target: NodeUuid,
        fields: Vec<DeclId>,
        label: String,
    ) -> Result<(ExtensionGesture, ExtensionGestureReceipt), ApplicationError> {
        if label.trim().is_empty() || label.len() > 128 {
            return Err(reject(DiagnosticCode::InvalidPayload, "invalid gesture label"));
        }
        let fields = scope_fields(fields)?;
        let owner = owner.clone();
        let panel = panel.clone();
        let id = self.inner.next_extension_command.fetch_add(1, Ordering::Relaxed);
        self.gesture_turn(move |state| {
            let binding = bind_scope(state, owner, scope, target, fields, ScopeUse::Gesture)?;
            let gesture_owner =
                begin_bound_gesture(state, &panel, binding, format!("__extension-gesture-{id}"), label, None)?;
            Ok(ExtensionGesture {
                owner: gesture_owner,
                panel,
            })
        })
    }

    /// Applies an atomic update within the admitted edit session. One failed update leaves its
    /// previously accepted prefix available for the gesture's single undo step.
    pub fn update_extension_gesture(
        &self,
        gesture: &ExtensionGesture,
        writes: Vec<ExtensionParameterWrite>,
    ) -> Result<ExtensionGestureReceipt, ApplicationError> {
        if writes.len() > MAX_UPDATE_FIELDS {
            return Err(reject(
                DiagnosticCode::InvalidPayload,
                "gesture update exceeds its bounds",
            ));
        }
        let inline = size_of::<ExtensionParameterWrite>();
        let allocation = writes.capacity().saturating_mul(inline);
        let bytes = writes.iter().fold(allocation, |total, write| {
            total.saturating_add(write.value.retained_bytes().saturating_sub(size_of::<ParamValue>()))
        });
        if bytes > MAX_UPDATE_BYTES {
            return Err(reject(
                DiagnosticCode::InvalidPayload,
                "gesture update exceeds its byte limit",
            ));
        }
        let owner = gesture.owner.clone();
        let panel = gesture.panel.clone();
        let host_permit = self
            .inner
            .extension_manager
            .reserve_request(bytes)
            .map_err(ApplicationError::Extension)?;
        let package_permit = owner.scope.reserve_request(bytes)?;
        let (_, receipt) = self.gesture_turn(move |state| {
            let _permits = (host_permit, package_permit);
            require_owned_session(state, &panel, &owner)?;
            check_binding(state, &owner.scope, ScopeUse::Gesture)?;
            apply_bound_gesture_writes(state, &owner, writes)?;
            state.request_schedule_compilation("ui.schedule");
            Ok(())
        })?;
        Ok(receipt)
    }

    /// Finalizes the accepted prefix of this exact gesture. A stale end cannot close its successor.
    pub fn end_extension_gesture(
        &self,
        gesture: &ExtensionGesture,
    ) -> Result<ExtensionGestureReceipt, ApplicationError> {
        let owner = gesture.owner.clone();
        let panel = gesture.panel.clone();
        let (_, receipt) = self.gesture_turn(move |state| {
            require_owned_session(state, &panel, &owner)?;
            state.finish_extension_ui_session();
            Ok(())
        })?;
        Ok(receipt)
    }

    fn gesture_turn<R: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut ProductionState<T>) -> Result<R, ApplicationError> + Send + 'static,
    ) -> Result<(R, ExtensionGestureReceipt), ApplicationError> {
        let document = self.inner.project_document.clone();
        let read_model = self.inner.read_model.clone();
        let hook = self.inner.read_model_publication_hook.clone();
        self.call_state(move |state| {
            let before = state.engine.ui_event_log().last().map(|event| event.time);
            let result = operation(state);
            let project_generation = state.project_generation();
            let acknowledgement = applied_ack_since(&state.engine, before);
            let capture = read_model.collect_event_batch(&mut state.engine, before);
            let events = publish_event_capture(&document, &read_model, &hook, &mut state.engine, capture);
            result.map(|value| {
                (
                    value,
                    ExtensionGestureReceipt {
                        project_generation,
                        acknowledgement,
                        events,
                    },
                )
            })
        })?
    }
}

pub(super) fn begin_bound_gesture<T: ProjectLifecycle>(
    state: &mut ProductionState<T>,
    panel: &UiClientLease,
    scope: ProjectScopeBinding,
    client_edit_id: String,
    label: String,
    viewport: Option<ViewportGestureBinding>,
) -> Result<Arc<ExtensionGestureOwner>, ApplicationError> {
    if panel.is_closed() {
        return Err(reject(DiagnosticCode::Cancelled, "gesture panel is closed"));
    }
    if state.engine.has_active_edit_session() {
        return Err(reject(DiagnosticCode::Busy, "an edit session is already active"));
    }
    let acknowledgement = apply_ui_intent_to_engine(
        &mut state.engine,
        UiEditIntent::BeginEdit {
            client_edit_id,
            label: Some(label),
        },
        panel.client_instance_id(),
    );
    if !acknowledgement.success {
        return Err(reject(
            DiagnosticCode::Rejected,
            acknowledgement
                .error_message
                .unwrap_or_else(|| "gesture begin was rejected".into()),
        ));
    }
    let owner = Arc::new(ExtensionGestureOwner {
        scope,
        cancel: ExtensionCommandCancellation::default(),
        viewport,
    });
    state.track_extension_ui_session(panel, owner.clone());
    Ok(owner)
}

pub(super) fn apply_bound_gesture_writes<T: ProjectLifecycle>(
    state: &mut ProductionState<T>,
    owner: &ExtensionGestureOwner,
    writes: Vec<ExtensionParameterWrite>,
) -> Result<(), ApplicationError> {
    if writes.iter().any(|write| !owner.scope.permits_field(write.target)) {
        return Err(reject(
            DiagnosticCode::PermissionDenied,
            "gesture write exceeds its field grant",
        ));
    }
    let target = owner.scope.target.node;
    state
        .engine
        .with_atomic_ui_operation(|engine| {
            if !owner.scope.is_attached(engine) {
                return Err(detached(target));
            }
            write_extension_parameters(engine, target, writes)?;
            engine.settle_edit_notifications(16)?;
            if !owner.scope.is_attached(engine) {
                return Err(detached(target));
            }
            Ok(())
        })
        .map_err(|error| reject(DiagnosticCode::Rejected, error.to_string()))
}

fn require_owned_session<T: Node>(
    state: &ProductionState<T>,
    panel: &UiClientLease,
    owner: &Arc<ExtensionGestureOwner>,
) -> Result<(), ApplicationError> {
    if panel.is_closed() || owner.cancel.is_cancelled() {
        return Err(reject(DiagnosticCode::Cancelled, "gesture panel or handle is closed"));
    }
    if !state.owns_extension_ui_session(owner) {
        return Err(reject(
            DiagnosticCode::StaleTarget,
            "gesture no longer owns the edit session",
        ));
    }
    Ok(())
}

fn detached(node: crate::node::NodeId) -> EngineEditError {
    EngineEditError::NodeMutationRejected {
        edit_index: 0,
        operation: "UpdateExtensionGesture",
        node,
        node_type: "application".into(),
        message: "gesture target or fields were detached or moved".into(),
    }
}

fn reject(code: DiagnosticCode, message: impl Into<String>) -> ApplicationError {
    ApplicationError::Extension(Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message)))
}
