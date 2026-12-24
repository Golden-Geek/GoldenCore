//! Production-backed implementation of the stable application facade contracts.
//!
//! This adapter deliberately keeps the current engine authoritative while preventing hosts and
//! transports from owning or locking it directly. It is the application seam through which
//! runtime planes can be selected independently.

mod error;
mod graph_editing;

pub use error::{ApplicationError, CommittedSave};
pub use golden_runtime::{ControlError, ControlErrorKind};
mod app_operations;
mod extension_app_operations;
pub(crate) use extension_app_operations::{GuestCommandRequest, ProjectCommandTurn};
mod extension_catalog;
mod extension_commands;
mod extension_gestures;
mod extension_manager;
#[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
pub use extension_manager::NativeD3d11Subscription;
pub use extension_manager::{NativeEventSubscription, NativeStreamSample, NativeStreamSubscription};
pub(crate) use extension_manager::{NativeWorker, PendingNativeCall, supports_native_helpers};
mod extension_observation;
pub(crate) use extension_observation::{GuestObservation, ProjectObservations, command_fields};
mod extension_view;
mod extension_viewport_gesture;
mod project_document;
mod project_persistence;
mod project_replacement;
mod script_operations;
mod transactions;

pub use app_operations::apply_project_intent;
pub use extension_app_operations::ExtensionAppOperation;
pub use extension_commands::{
    ExtensionCommandCancellation, ExtensionDecisionCommand, ExtensionDecisionReceipt, ExtensionParameterWrite,
};
pub(crate) use extension_gestures::ExtensionGestureOwner;
pub use extension_gestures::{ExtensionGesture, ExtensionGestureReceipt};
pub use extension_manager::{
    ExtensionCandidatePhase, ExtensionCandidateStatus, ExtensionChange, ExtensionDevelopmentCandidate,
    ExtensionDevelopmentSession, ExtensionManager, ExtensionStatus, PreparedExtensionChange,
};
pub use extension_observation::{
    ExtensionObservation, ExtensionObservationBatch, ExtensionObservationCause, ExtensionObservationScope,
    ExtensionObservationSnapshot, ExtensionObservationSource, ExtensionObservationTarget, ExtensionParameterChange,
    ExtensionProjectScope,
};
pub use script_operations::service_script_app_operations;

pub use crate::runtime_center::UiClientLease;
pub use transactions::PendingUiTransactionBatch;

#[cfg(test)]
mod tests;

pub use graph_editing::GraphEditError;
use graph_editing::{graph_revision_result, transaction_acknowledgement_result};
use project_document::ProjectDocumentReadModel;
use project_persistence::ProjectSaveFaultHook;
pub use project_persistence::{ProjectPersistenceStatus, ProjectSaveRequest, ProjectSaveResult};
#[cfg(test)]
pub(crate) use project_persistence::{ProjectSaveFaultCallback, ProjectSaveStage};
#[cfg(test)]
pub(crate) use project_replacement::ProjectReplacementFaultCallback;
use project_replacement::ProjectReplacementFaultHook;
pub use project_replacement::{
    ProjectReplacement, ProjectReplacementResult, ProjectReplacementStage, ProjectRuntimeStatus,
};

use std::collections::HashSet;
use std::convert::Infallible;
use std::num::NonZeroUsize;
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use golden_application::{GraphEditing, HostLifecycle, Observation, Persistence, ProjectTransactions, RuntimeValues};
use golden_io::RetirementPool;
use golden_persistence::PersistenceCoordinator;
use golden_runtime::{ControlActor, RuntimeMetrics, RuntimeMetricsSnapshot};

use crate::app::{
    ProjectGeneration, ProjectLifecycle, apply_preferences_runtime_limits, live_preferences_root,
    prepare_engine_for_runtime, prepare_engine_for_runtime_recovering, shutdown_engine_for_runtime,
    to_sparse_preferences_json_pretty,
};
use crate::contexts::UiUserContextCandidatesDto;
use crate::engine::{Engine, EngineRuntimeError, EngineTime, ProjectLoadRecoveryReport};
use crate::node::{Node, NodeId};
use crate::parameter::ParamValue;
pub use crate::runtime_center::ProductionInputPort;
use crate::runtime_center::ProductionState;
use crate::script::{ScriptUiConfig, ScriptUiState};
use crate::ui_read_model::{UiEventCapture, UiReadModel};
use crate::ui_sync::{
    UiAck, UiAckStatus, UiEditIntent, UiEventBatch, UiEventKind, UiGraphOp, UiHistoryState, UiParamControlInfoDto,
    UiProjectFileSpec, UiReferenceTargetsDto, UiSnapshot, UiSubscriptionScope,
};

/// Timing captured around one production-backed UI transaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApplicationTransactionTiming {
    /// Time spent waiting for the current control-plane adapter.
    pub lock_wait: Duration,
    /// Time spent applying the authoritative transaction.
    pub apply: Duration,
    /// Time spent collecting and publishing the immutable observation delta.
    pub event_collect: Duration,
    /// End-to-end time through capture, excluding caller serialization.
    pub total: Duration,
}

