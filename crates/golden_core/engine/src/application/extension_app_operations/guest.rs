use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;

use golden_script::{BehaviorServiceReply, PendingBehaviorService};
use serde::Deserialize;

use super::*;
use crate::{
    extensions::{
        ContractResult, Diagnostic, DiagnosticPhase, GuestCommandReceipt, LocalId, PreparedPackageCommand, WireCounter,
        command_diagnostic,
    },
    node::NodeUuid,
    parameter::ParamValue,
};

pub(super) type Check = Arc<dyn Fn() -> ContractResult<()> + Send + Sync>;
type Submit = dyn Fn(GuestCommandRequest) -> ContractResult<Box<dyn PendingBehaviorService>> + Send + Sync;

/// One locally selected command and target, limited to a single dispatch.
pub(crate) struct ProjectCommandTurn {
    pub(crate) id: QualifiedId,
    pub(crate) target: NodeUuid,
    submit: Box<Submit>,
    used: AtomicBool,
}

pub(crate) struct GuestCommandRequest {
    pub(crate) id: QualifiedId,
    pub(crate) target: NodeUuid,
    pub(crate) caller: ExtensionLease,
    pub(crate) owner: ExtensionLease,
    pub(crate) command: Arc<PreparedPackageCommand>,
    pub(crate) deadline: Instant,
    pub(crate) check: Check,
}

impl ProjectCommandTurn {
    pub(crate) fn start(&self, request: GuestCommandRequest) -> ContractResult<Box<dyn PendingBehaviorService>> {
        if request.id != self.id || request.target != self.target {
            return Err(command_diagnostic(
                &request.id,
                DiagnosticCode::PermissionDenied,
                "this turn grants a different command or target",
            ));
        }
        if self.used.swap(true, Ordering::AcqRel) {
            return Err(command_diagnostic(
                &request.id,
                DiagnosticCode::Rejected,
                "the selected command was already dispatched",
            ));
        }
        (self.submit)(request)
    }
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    pub(crate) fn project_command_turn(&self, id: QualifiedId, target: NodeUuid) -> ProjectCommandTurn {
        let workers = ExtensionOperationWorkers::new(self);
        let project = self.inner.read_model.current_project_generation();
        let registry = self.extension_registry_ref();
        ProjectCommandTurn {
            id,
            target,
            submit: Box::new(move |request| submit(&workers, &registry, project, request)),
            used: AtomicBool::new(false),
        }
    }
}

fn submit<T: ProjectLifecycle>(
    workers: &ExtensionOperationWorkers<T>,
    registry: &Weak<arc_swap::ArcSwap<RegistrySnapshot>>,
    project: ProjectGeneration,
    request: GuestCommandRequest,
) -> ContractResult<Box<dyn PendingBehaviorService>> {
    (request.check)()?;
    let cancellation = ExtensionCommandCancellation::default();
    let check = {
        let cancellation = cancellation.clone();
        let registry = registry.clone();
        let id = request.id.clone();
        let caller = request.caller.clone();
        let owner = request.owner.clone();
        let check_frame = request.check;
        Arc::new(move || {
            check_frame()?;
            if cancellation.is_cancelled() {
                return Err(command_diagnostic(
                    &id,
                    DiagnosticCode::Cancelled,
                    "command caller stopped waiting",
                ));
            }
            let registry = registry
                .upgrade()
                .ok_or_else(|| command_diagnostic(&id, DiagnosticCode::Unavailable, "command registry is unavailable"))?
                .load_full();
            let (_, current) = registry.guest_command(&caller, &id)?;
            if !owner.same(&current) {
                return Err(command_diagnostic(
                    &id,
                    DiagnosticCode::StaleGeneration,
                    "command publisher changed",
                ));
            }
            Ok(())
        })
    };
    let command = request.command.operation(request.owner, request.target);
    let payload = serde_json::json!({"id": request.id, "target": request.target});
    let pending = workers
        .submit(
            Ok(command),
            request.id.to_string().len(),
            || ExtensionOperationGuard {
                project,
                owner: ExtensionOperationOwner::Guest {
                    check,
                    deadline: request.deadline,
                },
                intent: UiEditIntent::InvokeAppOperation {
                    namespace: "golden.extension-command".into(),
                    operation: "invoke".into(),
                    payload,
                },
            },
            move |_, outcome| {
                let ExtensionAppOperationReceipt::Ui(transaction) = outcome? else {
                    unreachable!("guest command produced a script receipt");
                };
                let decision = transaction
                    .acknowledgement
                    .result
                    .expect("committed command has a decision")
                    .value;
                #[derive(Deserialize)]
                struct ResultFields {
                    implementation: QualifiedId,
                    output: std::collections::BTreeMap<LocalId, ParamValue>,
                }
                let fields: ResultFields = serde_json::from_value(decision).expect("checked package command output");
                Ok(GuestCommandReceipt {
                    command: request.id,
                    origin: request.caller.identity().selection.package.clone(),
                    project_generation: WireCounter::new(transaction.project_generation.get()),
                    implementation: fields.implementation,
                    output: fields.output,
                })
            },
        )
        .map_err(application_error)?;
    Ok(Box::new(PendingCommand { pending, cancellation }))
}

struct PendingCommand {
    pending: mpsc::Receiver<Result<GuestCommandReceipt, ApplicationError>>,
    cancellation: ExtensionCommandCancellation,
}

impl PendingBehaviorService for PendingCommand {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        let result = match self.pending.recv_timeout(timeout) {
            Ok(result) => result.map_err(application_error),
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                "command worker stopped",
            ))),
        };
        Some(
            result
                .map(|receipt| serde_json::to_vec(&receipt).expect("serializable command receipt"))
                .map_err(|error| serde_json::to_vec(error.as_ref()).expect("serializable command diagnostic")),
        )
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        // A committed effect remains committed if either package retires before delivery.
        Ok(())
    }
}

impl Drop for PendingCommand {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

fn application_error(error: ApplicationError) -> Box<Diagnostic> {
    if let ApplicationError::Extension(error) = error {
        return error;
    }
    let code = match error.control_error().map(ControlError::kind) {
        Some(ControlErrorKind::Cancelled) => DiagnosticCode::Cancelled,
        Some(ControlErrorKind::Overloaded) => DiagnosticCode::Busy,
        Some(ControlErrorKind::Disconnected) => DiagnosticCode::Unavailable,
        None => DiagnosticCode::Rejected,
    };
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, error.to_string()))
}
