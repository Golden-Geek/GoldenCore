use std::{
    sync::{
        Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::Duration,
};

use golden_runtime::{ControlError, ControlErrorKind};
use golden_script::{BehaviorServiceReply, PendingBehaviorService};

use super::*;
use crate::{
    extensions::{
        ContractResult, ProjectFieldChange, ProjectObservationPage, ProjectObservationSnapshot,
        ProjectObservationSource, ProjectObservationTime, guest::QuotaPermit,
    },
    ui_read_model::UiReadModel,
};

const REPLY_BYTES: usize = 1024 * 1024;
type Check = Arc<dyn Fn() -> ContractResult<()> + Send + Sync>;
type Capture = ContractResult<(ExtensionObservation, ObservationReply)>;
type Submit = dyn Fn(ObservationRead, SyncSender<Capture>) -> Result<(), ControlError> + Send + Sync;

/// Dispatches guest reads onto the same actor that owns native observation scopes.
#[derive(Clone)]
pub(crate) struct ProjectObservations {
    submit: Arc<Submit>,
    manager: Weak<super::super::extension_manager::ManagerState>,
    read_model: Arc<UiReadModel>,
    project: ProjectGeneration,
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    pub(crate) fn project_observations(&self) -> ProjectObservations {
        let control = self.inner.control.handle();
        let read_model = self.inner.read_model.clone();
        ProjectObservations {
            submit: Arc::new(move |read, send| {
                control
                    .submit(move |state| {
                        let _ = send.send(read.apply(state));
                    })
                    .map(drop)
            }),
            manager: Arc::downgrade(&self.inner.extension_manager),
            project: read_model.current_project_generation(),
            read_model,
        }
    }
}

pub(crate) struct GuestObservation {
    filter: Arc<ObservationFilter>,
    cursor: Arc<ObservationCursor>,
    _permit: QuotaPermit,
}

struct ObservationFilter {
    owner: ExtensionLease,
    scope: LocalId,
    target: NodeUuid,
    fields: HashSet<DeclId>,
    project: ProjectGeneration,
}

#[derive(Default)]
struct ObservationCursor {
    subscription: Mutex<Option<ExtensionObservation>>,
    pending: AtomicBool,
    closed: AtomicBool,
}

impl GuestObservation {
    pub(crate) fn new(
        project: &ProjectObservations,
        owner: ExtensionLease,
        scope: String,
        target: String,
        fields: Vec<String>,
    ) -> ContractResult<Self> {
        let scope = scope
            .parse()
            .map_err(|_| error(DiagnosticCode::InvalidPayload, "invalid observation scope"))?;
        let target = NodeUuid(
            uuid::Uuid::parse_str(&target)
                .map_err(|_| error(DiagnosticCode::InvalidPayload, "invalid observation target UUID"))?,
        );
        let fields = scope_fields(fields.into_iter().map(DeclId).collect()).map_err(application_error)?;
        let permit = owner.reserve_observation()?;
        Ok(Self {
            filter: Arc::new(ObservationFilter {
                owner,
                scope,
                target,
                fields,
                project: project.project,
            }),
            cursor: Arc::default(),
            _permit: permit,
        })
    }

    pub(crate) fn start(
        &self,
        project: &ProjectObservations,
        owner: &ExtensionLease,
        reset: bool,
        check_frame: impl Fn() -> ContractResult<()> + Send + Sync + 'static,
    ) -> ContractResult<Box<dyn PendingBehaviorService>> {
        if !self.filter.owner.same(owner) {
            return Err(error(
                DiagnosticCode::PermissionDenied,
                "observation belongs to another package generation",
            ));
        }
        let abandoned = Arc::new(AtomicBool::new(false));
        let check: Check = {
            let read_model = project.read_model.clone();
            let generation = self.filter.project;
            let cursor = self.cursor.clone();
            let abandoned = abandoned.clone();
            Arc::new(move || {
                check_frame()?;
                if cursor.closed.load(Ordering::Acquire) || abandoned.load(Ordering::Acquire) {
                    return Err(error(DiagnosticCode::Cancelled, "observation read was abandoned"));
                }
                if read_model.current_project_generation() != generation {
                    return Err(error(DiagnosticCode::StaleProject, "observed project was replaced"));
                }
                Ok(())
            })
        };
        check()?;
        let package_permit = owner.reserve_request(REPLY_BYTES)?;
        let host_permit = project
            .manager
            .upgrade()
            .ok_or_else(|| error(DiagnosticCode::Unavailable, "project observation host stopped"))?
            .reserve_request(REPLY_BYTES)?;
        if self.cursor.pending.swap(true, Ordering::AcqRel) {
            return Err(error(DiagnosticCode::Busy, "an observation read is already pending"));
        }
        let previous = self
            .cursor
            .subscription
            .lock()
            .expect("observation cursor poisoned")
            .clone();
        let (send, receive) = mpsc::sync_channel(1);
        let pending = PendingRead {
            receive,
            cursor: self.cursor.clone(),
            check: check.clone(),
            abandoned,
            next: Mutex::new(None),
            _permits: [package_permit, host_permit],
        };
        (project.submit)(
            ObservationRead {
                filter: self.filter.clone(),
                previous,
                reset,
                check,
            },
            send,
        )
        .map_err(control_error)?;
        Ok(Box::new(pending))
    }
}

impl Drop for GuestObservation {
    fn drop(&mut self) {
        self.cursor.closed.store(true, Ordering::Release);
    }
}

struct ObservationRead {
    filter: Arc<ObservationFilter>,
    previous: Option<ExtensionObservation>,
    reset: bool,
    check: Check,
}

impl ObservationRead {
    fn apply<T: ProjectLifecycle>(self, state: &mut ProductionState<T>) -> Capture {
        (self.check)()?;
        let filter = self.filter;
        if state.project_generation() != filter.project {
            return Err(error(DiagnosticCode::StaleProject, "observed project was replaced"));
        }
        let mut subscription = if let Some(previous) = self.previous {
            check_binding(state, &previous.binding, ScopeUse::Observe).map_err(application_error)?;
            previous
        } else {
            let binding = bind_scope(
                state,
                filter.owner.clone(),
                filter.scope.clone(),
                filter.target,
                filter.fields.clone(),
                ScopeUse::Observe,
            )
            .map_err(application_error)?;
            ExtensionObservation {
                binding: Arc::new(binding),
                watermark: None,
            }
        };
        let reply = if self.reset {
            let captured = snapshot(state, &subscription.binding).map_err(application_error)?;
            subscription.watermark = captured.watermark;
            ObservationReply::Snapshot(captured)
        } else {
            let page =
                replay(&mut state.engine, &subscription.binding, subscription.watermark).map_err(application_error)?;
            subscription.watermark = page.watermark;
            ObservationReply::Page(page)
        };
        Ok((subscription, reply))
    }
}

struct PendingRead {
    receive: Receiver<Capture>,
    cursor: Arc<ObservationCursor>,
    check: Check,
    abandoned: Arc<AtomicBool>,
    next: Mutex<Option<ExtensionObservation>>,
    _permits: [QuotaPermit; 2],
}

impl PendingBehaviorService for PendingRead {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        if let Err(failure) = (self.check)() {
            return Some(Err(wire_error(failure)));
        }
        let captured = match self.receive.recv_timeout(timeout) {
            Ok(captured) => captured,
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => Err(error(DiagnosticCode::Unavailable, "observation actor stopped")),
        };
        Some(
            captured
                .and_then(|(subscription, reply)| {
                    let bytes = reply.encode()?;
                    *self.next.lock().expect("observation reply poisoned") = Some(subscription);
                    Ok(bytes)
                })
                .map_err(wire_error),
        )
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        (self.check)().map_err(wire_error)?;
        let next = self.next.lock().expect("observation reply poisoned").take();
        *self.cursor.subscription.lock().expect("observation cursor poisoned") = next;
        Ok(())
    }
}