/// Result of one UI transaction applied through the production facade.
#[derive(Clone, Debug)]
pub struct AppliedUiTransaction {
    /// Project lifetime captured by the authoritative actor turn, independent of response timing.
    pub project_generation: ProjectGeneration,
    /// Authoritative transaction acknowledgement.
    pub acknowledgement: UiAck,
    /// Immutable observation delta published in the same ordered control-actor turn as the mutation.
    pub events: UiEventBatch,
    /// Whether the authoritative transaction changed the persisted Preferences subtree.
    pub preferences_changed: bool,
    /// Adapter timing for performance and parity evidence.
    pub timing: ApplicationTransactionTiming,
}

/// Result of an ordered transaction batch applied under one control-plane lock.
#[derive(Clone, Debug)]
pub struct AppliedUiTransactionBatch {
    /// Per-transaction results in request order.
    pub transactions: Vec<AppliedUiTransaction>,
    /// Whether any transaction in the batch changed the persisted Preferences subtree.
    pub preferences_changed: bool,
    /// Time spent waiting for the one batch lock acquisition.
    pub lock_wait: Duration,
}

fn preferences_subtree_node_ids<T: Node>(engine: &Engine<T>) -> HashSet<NodeId> {
    live_preferences_root(engine)
        .map(|root| engine.collect_subtree_node_ids(root).into_iter().collect())
        .unwrap_or_default()
}

fn graph_op_changes_preferences(op: &UiGraphOp, preferences: &HashSet<NodeId>) -> bool {
    match op {
        UiGraphOp::NodeCreated { snapshot, parent, .. } => {
            preferences.contains(&snapshot.node_id)
                || parent.as_ref().is_some_and(|parent| preferences.contains(parent))
        }
        UiGraphOp::SubtreeInserted {
            root, parent, nodes, ..
        } => {
            preferences.contains(root)
                || preferences.contains(parent)
                || nodes.iter().any(|node| preferences.contains(&node.node_id))
        }
        UiGraphOp::SubtreeRemoved {
            root,
            removed_ids,
            parent_after,
        } => {
            preferences.contains(root)
                || removed_ids.iter().any(|node| preferences.contains(node))
                || parent_after
                    .as_ref()
                    .is_some_and(|patch| preferences.contains(&patch.parent))
        }
        UiGraphOp::NodeMoved {
            node,
            old_parent,
            new_parent,
            old_parent_after,
            new_parent_after,
        } => {
            preferences.contains(node)
                || old_parent.as_ref().is_some_and(|parent| preferences.contains(parent))
                || new_parent.as_ref().is_some_and(|parent| preferences.contains(parent))
                || old_parent_after
                    .as_ref()
                    .is_some_and(|patch| preferences.contains(&patch.parent))
                || new_parent_after
                    .as_ref()
                    .is_some_and(|patch| preferences.contains(&patch.parent))
        }
        UiGraphOp::ChildrenReordered { parent, .. } => preferences.contains(parent),
        UiGraphOp::ChildrenInserted { parent, children, .. } => {
            preferences.contains(parent) || children.iter().any(|child| preferences.contains(child))
        }
        UiGraphOp::NodeMetaPatched { node, .. } => preferences.contains(node),
        UiGraphOp::ParamPatched { node, param, .. } => preferences.contains(node) || preferences.contains(param),
        UiGraphOp::HistoryPatched { .. } | UiGraphOp::LoggerPatched { .. } => false,
    }
}

fn event_batch_changes_preferences(batch: &UiEventBatch, preferences: &HashSet<NodeId>) -> bool {
    if preferences.is_empty() {
        return false;
    }

    batch.events.iter().any(|event| match &event.kind {
        UiEventKind::GraphTransaction { transaction } => transaction
            .ops
            .iter()
            .any(|op| graph_op_changes_preferences(op, preferences)),
        UiEventKind::ParamChanged { param, .. }
        | UiEventKind::ParamControlChanged { param, .. }
        | UiEventKind::ParamConstraintsChanged { param, .. } => preferences.contains(param),
        UiEventKind::ChildAdded { parent, child, .. } | UiEventKind::ChildRemoved { parent, child } => {
            preferences.contains(parent) || preferences.contains(child)
        }
        UiEventKind::ChildReplaced { parent, old, new, .. } => {
            preferences.contains(parent) || preferences.contains(old) || preferences.contains(new)
        }
        UiEventKind::ChildMoved {
            child,
            old_parent,
            new_parent,
            ..
        } => preferences.contains(child) || preferences.contains(old_parent) || preferences.contains(new_parent),
        UiEventKind::ChildReordered { parent, .. } => preferences.contains(parent),
        UiEventKind::NodeCreated { node, .. }
        | UiEventKind::NodeDeleted { node }
        | UiEventKind::MetaChanged { node, .. } => preferences.contains(node),
        UiEventKind::Custom { .. } => false,
    })
}

