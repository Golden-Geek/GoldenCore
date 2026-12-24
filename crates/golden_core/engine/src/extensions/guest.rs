use std::{
    collections::BTreeSet,
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};

use golden_io::{
    BoundedWorker, PendingSendError, RetirementPool, WorkerLimits, WorkerReceive, WorkerStartError, WorkerWake,
};
use golden_script::{BehaviorError, BehaviorServiceHost, QuickJsBehavior};

use super::{
    ContractResult, Contribution, Diagnostic, DiagnosticCode, DiagnosticPhase, ExecutionClass, FeatureBudget,
    resolve_bundle_source, service::ServiceWatch,
};

const PREPARATION_DEADLINE: Duration = Duration::from_secs(5);
const REQUEST_DEADLINE: Duration = Duration::from_secs(2);
const PACKAGE_REQUESTS: usize = 64;
const PACKAGE_BYTES: usize = 2 * 1024 * 1024;
const HOST_REQUESTS: usize = 512;
const HOST_BYTES: usize = 16 * 1024 * 1024;
const MAX_RUNTIMES: usize = 16;

pub(super) fn request_deadline(budget: FeatureBudget) -> Instant {
    Instant::now() + Duration::from_millis(u64::from(budget.timeout_ms)).min(REQUEST_DEADLINE)
}

pub(crate) struct GuestHost {
    workers: RetirementPool,
    requests: Arc<RequestQuota>,
    #[cfg(feature = "wasm-extensions")]
    wasm: Mutex<Option<golden_wasm::WasmRuntime>>,
    #[cfg(test)]
    pub(crate) before_reply: Arc<Mutex<Option<GuestReplyHook>>>,
}

#[cfg(test)]
pub(crate) type GuestReplyHook = Arc<dyn Fn(&str) + Send + Sync>;

impl Default for GuestHost {
    fn default() -> Self {
        Self {
            workers: RetirementPool::new(NonZeroUsize::new(MAX_RUNTIMES).unwrap()),
            requests: Arc::new(RequestQuota::new(HOST_REQUESTS, HOST_BYTES)),
            #[cfg(feature = "wasm-extensions")]
            wasm: Mutex::new(None),
            #[cfg(test)]
            before_reply: Default::default(),
        }
    }
}

impl GuestHost {
    #[cfg(test)]
    pub(crate) fn worker_pool(&self) -> &RetirementPool {
        &self.workers
    }

    #[cfg(test)]
    pub(crate) fn admitted_requests(&self) -> (usize, usize) {
        *self.requests.admitted.lock().unwrap()
    }

    pub(crate) fn host_request_budget(&self) -> Arc<RequestQuota> {
        self.requests.clone()
    }

    pub(crate) fn reserve_request(&self, bytes: usize) -> ContractResult<QuotaPermit> {
        self.requests.reserve(bytes)
    }

    #[cfg(feature = "wasm-extensions")]
    pub(crate) fn compile_wasm(&self, bytes: &[u8]) -> ContractResult<golden_wasm::CompiledWasm> {
        let mut engine = self.wasm.lock().expect("Wasm runtime poisoned");
        if engine.is_none() {
            *engine =
                Some(golden_wasm::WasmRuntime::new().map_err(|error| wasm_error(DiagnosticPhase::Prepare, error))?);
        }
        engine
            .as_ref()
            .expect("prepared Wasm runtime")
            .compile(bytes)
            .map_err(|error| wasm_error(DiagnosticPhase::Prepare, error))
    }
}

pub(crate) struct RequestQuota {
    admitted: Mutex<(usize, usize)>,
    items: usize,
    bytes: usize,
}

impl RequestQuota {
    pub(crate) fn new(items: usize, bytes: usize) -> Self {
        Self {
            admitted: Mutex::new((0, 0)),
            items,
            bytes,
        }
    }

    pub(crate) fn package() -> Arc<Self> {
        Arc::new(Self::new(PACKAGE_REQUESTS, PACKAGE_BYTES))
    }

    pub(crate) fn reserve(self: &Arc<Self>, weight: usize) -> ContractResult<QuotaPermit> {
        let mut admitted = self.admitted.lock().expect("guest quota poisoned");
        if admitted.0 >= self.items || weight > self.bytes - admitted.1 {
            return Err(invoke_error(
                DiagnosticCode::Busy,
                "extension request capacity exhausted",
            ));
        }
        admitted.0 += 1;
        admitted.1 += weight;
        Ok(QuotaPermit {
            quota: self.clone(),
            weight,
        })
    }
}

