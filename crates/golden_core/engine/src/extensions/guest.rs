use std::{
    collections::BTreeSet,
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};

use golden_io::{BoundedWorker, PendingSendError, RetirementPool, WorkerLimits, WorkerStartError};
use golden_script::{BehaviorError, QuickJsBehavior};

use super::{ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, FeatureBudget};

const PREPARATION_DEADLINE: Duration = Duration::from_secs(5);
const REQUEST_DEADLINE: Duration = Duration::from_secs(2);
const PACKAGE_REQUESTS: usize = 64;
const PACKAGE_BYTES: usize = 2 * 1024 * 1024;
const HOST_REQUESTS: usize = 512;
const HOST_BYTES: usize = 16 * 1024 * 1024;
const MAX_RUNTIMES: usize = 16;

pub(crate) struct GuestHost {
    workers: RetirementPool,
    requests: Arc<RequestQuota>,
}

impl Default for GuestHost {
    fn default() -> Self {
        Self {
            workers: RetirementPool::new(NonZeroUsize::new(MAX_RUNTIMES).unwrap()),
            requests: Arc::new(RequestQuota::new(HOST_REQUESTS, HOST_BYTES)),
        }
    }
}

impl GuestHost {
    pub(crate) fn reserve_request(&self, bytes: usize) -> ContractResult<QuotaPermit> {
        self.requests.reserve(bytes)
    }
}

pub(crate) struct RequestQuota {
    admitted: Mutex<(usize, usize)>,
    items: usize,
    bytes: usize,
}

impl RequestQuota {
    fn new(items: usize, bytes: usize) -> Self {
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

struct Invocation {
    handler: String,
    input: Vec<u8>,
    maximum_output: usize,
    deadline: Instant,
    service: bool,
    reply: SyncSender<Reply>,
    permits: [QuotaPermit; 2],
}

pub(crate) struct GuestWorker {
    worker: BoundedWorker<Invocation, ()>,
    host_requests: Arc<RequestQuota>,
    requests: Arc<RequestQuota>,
}

impl GuestWorker {
    pub(crate) fn prepare(
        host: &GuestHost,
        source: Vec<u8>,
        handlers: BTreeSet<String>,
        services: BTreeSet<String>,
    ) -> ContractResult<Self> {
        let (ready, readiness) = mpsc::sync_channel(1);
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
                let behavior =
                    QuickJsBehavior::activate_with_services(&source, handlers, services, worker.cancellation().clone());
                drop(source);
                let behavior = match behavior {
                    Ok(behavior) if ready.send(Ok(())).is_ok() => behavior,
                    Ok(_) => return,
                    Err(error) => {
                        let _ = ready.send(Err(guest_error(DiagnosticPhase::Prepare, error)));
                        return;
                    }
                };
                while let Some(call) = worker.receive() {
                    let remaining = call.deadline.saturating_duration_since(Instant::now());
                    let Invocation {
                        handler,
                        input,
                        maximum_output,
                        service,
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
                    let result = if service {
                        behavior.invoke_service(&handler, &input, maximum_output, remaining)
                    } else {
                        behavior.invoke(&handler, &input, maximum_output, remaining)
                    };
                    let faulted = matches!(
                        result,
                        Err(BehaviorError::Timeout | BehaviorError::GuestFault | BehaviorError::Cancelled)
                    );
                    if faulted {
                        worker.close_command_admission();
                    }
                    let _ = reply.send((
                        result.map_err(|error| guest_error(DiagnosticPhase::Invoke, error)),
                        permits,
                    ));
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
        })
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

    pub(crate) fn invoke(&self, handler: &str, input: Vec<u8>, budget: FeatureBudget) -> ContractResult<Vec<u8>> {
        self.invoke_bound(handler, input, budget, false)
    }

    pub(crate) fn invoke_service(
        &self,
        handler: &str,
        input: Vec<u8>,
        budget: FeatureBudget,
    ) -> ContractResult<Vec<u8>> {
        self.invoke_bound(handler, input, budget, true)
    }

    fn invoke_bound(
        &self,
        handler: &str,
        input: Vec<u8>,
        budget: FeatureBudget,
        service: bool,
    ) -> ContractResult<Vec<u8>> {
        let timeout = Duration::from_millis(u64::from(budget.timeout_ms)).min(REQUEST_DEADLINE);
        let deadline = Instant::now() + timeout;
        let maximum_output = budget.max_output_bytes as usize;
        let weight = input.len() + maximum_output;
        let permits = [self.host_requests.reserve(weight)?, self.requests.reserve(weight)?];
        let (reply, result) = mpsc::sync_channel(1);
        self.worker
            .send_weighted(
                Invocation {
                    handler: handler.to_owned(),
                    input,
                    maximum_output,
                    deadline,
                    service,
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
        match result.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((output, _permits)) => output,
            Err(RecvTimeoutError::Timeout) => Err(invoke_error(
                DiagnosticCode::Timeout,
                "extension request deadline elapsed",
            )),
            Err(RecvTimeoutError::Disconnected) => {
                Err(invoke_error(DiagnosticCode::Unavailable, "extension worker stopped"))
            }
        }
    }
}

fn guest_error(phase: DiagnosticPhase, error: BehaviorError) -> Box<Diagnostic> {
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
        BehaviorError::GuestFault => (
            DiagnosticCode::GuestFault,
            "extension behavior could not complete its JavaScript turn".into(),
        ),
    };
    Box::new(Diagnostic::new(phase, code, message))
}

fn invoke_error(code: DiagnosticCode, message: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}
