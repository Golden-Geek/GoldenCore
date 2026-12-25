use super::extension_app_operations::{
    ExtensionOperationGuard, ExtensionOperationOwner, ExtensionOperationWorkers, extension_app_operation,
    finish_ui_operation,
};
use super::extension_viewport_gesture::{self, is_viewport_gesture};
use super::*;
use golden_protocol::UiNodeMetaDto;
use golden_runtime::PendingControl;
use std::sync::mpsc;

type ActorTransaction = (
    ProjectGeneration,
    UiAck,
    UiEventBatch,
    bool,
    ApplicationTransactionTiming,
);

struct ProjectIntentTarget {
    generation: ProjectGeneration,
    preview: Option<crate::extensions::ReviewedServiceSession>,
    node_meta: Option<(NodeId, Box<UiNodeMetaDto>)>,
}

/// An actor-admitted batch. No engine acknowledgement exists until completion.
pub struct PendingUiTransactionBatch {
    pending: PendingTransactions,
}

enum PendingTransactions {
    Actor(PendingControl<Result<Vec<ActorTransaction>, ApplicationError>>),
    Extension(mpsc::Receiver<Result<AppliedUiTransaction, ApplicationError>>),
}

impl PendingUiTransactionBatch {
    /// True if the intent evaluates a decision off the actor before it can commit.
    pub fn is_deferred(&self) -> bool {
        matches!(&self.pending, PendingTransactions::Extension(_))
    }

    /// Collects a deferred decision receipt without holding the transport while the guest runs.
    pub fn try_complete_deferred(&self) -> Option<Result<AppliedUiTransactionBatch, ApplicationError>> {
        let PendingTransactions::Extension(receiver) = &self.pending else {
            return None;
        };
        match receiver.try_recv() {
            Ok(result) => Some(result.map(extension_batch)),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(extension_worker_stopped())),
        }
    }

    /// Waits for the authoritative batch result or a typed completion failure.
    pub fn wait(self) -> Result<AppliedUiTransactionBatch, ApplicationError> {
        let receipt = match self.pending {
            PendingTransactions::Actor(pending) => pending.wait()?,
            PendingTransactions::Extension(receiver) => {
                return receiver
                    .recv()
                    .map_err(|_| extension_worker_stopped())?
                    .map(extension_batch);
            }
        };
        let lock_wait = receipt.queue_wait;
        let pending = receipt.output?;

        let transactions = pending
            .into_iter()
            .enumerate()
            .map(
                |(index, (project_generation, acknowledgement, events, preferences_changed, mut timing))| {
                    if index == 0 {
                        timing.lock_wait = lock_wait;
                    }
                    timing.total = timing
                        .total
                        .saturating_add(if index == 0 { lock_wait } else { Duration::ZERO });
                    AppliedUiTransaction {
                        project_generation,
                        acknowledgement,
                        events,
                        preferences_changed,
                        timing,
                    }
                },
            )
            .collect::<Vec<_>>();
        let preferences_changed = transactions.iter().any(|transaction| transaction.preferences_changed);

        Ok(AppliedUiTransactionBatch {
            transactions,
            preferences_changed,
            lock_wait,
        })
    }
}

fn extension_batch(transaction: AppliedUiTransaction) -> AppliedUiTransactionBatch {
    AppliedUiTransactionBatch {
        preferences_changed: transaction.preferences_changed,
        transactions: vec![transaction],
        lock_wait: Duration::ZERO,
    }
}

