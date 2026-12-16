use super::extension_app_operations::{
    ExtensionAppOperationReceipt, ExtensionOperationGuard, ExtensionOperationOwner, ExtensionOperationWorkers,
    find_extension_app_operation,
};
use super::*;
use crate::{
    edit::EditCompletionStatus,
    events::{CustomEvent, CustomEventRetention, Event, EventFrame},
    process_ctx::ExecutionPhase,
    script::app_operations::{PendingScriptAppOperation, ScriptAppOperationState},
};
use golden_io::SharedPayload;
use golden_script::ScriptAppOperationRequest;
use std::sync::{Weak, mpsc};

enum ScriptOperationProgress {
    Waiting(ScriptAppOperationState),
    Reply(SharedPayload<serde_json::Value>),
    Abandoned,
}

/// Services one bounded turn of script requests through the same app query/mutation route.
///
/// Exclusive engine consumers may call this after applying callback edits. Extension decisions
/// require the production runtime, which evaluates them off the control actor. Requests emitted
/// by result callbacks wait for the next turn.
pub fn service_script_app_operations<T: ProjectLifecycle>(
    engine: &mut Engine<T>,
) -> Result<(), crate::engine::EngineEditError> {
    service(engine, None)
}

pub(super) fn service_runtime_script_app_operations<T: ProjectLifecycle>(
    state: &mut ProductionState<T>,
    workers: &ExtensionOperationWorkers<T>,
) -> Result<(), crate::engine::EngineEditError> {
    let generation = state.project_generation();
    service(&mut state.engine, Some((workers, generation)))
}

fn service<T: ProjectLifecycle>(
    engine: &mut Engine<T>,
    runtime: Option<(&ExtensionOperationWorkers<T>, ProjectGeneration)>,
) -> Result<(), crate::engine::EngineEditError> {
    if engine.has_atomic_journal() {
        return Ok(());
    }
    const MAXIMUM_PER_TURN: usize = 8;
    let count = engine.pending_script_app_operations.len().min(MAXIMUM_PER_TURN);
    let mut next = 0;
    let mut waiting = HashSet::new();
    for _ in 0..count {
        let Some(PendingScriptAppOperation { source, owner, state }) =
            engine.pending_script_app_operations.remove(next)
        else {
            break;
        };
        if !is_live(engine, source, &owner) {
            continue;
        }
        let progress = if waiting.contains(&source) {
            ScriptOperationProgress::Waiting(state)
        } else {
            poll_operation(engine, source, &owner, state, runtime)
        };
        let payload = match progress {
            ScriptOperationProgress::Waiting(state) => {
                waiting.insert(source);
                engine
                    .pending_script_app_operations
                    .insert(next, PendingScriptAppOperation { source, owner, state });
                next += 1;
                continue;
            }
            ScriptOperationProgress::Abandoned => continue,
            ScriptOperationProgress::Reply(payload) => payload,
        };
        if !is_live(engine, source, &owner) {
            continue;
        }
        let event = CustomEvent::from_shared_payload(
            crate::script::app_operations::APP_OPERATION_RESULT_TOPIC,
            Some(source),
            payload,
            CustomEventRetention::Transient,
        );
        let frame = EventFrame::from_shared(vec![std::sync::Arc::new(Event::custom(engine.time, event))]);
        engine.dispatch_precomputed_inbox(ExecutionPhase::EngineTick, vec![(source, frame)])?;
        engine.settle_runtime_edit_notifications(16)?;
    }
    Ok(())
}

fn is_live<T: Node>(engine: &Engine<T>, source: NodeId, owner: &Weak<()>) -> bool {
    owner.strong_count() != 0 && engine.is_effectively_enabled(source)
}

fn poll_operation<T: ProjectLifecycle>(
    engine: &mut Engine<T>,
    source: NodeId,
    owner: &Weak<()>,
    state: ScriptAppOperationState,
    runtime: Option<(&ExtensionOperationWorkers<T>, ProjectGeneration)>,
) -> ScriptOperationProgress {
    let (request, fence) = match state {
        ScriptAppOperationState::Queued { request, fence } => (request, fence),
        ScriptAppOperationState::Running(receiver) => {
            return match receiver.try_recv() {
                Ok(Ok(reply)) => ScriptOperationProgress::Reply(reply),
                Err(mpsc::TryRecvError::Empty) => {
                    ScriptOperationProgress::Waiting(ScriptAppOperationState::Running(receiver))
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => ScriptOperationProgress::Abandoned,
            };
        }
    };
    match fence.get().map(|fence| fence.status()) {
        None | Some(EditCompletionStatus::Pending) => {
            return ScriptOperationProgress::Waiting(ScriptAppOperationState::Queued { request, fence });
        }
        Some(EditCompletionStatus::Failed) => {
            return ScriptOperationProgress::Reply(
                request.into_callback(Err("The originating script callback edits did not commit".into())),
            );
        }
        Some(EditCompletionStatus::Applied) => {}
    }
    let Some(operation) = find_extension_app_operation::<T>(
        request.namespace(),
        request.operation(),
        request.payload(),
        engine.extension_registry(),
    ) else {
        let result = app_operations::execute(
            engine,
            request.namespace(),
            request.operation(),
            request.payload().clone(),
            Some("__script-app-operation"),
            ScriptAppOperationRequest::admit_result,
        )
        .map_err(|error| error.to_string());
        return ScriptOperationProgress::Reply(request.into_callback(result));
    };
    let Some((workers, project)) = runtime else {
        return ScriptOperationProgress::Reply(
            request.into_callback(Err("extension app operations require the production runtime".into())),
        );
    };
    // Keep the reservation to reject a failed submission. After admission the worker
    // seals the result before delivery so a retired script can discard it off the actor.
    let (handoff, admitted) = mpsc::sync_channel::<ScriptAppOperationRequest>(1);
    let operation = workers.submit(
        operation,
        request.retained_bytes(),
        || ExtensionOperationGuard {
            project,
            owner: ExtensionOperationOwner::Script {
                source,
                owner: owner.clone(),
            },
            intent: UiEditIntent::InvokeAppOperation {
                namespace: request.namespace().into(),
                operation: request.operation().into(),
                payload: request.payload().clone(),
            },
        },
        move |_, result| {
            let request = admitted.recv().map_err(|_| ControlError::cancelled())?;
            let result = result.map_err(|error| error.to_string()).map(|receipt| match receipt {
                ExtensionAppOperationReceipt::Script(reply) => reply,
                ExtensionAppOperationReceipt::Ui(_) => unreachable!("script request produced a UI receipt"),
            });
            Ok(request.into_callback(result))
        },
    );
    match operation {
        Ok(receiver) => match handoff.send(request) {
            Ok(()) => ScriptOperationProgress::Waiting(ScriptAppOperationState::Running(receiver)),
            Err(error) => ScriptOperationProgress::Reply(
                error
                    .0
                    .into_callback(Err("extension app operation ended before admission".into())),
            ),
        },
        Err(error) => ScriptOperationProgress::Reply(request.into_callback(Err(error.to_string()))),
    }
}