pub(crate) struct QuotaPermit {
    quota: Arc<RequestQuota>,
    weight: usize,
}

impl Drop for QuotaPermit {
    fn drop(&mut self) {
        let mut admitted = self.quota.admitted.lock().expect("guest quota poisoned");
        admitted.0 -= 1;
        admitted.1 -= self.weight;
    }
}

type Reply = (ContractResult<Vec<u8>>, [QuotaPermit; 2]);

pub(crate) struct GuestScript {
    pub composites: BTreeSet<String>,
    pub source: Vec<u8>,
    pub source_map: Option<Vec<u8>>,
    pub handlers: BTreeSet<String>,
    pub services: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct GuestProgram {
    pub script: Option<GuestScript>,
    #[cfg(feature = "wasm-extensions")]
    pub wasm: std::collections::BTreeMap<super::LocalId, golden_wasm::CompiledWasm>,
}

enum GuestHandler {
    Script(String),
    #[cfg(feature = "wasm-extensions")]
    Wasm(super::LocalId),
}

struct Invocation {
    terminal: Arc<AtomicBool>,
    handler: GuestHandler,
    input: Vec<u8>,
    maximum_output: usize,
    deadline: Instant,
    service: Option<Arc<dyn BehaviorServiceHost>>,
    admission: Option<AdmissionCheck>,
    reply: SyncSender<Reply>,
    permits: [QuotaPermit; 2],
}

type AdmissionCheck = Arc<dyn DecisionAdmission>;

pub(super) trait DecisionAdmission: Send + Sync {
    fn admit(&self) -> ContractResult<()>;
    fn children(self: Arc<Self>) -> Arc<dyn BehaviorServiceHost>;
    fn fault(&self, error: &Diagnostic);
}

pub(crate) struct PendingGuestCall {
    terminal: Arc<AtomicBool>,
    result: Receiver<Reply>,
    deadline: Instant,
}

impl PendingGuestCall {
    pub(super) fn caused_fault(&self) -> bool {
        self.terminal.load(Ordering::Acquire)
    }

    pub(crate) fn receive(&self, timeout: Duration) -> Option<ContractResult<Vec<u8>>> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Some(Err(invoke_error(
                DiagnosticCode::Timeout,
                "extension request deadline elapsed",
            )));
        }
        match self.result.recv_timeout(timeout.min(remaining)) {
            Ok((output, _permits)) => Some(output),
            Err(RecvTimeoutError::Disconnected) => Some(Err(invoke_error(
                DiagnosticCode::Unavailable,
                "extension worker stopped",
            ))),
            Err(RecvTimeoutError::Timeout) if Instant::now() >= self.deadline => Some(Err(invoke_error(
                DiagnosticCode::Timeout,
                "extension request deadline elapsed",
            ))),
            Err(RecvTimeoutError::Timeout) => None,
        }
    }
}

pub(crate) struct GuestWorker {
    worker: BoundedWorker<Invocation, ()>,
    host_requests: Arc<RequestQuota>,
    requests: Arc<RequestQuota>,
    availability: Arc<AvailabilityInbox>,
    fault: Arc<Mutex<Option<Diagnostic>>>,
}

#[derive(Default)]
struct AvailabilityInbox {
    watch: Mutex<Option<ServiceWatch>>,
    refresh: AtomicBool,
}

impl AvailabilityInbox {
    fn watch(&self) -> Option<ServiceWatch> {
        self.watch.lock().expect("service watch mutex poisoned").clone()
    }

    fn worker_stopped(&self, issue: &Diagnostic) {
        if let Some(watch) = self.watch() {
            watch.worker_stopped(issue);
        }
    }
}