fn event_batch_has_structural_graph_changes(batch: &UiEventBatch) -> bool {
    batch.events.iter().any(|event| match &event.kind {
        UiEventKind::GraphTransaction { transaction } => transaction.ops.iter().any(|op| {
            matches!(
                op,
                UiGraphOp::NodeCreated { .. }
                    | UiGraphOp::SubtreeInserted { .. }
                    | UiGraphOp::SubtreeRemoved { .. }
                    | UiGraphOp::NodeMoved { .. }
            )
        }),
        UiEventKind::ChildAdded { .. }
        | UiEventKind::ChildRemoved { .. }
        | UiEventKind::ChildReplaced { .. }
        | UiEventKind::ChildMoved { .. }
        | UiEventKind::NodeCreated { .. }
        | UiEventKind::NodeDeleted { .. } => true,
        UiEventKind::ChildReordered { .. }
        | UiEventKind::MetaChanged { .. }
        | UiEventKind::ParamChanged { .. }
        | UiEventKind::ParamControlChanged { .. }
        | UiEventKind::ParamConstraintsChanged { .. }
        | UiEventKind::Custom { .. } => false,
    })
}

#[cfg(test)]
pub(crate) type ReadModelPublicationCallback = Arc<dyn Fn() + Send + Sync + 'static>;

#[derive(Clone, Default)]
struct ReadModelPublicationHook {
    #[cfg(test)]
    callback: Arc<Mutex<Option<ReadModelPublicationCallback>>>,
}

impl ReadModelPublicationHook {
    #[inline]
    fn invoke(&self) {
        #[cfg(test)]
        {
            let callback = self
                .callback
                .lock()
                .expect("read-model publication hook poisoned")
                .clone();
            if let Some(callback) = callback {
                callback();
            }
        }
    }

    #[cfg(test)]
    fn set(&self, callback: Option<ReadModelPublicationCallback>) {
        *self.callback.lock().expect("read-model publication hook poisoned") = callback;
    }
}

fn publish_event_capture<T: ProjectLifecycle>(
    project_document: &ProjectDocumentReadModel,
    read_model: &UiReadModel,
    publication_hook: &ReadModelPublicationHook,
    engine: &mut Engine<T>,
    capture: UiEventCapture,
) -> UiEventBatch {
    let _ = project_document.synchronize(engine);
    publication_hook.invoke();
    read_model.apply_event_capture(capture)
}

/// Result of one runtime tick through the production facade.
#[derive(Clone, Debug)]
pub struct ApplicationTickResult {
    /// Observation delta emitted by the tick.
    pub events: UiEventBatch,
    /// Current host loop cap after applying project preferences.
    pub next_interval: Duration,
}

/// Startup policy for the production host-lifecycle adapter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeStartRequest {
    /// Continue after recoverable node-ready failures and report them.
    pub recover: bool,
}

struct ProductionRuntimeInner<T: ProjectLifecycle> {
    control: ControlActor<ProductionState<T>>,
    extensions: Arc<arc_swap::ArcSwap<crate::extensions::RegistrySnapshot>>,
    extension_manager: Arc<extension_manager::ManagerState>,
    read_model: Arc<UiReadModel>,
    project_document: Arc<ProjectDocumentReadModel>,
    read_model_publication_hook: ReadModelPublicationHook,
    input_port: ProductionInputPort,
    next_project_generation: AtomicU64,
    next_extension_command: AtomicU64,
    extension_app_requests: Arc<crate::extensions::guest::RequestQuota>,
    generation_sessions: Arc<crate::extensions::guest::RequestQuota>,
    latest_requested_project_generation: Arc<AtomicU64>,
    project_replacement_fault_hook: ProjectReplacementFaultHook,
    project_retirements: RetirementPool,
    persistence_coordinator: PersistenceCoordinator,
    project_save_fault_hook: ProjectSaveFaultHook,
    #[cfg(test)]
    preferences_subtree_collection_count: Arc<AtomicUsize>,
}

impl<T: ProjectLifecycle> Drop for ProductionRuntimeInner<T> {
    fn drop(&mut self) {
        self.extension_manager.close(&self.extensions.load());
    }
}

/// Current production engine connected through stable application-facing operations.
///
/// Clones share one actor-owned authoritative project and one immutable observation projection.
/// Hosts and transports can only submit typed operations; no engine lock is exposed or acquired on
/// their threads.
pub struct ProductionRuntime<T: ProjectLifecycle> {
    inner: Arc<ProductionRuntimeInner<T>>,
}