fn extension_worker_stopped() -> ApplicationError {
    ApplicationError::Io(std::io::Error::other("extension app operation ended without a receipt"))
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Freeze the approved roots on the project actor and prepare on the
    /// calling thread. Run this from an application worker for large reviews.
    pub fn prepare_authored_edits<R: 'static>(
        &self,
        scope: crate::extensions::structural::Scope,
        changes: Vec<crate::extensions::structural::Change>,
        validate: impl FnOnce(&Engine<T>, &crate::extensions::structural::Summary) -> Result<R, String> + Send + 'static,
    ) -> Result<crate::extensions::structural::PreparedEdit<R>, ApplicationError> {
        self.prepare_authored_edits_with_context(None, scope, changes, validate)
    }

    /// Include a pinned application subtree when the domain validator needs
    /// surrounding state, such as a timeline. Only the original scope can be
    /// addressed by the proposal. Pass None for isolated authored roots.
    pub fn prepare_authored_edits_with_context<R: 'static>(
        &self,
        context: Option<crate::extensions::structural::ReviewContext>,
        scope: crate::extensions::structural::Scope,
        changes: Vec<crate::extensions::structural::Change>,
        validate: impl FnOnce(&Engine<T>, &crate::extensions::structural::Summary) -> Result<R, String> + Send + 'static,
    ) -> Result<crate::extensions::structural::PreparedEdit<R>, ApplicationError> {
        let prepare = self
            .capture_app(move |engine| engine.capture_authored_edits(context, scope, changes, validate))?
            .map_err(ApplicationError::Operation)?;
        prepare().map_err(ApplicationError::Operation)
    }

    /// Prepare a detached edit and report surviving links to proposed removals.
    /// The callback can describe blocked changes from the staged subtree. An
    /// outside reference identifies only its target. A blocked review carries
    /// no commit token, even when the callback completes successfully.
    pub fn review_authored_edits<R: 'static>(
        &self,
        context: Option<crate::extensions::structural::ReviewContext>,
        scope: crate::extensions::structural::Scope,
        changes: Vec<crate::extensions::structural::Change>,
        review: impl FnOnce(
            &Engine<T>,
            &crate::extensions::structural::Summary,
            &std::collections::BTreeSet<crate::extensions::structural::RemovalConflict>,
        ) -> Result<R, String>
        + Send
        + 'static,
    ) -> Result<crate::extensions::structural::AuthoredEditReview<R>, ApplicationError> {
        let prepare = self
            .capture_app(move |engine| engine.capture_authored_review(context, Vec::new(), scope, changes, review))?
            .map_err(ApplicationError::Operation)?;
        prepare().map_err(ApplicationError::Operation)
    }

    /// Append trusted native items to the detached context before applying
    /// the package's scoped changes. The same items and their identities
    /// commit with those changes in one history step.
    pub fn review_authored_edits_with_insertions<R: 'static>(
        &self,
        context: crate::extensions::structural::ReviewContext,
        insertions: Vec<crate::extensions::structural::ReviewInsertion>,
        scope: crate::extensions::structural::Scope,
        changes: Vec<crate::extensions::structural::Change>,
        review: impl FnOnce(
            &Engine<T>,
            &crate::extensions::structural::Summary,
            &std::collections::BTreeSet<crate::extensions::structural::RemovalConflict>,
        ) -> Result<R, String>
        + Send
        + 'static,
    ) -> Result<crate::extensions::structural::AuthoredEditReview<R>, ApplicationError> {
        let prepare = self
            .capture_app(move |engine| {
                engine.capture_authored_review(Some(context), insertions, scope, changes, review)
            })?
            .map_err(ApplicationError::Operation)?;
        prepare().map_err(ApplicationError::Operation)
    }

    /// Consume a scoped edit on the project actor and publish one observation
    /// batch. The app supplies any companion edits from its prepared review.
    /// A generation-backed proposal must include its local generation session.
    pub fn apply_authored_edits<R: Send + 'static>(
        &self,
        prepared: crate::extensions::structural::PreparedEdit<R>,
        preview: Option<crate::extensions::ReviewedServiceSession>,
        companion: impl FnOnce(
            &Engine<T>,
            &crate::extensions::structural::Summary,
            R,
        ) -> Result<Vec<crate::edit::Edit>, String>
        + Send
        + 'static,
    ) -> Result<UiEventBatch, ApplicationError> {
        let read_model = self.inner.read_model.clone();
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        self.call_state(move |state| {
            if state.project_pause_error().is_some()
                || state.has_extension_ui_session()
                || state.engine.has_active_edit_session()
            {
                return Err(ApplicationError::Operation(
                    "Finish the current operation before applying authored changes.".into(),
                ));
            }
            if let Some(preview) = &preview {
                preview
                    .check_apply(
                        state.engine.extension_registry().expect("runtime registry"),
                        state.project_generation(),
                        state.engine.current_history_state_id(),
                    )
                    .map_err(ApplicationError::Extension)?;
            }
            let engine = &mut state.engine;
            let before = engine.ui_event_log().last().map(|event| event.time);
            engine
                .commit_authored_edits_with(prepared, |engine, summary, review| {
                    for edit in companion(engine, summary, review)? {
                        if matches!(
                            edit,
                            crate::edit::Edit::BeginEditSession { .. } | crate::edit::Edit::EndEditSession { .. }
                        ) {
                            return Err("Companion edits must share the enclosing history step".into());
                        }
                        engine.edits.push(edit);
                    }
                    engine.settle_edit_notifications(16).map_err(|e| e.to_string())?;
                    T::settle_pending_operations(engine)
                })
                .map_err(ApplicationError::Operation)?;
            let capture = read_model.collect_event_batch(engine, before);
            Ok(publish_event_capture(
                &project_document,
                &read_model,
                &publication_hook,
                engine,
                capture,
            ))
        })?
    }

    /// Consume a reviewed generation on the control actor, checking its exact
    /// project, history and routes in the same turn as a synchronous edit.
    pub fn apply_generation(
        &self,
        preview: crate::extensions::ai::GenerationSession,
        intent: UiEditIntent,
    ) -> Result<AppliedUiTransaction, ApplicationError> {
        let target = ProjectIntentTarget {
            generation: self.current_project_generation(),
            node_meta: None,
            preview: Some(preview),
        };
        Ok(self
            .submit_ui_transactions(vec![intent], None, None, Some(target), true)?
            .wait()?
            .transactions
            .into_iter()
            .next()
            .expect("single transaction"))
    }

    /// Admits and waits for an ordered batch; admission/completion failures remain typed.
    pub fn apply_ui_transaction_batch(
        &self,
        intents: Vec<UiEditIntent>,
        ui_client_instance_id: Option<&str>,
        stop_after_failure: bool,
    ) -> Result<AppliedUiTransactionBatch, ApplicationError> {
        self.submit_ui_transaction_batch(intents, ui_client_instance_id, stop_after_failure)?
            .wait()
    }

    /// Applies one UI transaction and publishes its captured observation delta.
    pub fn apply_ui_transaction(
        &self,
        intent: UiEditIntent,
        ui_client_instance_id: Option<&str>,
    ) -> Result<AppliedUiTransaction, ApplicationError> {
        Ok(self
            .apply_ui_transaction_batch(vec![intent], ui_client_instance_id, true)?
            .transactions
            .into_iter()
            .next()
            .expect("single transaction batch always returns one result"))
    }

    /// Applies ordered UI transactions under one control-plane lock. An extension decision
    /// runs between two actor turns, so an intent invoking one is submitted on its own.
    ///
    /// When `stop_after_failure` is true, later transactions receive deterministic skipped
    /// acknowledgements and are not applied.
    pub fn submit_ui_transaction_batch(
        &self,
        intents: Vec<UiEditIntent>,
        ui_client_instance_id: Option<&str>,
        stop_after_failure: bool,
    ) -> Result<PendingUiTransactionBatch, ApplicationError> {
        self.submit_ui_transactions(intents, ui_client_instance_id, None, None, stop_after_failure)
    }

    /// Applies intents whose node IDs were resolved from a specific project generation.
    /// Rejects the batch at the control actor if the project was replaced or the optional
    /// target metadata changed after the caller checked its permissions and authored values.
    pub fn apply_ui_transaction_batch_for_project(
        &self,
        project_generation: ProjectGeneration,
        intents: Vec<UiEditIntent>,
        expected_meta: Option<(NodeId, UiNodeMetaDto)>,
    ) -> Result<AppliedUiTransactionBatch, ApplicationError> {
        let target = ProjectIntentTarget {
            generation: project_generation,
            preview: None,
            node_meta: expected_meta.map(|(id, meta)| (id, Box::new(meta))),
        };
        self.submit_ui_transactions(intents, None, None, Some(target), false)?
            .wait()
    }

    /// Admits requests scoped to a live connection and, when supplied, the caller's project.
    /// Closed connections and superseded project generations cannot execute queued requests.
    pub fn submit_ui_client_transaction_batch(
        &self,
        intents: Vec<UiEditIntent>,
        client: &UiClientLease,
        project_generation: Option<u64>,
        stop_after_failure: bool,
    ) -> Result<PendingUiTransactionBatch, ApplicationError> {
        self.submit_ui_transactions(
            intents,
            client.client_instance_id(),
            Some(client.clone()),
            project_generation.map(|generation| ProjectIntentTarget {
                generation: ProjectGeneration::new(generation),
                preview: None,
                node_meta: None,
            }),
            stop_after_failure,
        )
    }

    fn submit_ui_transactions(
        &self,
        intents: Vec<UiEditIntent>,
        ui_client_instance_id: Option<&str>,
        client: Option<UiClientLease>,
        expected_project: Option<ProjectIntentTarget>,
        stop_after_failure: bool,
    ) -> Result<PendingUiTransactionBatch, ApplicationError> {
        let viewport_lane = intents.iter().any(is_viewport_gesture);
        if viewport_lane && intents.len() != 1 {
            return Err(ApplicationError::Operation(
                "submit a viewport gesture as a single intent".into(),
            ));
        }
        let registry = self.extension_registry();
        if let Some(operation) = intents
            .iter()
            .find_map(|intent| extension_app_operation::<T>(intent, &registry))
        {
            if expected_project.as_ref().is_some_and(|target| target.preview.is_some()) {
                return Err(ApplicationError::Operation(
                    "A reviewed generation requires a synchronous edit.".into(),
                ));
            }
            let [intent] = <[UiEditIntent; 1]>::try_from(intents).map_err(|_| {
                ApplicationError::Operation("submit an extension app operation as a single intent".into())
            })?;
            let expected = expected_project.unwrap_or_else(|| ProjectIntentTarget {
                generation: self.current_project_generation(),
                preview: None,
                node_meta: None,
            });
            let bytes = serde_json::to_vec(&intent).map_err(|error| error.to_string())?.len();
            let receive = ExtensionOperationWorkers::new(self).submit(
                operation,
                bytes,
                || ExtensionOperationGuard {
                    project: expected.generation,
                    owner: ExtensionOperationOwner::Ui {
                        expected_meta: expected.node_meta,
                        client,
                    },
                    intent,
                },
                finish_ui_operation,
            )?;
            return Ok(PendingUiTransactionBatch {
                pending: PendingTransactions::Extension(receive),
            });
        }
        let ui_client_instance_id = ui_client_instance_id.map(str::to_owned);
        let read_model = self.inner.read_model.clone();
        let extension_operations = ExtensionOperationWorkers::new(self);
        let project_document = self.inner.project_document.clone();
        let publication_hook = self.inner.read_model_publication_hook.clone();
        #[cfg(test)]
        let preferences_subtree_collection_count = self.inner.preferences_subtree_collection_count.clone();
        let pending = self
            .inner
            .control.handle()
            .submit(move |state| {
                let project_generation = read_model.current_project_generation();
                if let Some(expected) = &expected_project {
                    if let Some(preview) = &expected.preview {
                        let history = state.engine.ui_history_state();
                        preview.check_apply(state.engine.extension_registry().expect("runtime registry"),
                            state.project_generation(), history.current_history_state_id).map_err(ApplicationError::Extension)?;
                        if history.active_edit_session {
                            return Err(ApplicationError::Operation("Finish the current edit before applying the preview.".into()));
                        }
                    }
                    if expected.generation != project_generation {
                        return Err(ApplicationError::Control(ControlError::cancelled()));
                    }
                    if let Some((id, meta)) = &expected.node_meta {
                        let snapshot = read_model.capture_snapshot(UiSubscriptionScope::WholeGraph);
                        if snapshot.node(*id).map(|node| &node.meta) != Some(meta.as_ref()) {
                            return Err(ApplicationError::Control(ControlError::cancelled()));
                        }
                    }
                }
                let before = state.engine.ui_event_log().last().map(|event| event.time);
                if state.release_closed_ui_session() || state.release_rebound_ui_session(client.as_ref()) {
                    let capture = read_model.collect_event_batch(&mut state.engine, before);
                    publish_event_capture(&project_document, &read_model, &publication_hook, &mut state.engine, capture);
                }
                if client.as_ref().is_some_and(UiClientLease::is_closed) {
                    return Err(ApplicationError::Control(ControlError::cancelled()));
                }
                let blocked = if !viewport_lane && state.has_extension_ui_session() && !state.has_viewport_ui_session() {
                    Some(("extension_gesture_active", "an extension gesture owns the active edit session".into()))
                } else {
                    state.project_pause_error().map(|error| {
                        ("project_runtime_paused", format!("project runtime is paused: {error}"))
                    })
                };
                if let Some((code, message)) = blocked {
                    return Ok(intents
                        .into_iter()
                        .map(|_| {
                            let before = state.engine.ui_event_log().last().map(|event| event.time);
                            let capture = read_model.collect_event_batch(&mut state.engine, before);
                            let events = publish_event_capture(
                                &project_document,
                                &read_model,
                                &publication_hook,
                                &mut state.engine,
                                capture,
                            );
                            (
                                project_generation,
                                rejected_ack(
                                    &state.engine,
                                    code,
                                    message.clone(),
                                ),
                                events,
                                false,
                                ApplicationTransactionTiming::default(),
                            )
                        })
                        .collect());
                }
                let mut failed = false;
                let mut opened_edit_session: Option<String> = None;
                let mut pending = Vec::with_capacity(intents.len());
                #[cfg(test)]
                preferences_subtree_collection_count.fetch_add(1, Ordering::Relaxed);
                let mut preferences_nodes = preferences_subtree_node_ids(&state.engine);

                for intent in intents {
                    let intent_started = Instant::now();
                    let is_matching_end_edit = opened_edit_session.as_ref().is_some_and(
                        |active_id| matches!(&intent, UiEditIntent::EndEdit { client_edit_id } if client_edit_id == active_id),
                    );
                    if failed && stop_after_failure && !is_matching_end_edit {
                        let cursor = state.engine.ui_event_log().last().map(|event| event.time);
                        let capture = read_model.collect_event_batch(&mut state.engine, cursor);
                        let events = publish_event_capture(
                            &project_document,
                            &read_model,
                            &publication_hook,
                            &mut state.engine,
                            capture,
                        );
                        pending.push((
                            project_generation,
                            skipped_after_failed_batch_ack(&state.engine),
                            events,
                            false,
                            ApplicationTransactionTiming {
                                lock_wait: Duration::ZERO,
                                total: intent_started.elapsed(),
                                ..Default::default()
                            },
                        ));
                        continue;
                    }

                    let begin_edit_id = match &intent {
                        UiEditIntent::BeginEdit { client_edit_id, .. } => Some(client_edit_id.clone()),
                        _ => None,
                    };
                    let end_edit_id = match &intent {
                        UiEditIntent::EndEdit { client_edit_id } => Some(client_edit_id.clone()),
                        _ => None,
                    };

                    let before_event_time = state.engine.ui_event_log().last().map(|event| event.time);
                    if !viewport_lane && state.has_viewport_ui_session() {
                        state.finish_extension_ui_session();
                    }
                    let is_app_operation = matches!(&intent, UiEditIntent::InvokeAppOperation { .. });
                    let is_history_replay = matches!(&intent, UiEditIntent::Undo | UiEditIntent::Redo);
                    let apply_started = Instant::now();
                    let mut acknowledgement = if viewport_lane {
                        extension_viewport_gesture::apply(state, client.as_ref(), intent)
                    } else {
                        match project_choice_intent(&state.engine, project_generation, intent) {
                            Ok(intent) => apply_ui_intent_to_engine(&mut state.engine, intent, ui_client_instance_id.as_deref()),
                            Err(error) => rejected_ack(&state.engine, "extension_project_choice_rejected", error),
                        }
                    };
                    let began_edit_session = acknowledgement.success && begin_edit_id.is_some();
                    if acknowledgement.success && !is_app_operation
                        && let Err(error) = T::settle_pending_operations(&mut state.engine)
                    {
                        acknowledgement = rejected_ack(
                            &state.engine,
                            "app_operation_failed",
                            error,
                        );
                    }
                    if let Err(error) = script_operations::service_runtime_script_app_operations(state, &extension_operations) {
                        eprintln!("[golden] script app-operation callback delivery failed: {error}");
                    }
                    let apply = apply_started.elapsed();
                    let event_collect_started = Instant::now();
                    let mut capture = read_model.collect_event_batch(&mut state.engine, before_event_time);
                    if is_history_replay {
                        capture = capture.isolate_parameter_changes();
                    }
                    let preferences_changed = if event_batch_has_structural_graph_changes(capture.batch()) {
                        #[cfg(test)]
                        preferences_subtree_collection_count.fetch_add(1, Ordering::Relaxed);
                        let updated_preferences_nodes = preferences_subtree_node_ids(&state.engine);
                        let changed = event_batch_changes_preferences(capture.batch(), &preferences_nodes)
                            || event_batch_changes_preferences(capture.batch(), &updated_preferences_nodes);
                        preferences_nodes = updated_preferences_nodes;
                        changed
                    } else {
                        event_batch_changes_preferences(capture.batch(), &preferences_nodes)
                    };
                    let events = publish_event_capture(
                        &project_document,
                        &read_model,
                        &publication_hook,
                        &mut state.engine,
                        capture,
                    );
                    let event_collect = event_collect_started.elapsed();
                    state.track_ui_session_lease(client.as_ref(), began_edit_session);
                    if acknowledgement.success {
                        if let Some(client_edit_id) = begin_edit_id {
                            opened_edit_session = Some(client_edit_id);
                        }
                        if end_edit_id.as_ref() == opened_edit_session.as_ref() {
                            opened_edit_session = None;
                        }
                    }
                    failed |= !acknowledgement.success;
                    pending.push((
                        project_generation,
                        acknowledgement,
                        events,
                        preferences_changed,
                        ApplicationTransactionTiming {
                            lock_wait: Duration::ZERO,
                            apply,
                            event_collect,
                            total: intent_started.elapsed(),
                        },
                    ));
                }
                state.request_schedule_compilation("ui.schedule");
                Ok(pending)
            })
            ?;
        Ok(PendingUiTransactionBatch {
            pending: PendingTransactions::Actor(pending),
        })
    }
}

fn project_choice_intent<T: Node>(
    engine: &Engine<T>,
    generation: ProjectGeneration,
    intent: UiEditIntent,
) -> Result<UiEditIntent, String> {
    let UiEditIntent::SetExtensionProjectChoice {
        contract,
        project_generation,
        registry_epoch,
        expected,
        requested,
    } = intent
    else {
        return Ok(intent);
    };
    if project_generation != generation.get().to_string() {
        return Err("The project changed. Review the provider in the current project.".into());
    }
    let invalid = |field| format!("The extension provider selection has an invalid {field}.");
    let contract = contract.parse().map_err(|_| invalid("contract key"))?;
    let epoch = registry_epoch.parse().map_err(|_| invalid("registry epoch"))?;
    let expected = expected
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(|_| invalid("previous provider key"))?;
    let requested = requested
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(|_| invalid("requested provider key"))?;
    engine
        .project_provider_edit(&contract, epoch, expected.as_ref(), requested.as_ref())
        .map_err(|error| error.message)
}