impl GuestWorker {
    pub(crate) fn prepare(host: &GuestHost, program: GuestProgram) -> ContractResult<Self> {
        let (ready, readiness) = mpsc::sync_channel(1);
        let availability = Arc::new(AvailabilityInbox::default());
        let inbox = availability.clone();
        let fault = Arc::new(Mutex::new(None));
        let runtime_fault = fault.clone();
        #[cfg(test)]
        let before_reply = host.before_reply.clone();
        let worker = BoundedWorker::<Invocation, ()>::spawn(
            "golden-extension-behavior",
            &host.workers,
            WorkerLimits {
                command_items: PACKAGE_REQUESTS,
                command_weight: PACKAGE_BYTES,
                event_items: 1,
                event_weight: 1,
            },
            move |worker| {
                let (behavior, source_map) = match program.script {
                    Some(GuestScript {
                        composites,
                        source,
                        source_map,
                        handlers,
                        services,
                    }) => {
                        match QuickJsBehavior::activate_with_composites(
                            &source,
                            handlers,
                            composites,
                            services,
                            worker.cancellation().clone(),
                        ) {
                            Ok(behavior) => (Some(behavior), source_map),
                            Err(error) => {
                                let _ = ready.send(Err(guest_error(
                                    DiagnosticPhase::Prepare,
                                    error,
                                    source_map.as_deref(),
                                )));
                                return;
                            }
                        }
                    }
                    None => (None, None),
                };
                if ready.send(Ok(())).is_err() {
                    return;
                }
                let mut last_availability = None;
                loop {
                    let wake = worker.wake_checkpoint();
                    let queued = worker.receive_until(Instant::now());
                    if matches!(queued, WorkerReceive::Disconnected) {
                        return;
                    }
                    if inbox.refresh.swap(false, Ordering::AcqRel)
                        && let Some(behavior) = &behavior
                        && let Some(watch) = inbox.watch()
                        && let Some(snapshot) = watch.snapshot()
                    {
                        let notify = (|| {
                            if last_availability.as_ref().map(|(services, _)| services) != Some(&snapshot.0) {
                                let input = serde_json::to_vec(&snapshot.0).expect("serializable service availability");
                                behavior.notify_service_availability(&input)?;
                            }
                            if last_availability.as_ref().map(|(_, commands)| commands) != Some(&snapshot.1) {
                                let input = serde_json::to_vec(&snapshot.1).expect("serializable command availability");
                                behavior.notify_command_availability(&input)?;
                            }
                            Ok(())
                        })();
                        if let Err(error) = notify {
                            let diagnostic = guest_error(DiagnosticPhase::Invoke, error, source_map.as_deref());
                            if diagnostic.code != DiagnosticCode::Cancelled {
                                *runtime_fault.lock().expect("guest fault poisoned") = Some((*diagnostic).clone());
                            }
                            worker.close_command_admission();
                            inbox.worker_stopped(&diagnostic);
                            return;
                        }
                        last_availability = Some(snapshot);
                    }
                    let call = match queued {
                        WorkerReceive::Command(call) => call,
                        WorkerReceive::Disconnected => return,
                        WorkerReceive::Deadline => {
                            if worker.wait_until(wake, Instant::now() + Duration::from_secs(60))
                                == WorkerWake::Disconnected
                            {
                                return;
                            }
                            continue;
                        }
                    };
                    let remaining = call.deadline.saturating_duration_since(Instant::now());
                    let Invocation {
                        terminal,
                        handler,
                        input,
                        maximum_output,
                        service,
                        admission,
                        deadline,
                        reply,
                        permits,
                        ..
                    } = call;
                    if remaining.is_zero() {
                        let _ = reply.send((
                            Err(invoke_error(
                                DiagnosticCode::Timeout,
                                "extension request deadline elapsed in the queue",
                            )),
                            permits,
                        ));
                        continue;
                    }
                    if let Some(check) = &admission
                        && let Err(error) = check.admit()
                    {
                        let _ = reply.send((Err(error), permits));
                        continue;
                    }
                    let handler = match handler {
                        GuestHandler::Script(handler) => handler,
                        #[cfg(feature = "wasm-extensions")]
                        GuestHandler::Wasm(id) => {
                            let result = program
                                .wasm
                                .get(&id)
                                .ok_or_else(|| {
                                    invoke_error(DiagnosticCode::Unavailable, "prepared Wasm module is unavailable")
                                })
                                .and_then(|module| {
                                    module
                                        .run(&input, maximum_output, deadline, worker.cancellation())
                                        .map_err(|error| wasm_error(DiagnosticPhase::Invoke, error))
                                });
                            let _ = reply.send((result, permits));
                            continue;
                        }
                    };
                    let Some(behavior) = &behavior else {
                        let _ = reply.send((
                            Err(invoke_error(
                                DiagnosticCode::Unavailable,
                                "extension behavior is unavailable",
                            )),
                            permits,
                        ));
                        continue;
                    };
                    let result = if let Some(service) = service {
                        let result =
                            behavior.invoke_service(&handler, &input, maximum_output, deadline, service.clone());
                        // A rejected child promise is a routing error, not a VM
                        // fault. Preserve the authoritative diagnostic and path.
                        if let Some(bytes) = service.child_error()
                            && (service.is_composite()
                                || matches!(
                                    result,
                                    Err(BehaviorError::GuestFault | BehaviorError::GuestException { .. })
                                ))
                            && let Ok(issue) = serde_json::from_slice::<Diagnostic>(&bytes)
                        {
                            let _ = reply.send((Err(Box::new(issue)), permits));
                            continue;
                        }
                        result
                    } else {
                        behavior.invoke(&handler, &input, maximum_output, remaining)
                    };
                    #[cfg(test)]
                    {
                        let hook = before_reply.lock().unwrap().clone();
                        if let Some(hook) = hook {
                            hook(&handler);
                        }
                    }
                    let faulted = matches!(
                        result,
                        Err(BehaviorError::Timeout
                            | BehaviorError::GuestFault
                            | BehaviorError::GuestException { .. }
                            | BehaviorError::Cancelled)
                    );
                    let result =
                        result.map_err(|error| guest_error(DiagnosticPhase::Invoke, error, source_map.as_deref()));
                    if faulted && let Err(diagnostic) = &result {
                        if diagnostic.code != DiagnosticCode::Cancelled {
                            // Preserve the causal route before quarantine publishes
                            // a new registry and invalidates the caller's snapshot.
                            if let Some(check) = &admission {
                                check.fault(diagnostic);
                            }
                            terminal.store(true, Ordering::Release);
                            *runtime_fault.lock().expect("guest fault poisoned") = Some((**diagnostic).clone());
                        }
                        worker.close_command_admission();
                        inbox.worker_stopped(diagnostic);
                    }
                    let _ = reply.send((result, permits));
                    if faulted {
                        return;
                    }
                }
            },
        )
        .map_err(|error| {
            Box::new(Diagnostic::new(
                DiagnosticPhase::Prepare,
                if matches!(error, WorkerStartError::Capacity(_)) {
                    DiagnosticCode::Deferred
                } else {
                    DiagnosticCode::Unavailable
                },
                error.to_string(),
            ))
        })?;
        match readiness.recv_timeout(PREPARATION_DEADLINE) {
            Ok(result) => result?,
            Err(error) => {
                return Err(Box::new(Diagnostic::new(
                    DiagnosticPhase::Prepare,
                    if error == RecvTimeoutError::Timeout {
                        DiagnosticCode::Timeout
                    } else {
                        DiagnosticCode::GuestFault
                    },
                    "extension behavior did not finish preparing",
                )));
            }
        }
        Ok(Self {
            worker,
            host_requests: host.requests.clone(),
            requests: RequestQuota::package(),
            availability,
            fault,
        })
    }