impl<T: ProjectLifecycle> Clone for ProductionRuntime<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Wraps an already-created engine and seeds its immutable observation projection.
    pub fn new(engine: Engine<T>, project_file: UiProjectFileSpec) -> Result<Self, ApplicationError> {
        Self::with_extension_store(engine, project_file, None)
    }

    /// Starts a host with one optional local extension profile.
    pub fn with_extension_store(
        mut engine: Engine<T>,
        project_file: UiProjectFileSpec,
        store: Option<crate::extensions::PackageStore>,
    ) -> Result<Self, ApplicationError> {
        let extensions = engine
            .prepare_extension_registry()
            .map_err(ApplicationError::Extension)?;
        let project_was_saved = project_file.current_path.is_some();
        engine.set_project_file_path(project_file.current_path.as_deref().map(std::path::Path::new));
        let read_model = Arc::new(UiReadModel::from_engine(&engine, project_file));
        let project_document = Arc::new(ProjectDocumentReadModel::from_engine(&mut engine)?);
        let metrics = Arc::new(RuntimeMetrics::default());
        let (state, input_port) = ProductionState::new(engine, metrics.clone(), project_was_saved)?;
        let control = ControlActor::spawn_with_metrics("golden-control", state, metrics)?;
        let manager = extension_manager::ManagerState::new(store).map_err(ApplicationError::Extension)?;
        let runtime = Self {
            inner: Arc::new(ProductionRuntimeInner {
                control,
                extensions: Arc::new(arc_swap::ArcSwap::from(extensions)),
                extension_manager: Arc::new(manager),
                read_model,
                project_document,
                read_model_publication_hook: ReadModelPublicationHook::default(),
                input_port,
                next_project_generation: AtomicU64::new(ProjectGeneration::INITIAL.get() + 1),
                next_extension_command: AtomicU64::new(1),
                extension_app_requests: Arc::new(crate::extensions::guest::RequestQuota::new(8, 2 * 1024 * 1024)),
                generation_sessions: Arc::new(crate::extensions::guest::RequestQuota::new(16, 0)),
                latest_requested_project_generation: Arc::new(AtomicU64::new(ProjectGeneration::INITIAL.get())),
                project_replacement_fault_hook: ProjectReplacementFaultHook::default(),
                project_retirements: RetirementPool::new(
                    NonZeroUsize::new(2).expect("project retirement capacity is non-zero"),
                ),
                persistence_coordinator: PersistenceCoordinator::new(ProjectGeneration::INITIAL.get(), 4),
                project_save_fault_hook: ProjectSaveFaultHook::default(),
                #[cfg(test)]
                preferences_subtree_collection_count: Arc::new(AtomicUsize::new(0)),
            }),
        };
        runtime.extensions().restore().map_err(ApplicationError::Extension)?;
        Ok(runtime)
    }

    /// Captures the immutable extension registry for this host.
    pub fn extension_registry(&self) -> Arc<crate::extensions::RegistrySnapshot> {
        self.inner.extensions.load_full()
    }

    pub(crate) fn reserve_generation(
        &self,
    ) -> crate::extensions::ContractResult<crate::extensions::guest::QuotaPermit> {
        self.inner.generation_sessions.reserve(0)
    }

    pub(crate) fn extension_registry_ref(
        &self,
    ) -> std::sync::Weak<arc_swap::ArcSwap<crate::extensions::RegistrySnapshot>> {
        Arc::downgrade(&self.inner.extensions)
    }

    /// Invokes one typed extension decision off the control actor.
    /// The caller owns any subsequent authored transaction and must recheck its target.
    pub fn invoke_extension_decision<I: serde::Serialize + 'static, O: serde::de::DeserializeOwned + 'static>(
        &self,
        key: &crate::extensions::ContractKey,
        request: crate::extensions::ChoiceRequest<'_>,
        input: I,
    ) -> crate::extensions::ContractResult<crate::extensions::DecisionResult<O>> {
        let registry = self.extension_registry();
        let choice = registry.select_decision::<I, O>(key, request)?;
        let composed = registry.accepts_guest_modifier(key);
        let modifiers = if composed {
            self.capture_decision_modifiers(&registry, key)?
        } else {
            Default::default()
        };
        let result = registry.invoke_resolved(key, choice, input, &modifiers);
        if !result
            .as_ref()
            .is_err_and(|issue| crate::extensions::is_guest_fault(issue))
            && !Arc::ptr_eq(&registry, &self.extension_registry())
        {
            use crate::extensions::{Diagnostic, DiagnosticCode, DiagnosticPhase};
            return Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Invoke,
                DiagnosticCode::StaleGeneration,
                "extension registry changed during decision dispatch",
            )));
        }
        if composed && result.is_ok() && self.capture_decision_modifiers(&registry, key)? != modifiers {
            return Err(crate::extensions::modifier_selection_changed(key));
        }
        result
    }

    pub(crate) fn capture_decision_modifiers(
        &self,
        registry: &Arc<crate::extensions::RegistrySnapshot>,
        key: &crate::extensions::ContractKey,
    ) -> crate::extensions::ContractResult<crate::extensions::DecisionModifiers> {
        use crate::extensions::{Diagnostic, DiagnosticCode, DiagnosticPhase, modifier_selections};
        let registry = registry.clone();
        let key = key.clone();
        self.inner
            .control
            .call(move |state| {
                if !state
                    .engine
                    .extension_registry
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &registry))
                {
                    return Err(Box::new(Diagnostic::new(
                        DiagnosticPhase::Invoke,
                        DiagnosticCode::StaleGeneration,
                        "extension registry changed during decision dispatch",
                    )));
                }
                registry.modifiers_for(&key, None, &modifier_selections(&state.engine)?)
            })
            .map_err(extension_manager::control_error)?
            .output
    }

    /// Returns the trusted local management facade for this host.
    pub fn extensions(&self) -> ExtensionManager<T> {
        ExtensionManager::new(self.clone())
    }

    /// Returns the immutable observation projection used by transport read paths.
    pub fn read_model(&self) -> Arc<UiReadModel> {
        self.inner.read_model.clone()
    }

    /// Captures app-owned immutable metadata on the authoritative control thread.
    ///
    /// The callback must be bounded and perform no IO, waiting, rendering or graph mutation.
    /// Return owned data/revision guards, then prepare it on the caller's worker. This is an
    /// on-demand bridge for app subsystems, not a per-frame engine polling interface.
    pub fn capture_app<R: Send + 'static>(
        &self,
        capture: impl FnOnce(&Engine<T>) -> R + Send + 'static,
    ) -> Result<R, ApplicationError> {
        self.call_engine(move |engine| capture(engine))
    }

    /// Returns lock-free control/runtime metrics for diagnostics projection.
    pub fn runtime_metrics(&self) -> RuntimeMetricsSnapshot {
        self.inner.control.metrics().snapshot()
    }

    /// Returns the shared metrics source used by runtime-plane adapters.
    pub fn runtime_metrics_source(&self) -> Arc<RuntimeMetrics> {
        self.inner.control.metrics()
    }

    /// Returns the generation-aware dense input adapter for module and I/O producers.
    pub fn input_port(&self) -> ProductionInputPort {
        self.inner.input_port.clone()
    }

    #[cfg(test)]
    pub(crate) fn reset_preferences_subtree_collection_count(&self) {
        self.inner
            .preferences_subtree_collection_count
            .store(0, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn preferences_subtree_collection_count(&self) -> usize {
        self.inner.preferences_subtree_collection_count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_read_model_publication_hook(&self, callback: Option<ReadModelPublicationCallback>) {
        self.inner.read_model_publication_hook.set(callback);
    }

    #[cfg(test)]
    pub(crate) fn set_project_replacement_fault_hook(&self, callback: Option<ProjectReplacementFaultCallback>) {
        self.inner.project_replacement_fault_hook.set(callback);
    }

    #[cfg(test)]
    pub(crate) fn set_project_save_fault_hook(&self, callback: Option<ProjectSaveFaultCallback>) {
        self.inner.project_save_fault_hook.set(callback);
    }

    /// Cancels one client's active edit session and publishes resulting events.
    pub fn cancel_ui_edit_session(&self, ui_client_instance_id: &str) -> Result<UiEventBatch, ApplicationError> {
        let ui_client_instance_id = ui_client_instance_id.to_owned();
        let read_model = self.inner.read_model.clone();
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        self.call_state(move |state| {
            let gesture_is_active = state.has_extension_ui_session();
            let engine = &mut state.engine;
            let before = engine.ui_event_log().last().map(|event| event.time);
            if !gesture_is_active {
                engine.cancel_active_ui_edit_session_for_client(&ui_client_instance_id);
            }
            let capture = read_model.collect_event_batch(engine, before);
            publish_event_capture(&project_document, &read_model, &publication_hook, engine, capture)
        })
    }

    /// Runs one authoritative engine tick and publishes its observation delta.
    pub fn run_tick(&self, elapsed: Duration) -> Result<ApplicationTickResult, ApplicationError> {
        let read_model = self.inner.read_model.clone();
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        let extension_operations = extension_app_operations::ExtensionOperationWorkers::new(self);
        let (events, next_interval) = self
            .inner
            .control
            .call(move |state| {
                let before = state.engine.ui_event_log().last().map(|event| event.time);
                state.engine.begin_ui_tick_capture();
                let outcome = state.run_tick(elapsed).and_then(|()| {
                    T::settle_pending_operations(&mut state.engine)
                        .map_err(|message| EngineRuntimeError::AppOperation { message })?;
                    if !state.has_extension_ui_session() {
                        script_operations::service_runtime_script_app_operations(state, &extension_operations)?;
                    }
                    Ok(())
                });
                let engine = &mut state.engine;
                let capture = read_model.collect_tick_event_batch(engine, before);
                apply_preferences_runtime_limits(engine);
                let next_interval = engine.runtime_limits().loop_cap_interval().max(Duration::from_nanos(1));
                let events = publish_event_capture(&project_document, &read_model, &publication_hook, engine, capture);
                outcome.map(|()| (events, next_interval))
            })?
            .output?;
        Ok(ApplicationTickResult { events, next_interval })
    }

    /// Returns current history state without exposing the live engine.
    pub fn history_state(&self) -> Result<UiHistoryState, ApplicationError> {
        self.call_engine(|engine| engine.ui_history_state())
    }

    /// Reads a visible preset preview from the requested project without entering an edit session.
    pub fn preset_preview(
        &self,
        request: golden_protocol::UiPresetPreviewRequest,
    ) -> Result<golden_protocol::UiPresetPreviewResponse, ApplicationError> {
        if !T::presets_enabled() {
            return Err(ApplicationError::Operation(
                "This application has no Presets node".into(),
            ));
        }
        self.inner
            .control
            .call(move |state| {
                if state.project_generation().get() != request.project_generation {
                    return Err(ApplicationError::Operation(
                        "The preview belongs to a previous project".into(),
                    ));
                }
                crate::presets::preview::project(&state.engine, request.query).map_err(ApplicationError::Operation)
            })?
            .output
    }

    /// Returns reference-picker targets for one parameter.
    pub fn reference_targets(&self, param: NodeId) -> Result<UiReferenceTargetsDto, ApplicationError> {
        self.call_engine(move |engine| engine.ui_reference_targets_for_param(param))
    }

    /// Preflight a dragged reference using the ordinary parameter authoring rules.
    pub fn check_reference_drop(
        &self,
        request: golden_protocol::UiReferenceDropRequest,
    ) -> Result<golden_protocol::UiReferenceDropDto, ApplicationError> {
        self.call_engine(move |engine| golden_protocol::UiReferenceDropDto {
            refusal: engine.ui_check_reference_drop(request.parameter, request.target).err(),
        })
    }

    /// Returns lexical context candidates for one parameter.
    pub fn context_candidates(&self, param: NodeId) -> Result<UiUserContextCandidatesDto, ApplicationError> {
        self.call_engine(move |engine| engine.ui_context_candidates_for_param(param))
    }

    /// Returns control-mode information for one parameter.
    pub fn param_control_info(&self, param: NodeId) -> Result<UiParamControlInfoDto, ApplicationError> {
        self.call_engine(move |engine| engine.ui_param_control_info(param))?
            .map_err(Into::into)
    }

    /// Returns current script runtime state.
    pub fn script_state(&self, node: NodeId) -> Result<ScriptUiState, ApplicationError> {
        self.call_engine(move |engine| engine.ui_script_state(node))?
            .map_err(Into::into)
    }

    /// Replaces script configuration and publishes resulting observation events.
    pub fn set_script_config(
        &self,
        node: NodeId,
        config: ScriptUiConfig,
        force_reload: bool,
    ) -> Result<UiEventBatch, ApplicationError> {
        let (result, events) =
            self.apply_engine_mutation(move |engine| engine.ui_set_script_config(node, config, force_reload))?;
        result?;
        Ok(events)
    }

    /// Requests script reload and publishes resulting observation events.
    pub fn reload_script(&self, node: NodeId) -> Result<UiEventBatch, ApplicationError> {
        let (result, events) = self.apply_engine_mutation(move |engine| engine.ui_reload_script(node))?;
        result?;
        Ok(events)
    }

    /// Applies project-derived runtime limits after preferences change.
    pub fn refresh_runtime_limits(&self) -> Result<(), ApplicationError> {
        self.call_engine(apply_preferences_runtime_limits)
    }

    /// Serializes the Preferences subtree through the authoritative sparse codec.
    pub fn encode_preferences(&self) -> Result<Option<String>, ApplicationError> {
        self.call_engine(|engine| to_sparse_preferences_json_pretty(engine).map_err(|error| error.to_string()))?
            .map_err(Into::into)
    }

    #[cfg(test)]
    pub(crate) fn set_project_file(&self, project_file: UiProjectFileSpec) -> Result<(), ApplicationError> {
        let read_model = self.inner.read_model.clone();
        self.inner
            .control
            .call(move |state| {
                state
                    .engine
                    .set_project_file_path(project_file.current_path.as_deref().map(std::path::Path::new));
                read_model.set_project_file(project_file)
            })
            .map(|_| ())
            .map_err(Into::into)
    }

    fn apply_engine_mutation<R>(
        &self,
        mutation: impl FnOnce(&mut Engine<T>) -> R + Send + 'static,
    ) -> Result<(R, UiEventBatch), ApplicationError>
    where
        R: Send + 'static,
    {
        let read_model = self.inner.read_model.clone();
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        self.call_engine(move |engine| {
            let before = engine.ui_event_log().last().map(|event| event.time);
            let result = mutation(engine);
            let capture = read_model.collect_event_batch(engine, before);
            let events = publish_event_capture(&project_document, &read_model, &publication_hook, engine, capture);
            (result, events)
        })
    }

    fn call_engine<R>(
        &self,
        operation: impl FnOnce(&mut Engine<T>) -> R + Send + 'static,
    ) -> Result<R, ApplicationError>
    where
        R: Send + 'static,
    {
        self.call_state(move |state| operation(&mut state.engine))
    }

    fn call_state<R>(
        &self,
        operation: impl FnOnce(&mut ProductionState<T>) -> R + Send + 'static,
    ) -> Result<R, ApplicationError>
    where
        R: Send + 'static,
    {
        let read_model = self.inner.read_model.clone();
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        self.inner
            .control
            .call(move |state| {
                if state.release_closed_ui_session() {
                    let before = state.engine.ui_event_log().last().map(|event| event.time);
                    let capture = read_model.collect_event_batch(&mut state.engine, before);
                    publish_event_capture(
                        &project_document,
                        &read_model,
                        &publication_hook,
                        &mut state.engine,
                        capture,
                    );
                }
                operation(state)
            })
            .map(|receipt| receipt.output)
            .map_err(Into::into)
    }
}

impl<T: ProjectLifecycle> ProjectTransactions for ProductionRuntime<T> {
    type Transaction = UiEditIntent;
    type Receipt = UiAck;
    type Error = ApplicationError;

    fn apply_transaction(&self, transaction: Self::Transaction) -> Result<Self::Receipt, Self::Error> {
        transaction_acknowledgement_result(self.apply_ui_transaction(transaction, None)?.acknowledgement)
            .map_err(Into::into)
    }

    fn undo(&self) -> Result<Self::Receipt, Self::Error> {
        self.apply_transaction(UiEditIntent::Undo)
    }

    fn redo(&self) -> Result<Self::Receipt, Self::Error> {
        self.apply_transaction(UiEditIntent::Redo)
    }
}

impl<T: ProjectLifecycle> GraphEditing for ProductionRuntime<T> {
    type Edit = UiEditIntent;
    type Revision = UiHistoryState;
    type Error = ApplicationError;

    fn apply_graph_edit(&self, edit: Self::Edit) -> Result<Self::Revision, Self::Error> {
        graph_revision_result(self.apply_ui_transaction(edit, None)?.acknowledgement).map_err(Into::into)
    }
}

impl<T: ProjectLifecycle> RuntimeValues for ProductionRuntime<T> {
    type Key = NodeId;
    type Value = ParamValue;
    type Error = ApplicationError;

    fn read_value(&self, key: &Self::Key) -> Result<Option<Self::Value>, Self::Error> {
        let key = *key;
        self.call_engine(move |engine| {
            engine
                .nodes
                .get(key)
                .and_then(Node::engine_param_snapshot)
                .map(|snapshot| snapshot.value)
        })
    }

    fn publish_input(&self, key: Self::Key, value: Self::Value, source_time_ns: u64) -> Result<(), Self::Error> {
        self.inner
            .input_port
            .publish(key, value, source_time_ns)
            .map_err(Into::into)
    }
}

impl<T: ProjectLifecycle> Observation for ProductionRuntime<T> {
    type SnapshotRequest = UiSubscriptionScope;
    type Snapshot = UiSnapshot;
    type DeltaRequest = (Option<EngineTime>, UiSubscriptionScope);
    type Delta = UiEventBatch;
    type Error = Infallible;

    fn snapshot(&self, request: Self::SnapshotRequest) -> Result<Self::Snapshot, Self::Error> {
        Ok(self.inner.read_model.snapshot_for_scope(request))
    }

    fn changes(&self, request: Self::DeltaRequest) -> Result<Self::Delta, Self::Error> {
        Ok(self.inner.read_model.replay(request.0, request.1))
    }
}

impl<T: ProjectLifecycle> Persistence for ProductionRuntime<T> {
    type LoadRequest = ProjectReplacement<T>;
    type LoadResult = ProjectReplacementResult;
    type SaveRequest = ProjectSaveRequest;
    type SaveResult = ProjectSaveResult;
    type Error = ApplicationError;

    fn load(&self, request: Self::LoadRequest) -> Result<Self::LoadResult, Self::Error> {
        self.replace_project(request)
    }

    fn save(&self, request: Self::SaveRequest) -> Result<Self::SaveResult, Self::Error> {
        self.save_project(request)
    }
}

impl<T: ProjectLifecycle> HostLifecycle for ProductionRuntime<T> {
    type StartRequest = RuntimeStartRequest;
    type StartResult = ProjectLoadRecoveryReport;
    type StopRequest = ();
    type StopResult = ();
    type Error = ApplicationError;

    fn start(&self, request: Self::StartRequest) -> Result<Self::StartResult, Self::Error> {
        let read_model = self.inner.read_model.clone();
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        self.inner
            .control
            .call(move |state| {
                let before = state.engine.ui_event_log().last().map(|event| event.time);
                let recovery = if request.recover {
                    prepare_engine_for_runtime_recovering(&mut state.engine)
                } else {
                    prepare_engine_for_runtime(&mut state.engine).map_err(|error| error.to_string())?;
                    ProjectLoadRecoveryReport::default()
                };
                apply_preferences_runtime_limits(&mut state.engine);
                state.recompile_blocking("runtime.start")?;
                let capture = read_model.collect_event_batch(&mut state.engine, before);
                publish_event_capture(
                    &project_document,
                    &read_model,
                    &publication_hook,
                    &mut state.engine,
                    capture,
                );
                Ok::<_, String>(recovery)
            })?
            .output
            .map_err(Into::into)
    }

    fn stop(&self, _request: Self::StopRequest) -> Result<Self::StopResult, Self::Error> {
        let project_document = self.inner.project_document.clone();
        let read_model = self.inner.read_model.clone();
        let hook = self.inner.read_model_publication_hook.clone();
        self.call_state(move |state| {
            let before = state.engine.ui_event_log().last().map(|event| event.time);
            if state.finish_extension_ui_session() {
                let capture = read_model.collect_event_batch(&mut state.engine, before);
                publish_event_capture(&project_document, &read_model, &hook, &mut state.engine, capture);
            }
            shutdown_engine_for_runtime(&mut state.engine);
        })
    }
}

pub(crate) fn apply_ui_intent_to_engine<T: ProjectLifecycle>(
    engine: &mut Engine<T>,
    intent: UiEditIntent,
    ui_client_instance_id: Option<&str>,
) -> UiAck {
    if let Err(error) = T::validate_ui_intent(engine, &intent) {
        return rejected_ack(engine, "app_intent_rejected", error);
    }
    let before_event_time = engine.ui_event_log().last().map(|event| event.time);

    match intent {
        UiEditIntent::InvokeAppOperation {
            namespace,
            operation,
            payload,
        } => app_operations::apply(
            engine,
            namespace,
            operation,
            payload,
            ui_client_instance_id,
            before_event_time,
        ),
        UiEditIntent::DuplicateNode {
            source,
            new_parent,
            new_prev_sibling,
            initial_params,
        } => match engine.with_atomic_ui_operation(|engine| {
            engine.duplicate_subtree_with_initial_params(
                source,
                new_parent,
                new_prev_sibling,
                initial_params
                    .into_iter()
                    .map(|initial_param| (initial_param.decl_id, initial_param.value))
                    .collect(),
                |node| node.project_encode_data(),
                |node_type, data, meta| T::project_decode_node(node_type, data, meta),
            )
        }) {
            Ok(_) => applied_ack_since(engine, before_event_time),
            Err(error) => rejected_ack(engine, "duplicate_node_failed", error.to_string()),
        },
        UiEditIntent::DuplicateNodes {
            nodes,
            created_items,
            dependent_items,
        } => {
            match engine.ui_apply_duplicate_nodes_with_dependent_user_items(
                nodes,
                created_items,
                dependent_items,
                |node| node.project_encode_data(),
                |node_type, data, meta| T::project_decode_node(node_type, data, meta),
            ) {
                Ok(_) => applied_ack_since(engine, before_event_time),
                Err(error) => rejected_ack(engine, "duplicate_nodes_failed", error.to_string()),
            }
        }
        other => engine.apply_ui_intent_from_client(other, ui_client_instance_id),
    }
}

fn applied_ack_since<T: Node>(engine: &Engine<T>, previous_event_time: Option<EngineTime>) -> UiAck {
    let start = engine.ui_event_log_start_index(previous_event_time);
    let events = &engine.ui_event_log()[start..];

    UiAck {
        success: true,
        status: UiAckStatus::Applied,
        error_code: None,
        error_message: None,
        earliest_event_time: events.first().map(|event| event.time),
        latest_event_time: events.last().map(|event| event.time),
        history: engine.ui_history_state(),
        result: None,
        created_node: None,
    }
}

fn rejected_ack<T: Node>(engine: &Engine<T>, code: &str, message: String) -> UiAck {
    UiAck {
        success: false,
        status: UiAckStatus::Rejected,
        error_code: Some(code.to_string()),
        error_message: Some(message),
        earliest_event_time: None,
        latest_event_time: None,
        history: engine.ui_history_state(),
        result: None,
        created_node: None,
    }
}

fn skipped_after_failed_batch_ack<T: Node>(engine: &Engine<T>) -> UiAck {
    UiAck {
        success: false,
        status: UiAckStatus::Rejected,
        error_code: Some("intent_batch_cancelled".to_string()),
        error_message: Some("intent batch stopped after a previous failure".to_string()),
        earliest_event_time: None,
        latest_event_time: None,
        history: engine.ui_history_state(),
        result: None,
        created_node: None,
    }
}