impl Drop for PendingRead {
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::Release);
        self.cursor.pending.store(false, Ordering::Release);
    }
}

enum ObservationReply {
    Snapshot(ExtensionObservationSnapshot),
    Page(ExtensionObservationBatch),
}

impl ObservationReply {
    fn encode(self) -> ContractResult<Vec<u8>> {
        let (result, code) = match self {
            Self::Snapshot(snapshot) => (
                serde_json::to_vec(&ProjectObservationSnapshot {
                    project_generation: WireCounter::new(snapshot.project_generation.get()),
                    document_revision: WireCounter::new(snapshot.document_revision),
                    watermark: snapshot.watermark.map(wire_time),
                    values: snapshot
                        .values
                        .into_iter()
                        .map(|(field, value)| (field.0, value))
                        .collect(),
                }),
                DiagnosticCode::InvalidPayload,
            ),
            Self::Page(page) => (
                serde_json::to_vec(&ProjectObservationPage {
                    has_more: page.has_more,
                    watermark: page.watermark.map(wire_time),
                    changes: page
                        .changes
                        .into_iter()
                        .map(|change| ProjectFieldChange {
                            at: wire_time(change.at),
                            field: change.field.0,
                            source: match change.source {
                                ExtensionObservationSource::Unattributed => ProjectObservationSource::Unattributed,
                                ExtensionObservationSource::Target => ProjectObservationSource::Target,
                                ExtensionObservationSource::Field(field) => {
                                    ProjectObservationSource::Field { field: field.0 }
                                }
                                ExtensionObservationSource::OtherNode => ProjectObservationSource::OtherNode,
                            },
                            old_value: change.old_value,
                            new_value: change.new_value,
                        })
                        .collect(),
                }),
                DiagnosticCode::RevisionConflict,
            ),
        };
        let bytes = result.map_err(|_| error(code, "observation data could not be encoded"))?;
        if bytes.len() > REPLY_BYTES {
            return Err(error(code, "observation reply exceeds the guest byte limit"));
        }
        Ok(bytes)
    }
}

fn wire_time(time: EngineTime) -> ProjectObservationTime {
    ProjectObservationTime {
        tick: WireCounter::new(time.tick),
        micro: time.micro,
        seq: time.seq,
    }
}

fn application_error(failure: ApplicationError) -> Box<Diagnostic> {
    match failure {
        ApplicationError::Extension(diagnostic) => diagnostic,
        ApplicationError::Control(cause) => control_error(cause),
        other => error(DiagnosticCode::Rejected, &other.to_string()),
    }
}

fn control_error(failure: ControlError) -> Box<Diagnostic> {
    let code = match failure.kind() {
        ControlErrorKind::Overloaded => DiagnosticCode::Busy,
        ControlErrorKind::Disconnected => DiagnosticCode::Unavailable,
        ControlErrorKind::Cancelled => DiagnosticCode::Cancelled,
    };
    error(code, failure.message())
}

fn error(code: DiagnosticCode, message: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}

fn wire_error(failure: Box<Diagnostic>) -> Vec<u8> {
    serde_json::to_vec(failure.as_ref()).expect("serializable observation diagnostic")
}