    pub(crate) fn fault(&self) -> Option<Diagnostic> {
        self.fault.lock().expect("guest fault poisoned").clone()
    }

    pub(crate) fn request_budget(&self) -> Arc<RequestQuota> {
        self.requests.clone()
    }

    pub(crate) fn is_live(&self) -> bool {
        self.worker.is_accepting_commands()
    }

    pub(crate) fn cancel(&self) {
        self.worker.cancel();
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.worker.is_finished()
    }

    pub(crate) fn wait_for_retirement(&self, timeout: Duration) -> bool {
        self.worker.wait_for_exit(timeout)
    }

    pub(super) fn watch_services(&self, watch: ServiceWatch) {
        self.availability
            .watch
            .lock()
            .expect("service watch mutex poisoned")
            .get_or_insert(watch);
        self.refresh_service_availability();
    }

    pub(crate) fn refresh_service_availability(&self) {
        self.availability.refresh.store(true, Ordering::Release);
        self.worker.wake_notifier().notify();
    }

    pub(super) fn invoke_before(
        &self,
        binding: &Contribution,
        input: Vec<u8>,
        budget: FeatureBudget,
        deadline: Instant,
    ) -> ContractResult<Vec<u8>> {
        let call = self.start_decision(binding, input, budget, deadline, None)?;
        loop {
            if let Some(result) = call.receive(deadline.saturating_duration_since(Instant::now())) {
                return result;
            }
        }
    }

    pub(super) fn start_decision(
        &self,
        binding: &Contribution,
        input: Vec<u8>,
        budget: FeatureBudget,
        deadline: Instant,
        admission: Option<AdmissionCheck>,
    ) -> ContractResult<PendingGuestCall> {
        let context = if binding.children.is_empty() {
            None
        } else {
            Some(
                admission
                    .clone()
                    .ok_or_else(|| {
                        invoke_error(
                            DiagnosticCode::Unsupported,
                            "composite decisions require a service caller",
                        )
                    })?
                    .children(),
            )
        };
        let handler = match binding.execution_class() {
            #[cfg(feature = "wasm-extensions")]
            Some(ExecutionClass::Wasm) => GuestHandler::Wasm(binding.id.clone()),
            Some(ExecutionClass::QuickJs) => {
                GuestHandler::Script(binding.handler.as_ref().expect("prepared script handler").to_string())
            }
            _ => {
                return Err(invoke_error(
                    DiagnosticCode::Unsupported,
                    "unsupported guest decision class",
                ));
            }
        };
        self.start(handler, input, budget, deadline, context, admission)
    }

    pub(crate) fn start_service(
        &self,
        handler: &str,
        input: Vec<u8>,
        budget: FeatureBudget,
        deadline: Instant,
        service: Arc<dyn BehaviorServiceHost>,
    ) -> ContractResult<PendingGuestCall> {
        self.start(
            GuestHandler::Script(handler.to_owned()),
            input,
            budget,
            deadline,
            Some(service),
            None,
        )
    }

    fn start(
        &self,
        handler: GuestHandler,
        input: Vec<u8>,
        budget: FeatureBudget,
        deadline: Instant,
        service: Option<Arc<dyn BehaviorServiceHost>>,
        admission: Option<AdmissionCheck>,
    ) -> ContractResult<PendingGuestCall> {
        let maximum_output = budget.max_output_bytes as usize;
        let weight = input.len() + maximum_output;
        let permits = [self.host_requests.reserve(weight)?, self.requests.reserve(weight)?];
        let (reply, result) = mpsc::sync_channel(1);
        let terminal = Arc::new(AtomicBool::new(false));
        self.worker
            .send_weighted(
                Invocation {
                    terminal: terminal.clone(),
                    handler,
                    input,
                    maximum_output,
                    deadline,
                    service,
                    admission,
                    reply,
                    permits,
                },
                weight,
            )
            .map_err(|error| match error {
                PendingSendError::Full(_) => invoke_error(DiagnosticCode::Busy, "extension request capacity exhausted"),
                PendingSendError::Disconnected(_) => {
                    invoke_error(DiagnosticCode::Unavailable, "extension behavior is unavailable")
                }
            })?;
        Ok(PendingGuestCall {
            result,
            deadline,
            terminal,
        })
    }
}

#[cfg(feature = "wasm-extensions")]
fn wasm_error(phase: DiagnosticPhase, error: golden_wasm::WasmError) -> Box<Diagnostic> {
    use golden_wasm::WasmError::*;
    let code = match error {
        Unavailable(_) => DiagnosticCode::Unavailable,
        CacheFull => DiagnosticCode::Deferred,
        InvalidModule(_) | ModuleTooLarge => DiagnosticCode::InvalidPackage,
        InvalidSpan | InputTooLarge | OutputTooLarge => DiagnosticCode::InvalidPayload,
        TimedOut | FuelExhausted => DiagnosticCode::Timeout,
        Cancelled => DiagnosticCode::Cancelled,
        GuestTrap => DiagnosticCode::GuestFault,
    };
    Box::new(Diagnostic::new(phase, code, error.to_string()))
}

fn guest_error(phase: DiagnosticPhase, error: BehaviorError, source_map: Option<&[u8]>) -> Box<Diagnostic> {
    let source = match error {
        BehaviorError::GuestException { line, column } => {
            source_map.and_then(|map| resolve_bundle_source(map, line, column))
        }
        _ => None,
    };
    let (code, message) = match error {
        BehaviorError::Bindings(message) => (DiagnosticCode::InvalidPackage, message),
        BehaviorError::InvalidResult => (
            DiagnosticCode::InvalidPayload,
            "extension returned an invalid or oversized JSON result".into(),
        ),
        BehaviorError::Timeout => (
            DiagnosticCode::Timeout,
            "extension exceeded its JavaScript execution budget".into(),
        ),
        BehaviorError::Cancelled => (DiagnosticCode::Cancelled, "extension behavior was cancelled".into()),
        BehaviorError::RequestCancelled => (
            DiagnosticCode::Cancelled,
            "extension caller cancelled the request".into(),
        ),
        BehaviorError::RequestTimeout => (DiagnosticCode::Timeout, "extension request deadline elapsed".into()),
        BehaviorError::GuestFault | BehaviorError::GuestException { .. } => (
            DiagnosticCode::GuestFault,
            "extension behavior could not complete its JavaScript turn".into(),
        ),
    };
    let mut diagnostic = Diagnostic::new(phase, code, message);
    if source.is_some() {
        diagnostic.details.source = source;
        diagnostic.details.recovery = Some("Correct the extension source and reload the package.".into());
    }
    Box::new(diagnostic)
}

fn invoke_error(code: DiagnosticCode, message: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}
