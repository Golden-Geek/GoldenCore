use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::extensions::{
    ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, FeatureBudget, LocalId,
    NATIVE_SERVICE_ENVELOPE_BYTES, PermissionKind, ResolutionPlan, ResolvedPackage, ServiceExecution, WireCounter,
    guest::{QuotaPermit, RequestQuota},
    native_helper::{
        NativeCompletion, NativeDelivery, NativeDirection, NativeOutcome, NativeRoute, NativeRouteKey, NativeRouteKind,
        NativeRouteSchemas, NativeSession, NativeSessionError, native_schema_digest,
    },
};

pub(super) const NATIVE_CONTROL_FRAMES: u16 = 8;

#[derive(Default)]
pub(crate) struct NativeRoutes {
    pub(super) schemas: Vec<NativeRouteSchemas>,
    pub(super) events: BTreeMap<NativeRouteKey, u32>,
    pub(super) required_frame_bytes: u32,
    pub(super) required_request_bytes: u32,
    pub(super) stream_scopes: BTreeSet<LocalId>,
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    pub(super) d3d11_scopes: BTreeSet<LocalId>,
}

impl NativeRoutes {
    pub(crate) fn prepare(plan: &ResolutionPlan, package: &ResolvedPackage) -> Self {
        let mut routes = Self {
            stream_scopes: package
                .grants
                .iter()
                .filter(|grant| grant.kind == PermissionKind::SharedStream)
                .map(|grant| grant.scope.clone())
                .collect(),
            ..Self::default()
        };
        #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
        for scope in &routes.stream_scopes {
            if [PermissionKind::Gpu, PermissionKind::ExternalHandle]
                .into_iter()
                .all(|kind| {
                    package
                        .grants
                        .iter()
                        .any(|grant| grant.kind == kind && &grant.scope == scope)
                })
            {
                routes.d3d11_scopes.insert(scope.clone());
            }
        }
        for service in &plan.services {
            if service.publisher != package.selection || service.descriptor.execution != ServiceExecution::NativeHelper
            {
                continue;
            }
            let key = &service.descriptor.key;
            for method in &service.descriptor.methods {
                routes.required_frame_bytes = routes.required_frame_bytes.max(
                    method.budget.max_input_bytes.max(method.budget.max_output_bytes) + NATIVE_SERVICE_ENVELOPE_BYTES,
                );
                routes.required_request_bytes = routes.required_request_bytes.max(
                    method.budget.max_input_bytes + method.budget.max_output_bytes + 2 * NATIVE_SERVICE_ENVELOPE_BYTES,
                );
                routes.schemas.push(NativeRouteSchemas {
                    key: NativeRouteKey {
                        contract: key.clone(),
                        member: method.id.clone(),
                        kind: NativeRouteKind::Service,
                        direction: NativeDirection::HostToHelper,
                    },
                    input: method.input.clone(),
                    output: Some(method.output.clone()),
                });
            }
            for event in &service.descriptor.events {
                if !package
                    .grants
                    .iter()
                    .any(|grant| grant.kind == PermissionKind::Event && grant.scope == event.scope)
                {
                    continue;
                }
                let route = NativeRouteKey {
                    contract: key.clone(),
                    member: event.id.clone(),
                    kind: NativeRouteKind::Event,
                    direction: NativeDirection::HelperToHost,
                };
                routes.events.insert(route.clone(), event.max_bytes);
                routes.required_frame_bytes = routes
                    .required_frame_bytes
                    .max(event.max_bytes + NATIVE_SERVICE_ENVELOPE_BYTES);
                routes.schemas.push(NativeRouteSchemas {
                    key: route,
                    input: event.payload.clone(),
                    output: None,
                });
            }
        }
        routes
    }

    pub(super) fn fingerprints(&self) -> ContractResult<Vec<NativeRoute>> {
        self.schemas
            .iter()
            .map(|route| {
                Ok(NativeRoute {
                    key: route.key.clone(),
                    schema_digest: native_schema_digest(&route.input, route.output.as_ref())?,
                })
            })
            .collect()
    }
}

type Permits = Arc<[QuotaPermit; 2]>;
type Reply = (ContractResult<Vec<u8>>, Permits);

struct NativeCall {
    caller: ExtensionLease,
    route: NativeRouteKey,
    input: Value,
    reply_bytes: u32,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
    reply: mpsc::Sender<Reply>,
    permits: Permits,
}

pub(crate) struct PendingNativeCall {
    reply: mpsc::Receiver<Reply>,
    cancelled: Arc<AtomicBool>,
}

impl PendingNativeCall {
    pub(crate) fn receive(&self, timeout: Duration) -> Option<ContractResult<Vec<u8>>> {
        match self.reply.recv_timeout(timeout) {
            Ok((result, _permits)) => Some(result),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Some(Err(issue(DiagnosticCode::Unavailable, "native service disconnected")))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        }
    }
}

impl Drop for PendingNativeCall {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

pub(super) struct NativeTraffic {
    calls: mpsc::SyncSender<NativeCall>,
    host_budget: Arc<RequestQuota>,
    event_limits: BTreeMap<NativeRouteKey, u32>,
    subscriptions: Arc<Mutex<Subscriptions>>,
}

#[derive(Default)]
struct Subscriptions {
    events: BTreeMap<NativeRouteKey, VecDeque<(WireCounter, Value)>>,
    completed: Vec<WireCounter>,
}

/// A bounded event subscription for one trusted local app consumer and publisher generation.
pub struct NativeEventSubscription {
    lease: ExtensionLease,
    route: NativeRouteKey,
    subscriptions: Arc<Mutex<Subscriptions>>,
}

impl NativeEventSubscription {
    /// Takes the next event from this generation, returning its transport credit.
    pub fn try_receive(&self) -> ContractResult<Option<Value>> {
        self.lease.check()?;
        let mut subscriptions = self.subscriptions.lock().expect("native subscriptions poisoned");
        let queue = subscriptions
            .events
            .get_mut(&self.route)
            .expect("registered subscription");
        let payload = queue.pop_front().map(|(receipt, payload)| {
            subscriptions.completed.push(receipt);
            payload
        });
        self.lease.check()?;
        Ok(payload)
    }
}

impl Drop for NativeEventSubscription {
    fn drop(&mut self) {
        let mut subscriptions = self.subscriptions.lock().expect("native subscriptions poisoned");
        if let Some(queue) = subscriptions.events.remove(&self.route) {
            subscriptions
                .completed
                .extend(queue.into_iter().map(|(receipt, _)| receipt));
        }
    }
}

impl NativeTraffic {
    pub(super) fn new(routes: &NativeRoutes, host_budget: Arc<RequestQuota>) -> (Self, OwnerTraffic) {
        let (calls, inbound) = mpsc::sync_channel(usize::from(NATIVE_CONTROL_FRAMES));
        let subscriptions = Arc::new(Mutex::new(Subscriptions::default()));
        (
            Self {
                calls,
                host_budget,
                event_limits: routes.events.clone(),
                subscriptions,
            },
            OwnerTraffic {
                inbound,
                sent: BTreeMap::new(),
            },
        )
    }

    pub(super) fn start_call(
        &self,
        lease: &ExtensionLease,
        caller: ExtensionLease,
        route: NativeRouteKey,
        input: Value,
        bytes: usize,
        budget: FeatureBudget,
        deadline: Instant,
    ) -> ContractResult<PendingNativeCall> {
        lease.check()?;
        let reply_bytes = budget.max_output_bytes + NATIVE_SERVICE_ENVELOPE_BYTES;
        let weight = bytes + reply_bytes as usize;
        let permits = Arc::new([lease.reserve_request(weight)?, self.host_budget.reserve(weight)?]);
        let (reply, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let call = NativeCall {
            caller,
            route,
            input,
            reply_bytes,
            deadline,
            cancelled: cancelled.clone(),
            reply,
            permits,
        };
        self.calls.try_send(call).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => issue(DiagnosticCode::Busy, "native service queue is full"),
            mpsc::TrySendError::Disconnected(_) => issue(DiagnosticCode::Unavailable, "native service is unavailable"),
        })?;
        Ok(PendingNativeCall {
            reply: result,
            cancelled,
        })
    }

    pub(super) fn subscribe(
        &self,
        lease: &ExtensionLease,
        route: NativeRouteKey,
    ) -> ContractResult<NativeEventSubscription> {
        lease.check()?;
        if !self.event_limits.contains_key(&route) {
            return Err(issue(
                DiagnosticCode::PermissionDenied,
                "native event route was not approved",
            ));
        }
        let mut subscriptions = self.subscriptions.lock().expect("native subscriptions poisoned");
        if subscriptions.events.contains_key(&route) {
            return Err(issue(
                DiagnosticCode::Busy,
                "native event already has a local subscriber",
            ));
        }
        subscriptions.events.insert(route.clone(), VecDeque::new());
        Ok(NativeEventSubscription {
            lease: lease.clone(),
            route,
            subscriptions: self.subscriptions.clone(),
        })
    }

    fn event(&self, receipt: WireCounter, route: NativeRouteKey, payload: Value) -> ContractResult<bool> {
        let limit = self
            .event_limits
            .get(&route)
            .ok_or_else(|| issue(DiagnosticCode::PermissionDenied, "native event route was not approved"))?;
        if serde_json::to_vec(&payload).expect("JSON payload").len() > *limit as usize {
            return Err(issue(
                DiagnosticCode::InvalidPayload,
                "native event exceeds its declared payload budget",
            ));
        }
        let mut subscriptions = self.subscriptions.lock().expect("native subscriptions poisoned");
        if let Some(queue) = subscriptions.events.get_mut(&route) {
            queue.push_back((receipt, payload));
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn discard_events(&self) {
        let mut subscriptions = self.subscriptions.lock().expect("native subscriptions poisoned");
        let Subscriptions { events, completed } = &mut *subscriptions;
        for queue in events.values_mut() {
            completed.extend(queue.drain(..).map(|(receipt, _)| receipt));
        }
    }
}

pub(super) struct OwnerTraffic {
    inbound: mpsc::Receiver<NativeCall>,
    // Keep host quota through terminal wire proof and, on disconnect, tree retirement.
    sent: BTreeMap<WireCounter, (NativeCall, bool)>,
}

impl OwnerTraffic {
    pub(super) fn advance(
        &mut self,
        traffic: &NativeTraffic,
        session: &mut NativeSession,
        clock: Instant,
        lease: &ExtensionLease,
    ) -> ContractResult<()> {
        let completed = std::mem::take(
            &mut traffic
                .subscriptions
                .lock()
                .expect("native subscriptions poisoned")
                .completed,
        );
        for receipt in completed {
            session.complete_event(receipt).map_err(protocol)?;
        }
        for (&id, (call, settled)) in &mut self.sent {
            if !*settled && (call.cancelled.load(Ordering::Acquire) || !call.caller.is_live()) {
                session.cancel_request(id).map_err(protocol)?;
                *settled = true;
            }
        }
        for delivery in session.expire(clock.elapsed()).map_err(protocol)? {
            self.deliver(traffic, session, delivery)?;
        }
        if session.is_retired() {
            return Ok(());
        }
        self.collect_completed(session);
        for _ in 0..NATIVE_CONTROL_FRAMES {
            let Ok(call) = self.inbound.try_recv() else {
                break;
            };
            if call.cancelled.load(Ordering::Acquire) {
                continue;
            }
            let remaining = call.deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
            let unavailable = !lease.is_live() || !call.caller.is_live();
            if remaining == 0 || unavailable {
                let code = if unavailable {
                    DiagnosticCode::Cancelled
                } else {
                    DiagnosticCode::Timeout
                };
                let _ = call.reply.send((
                    Err(issue(code, "native service request ended before dispatch")),
                    call.permits,
                ));
                continue;
            }
            // Move the input into the session to avoid retaining a second encoded payload.
            let mut call = call;
            let input = std::mem::take(&mut call.input);
            match session.send_request(&call.route, input, remaining, call.reply_bytes, clock.elapsed()) {
                Ok(id) => {
                    self.sent.insert(id, (call, false));
                }
                Err(error) => {
                    let code = if matches!(error, NativeSessionError::Busy) {
                        DiagnosticCode::Busy
                    } else {
                        DiagnosticCode::Rejected
                    };
                    let _ = call.reply.send((Err(issue(code, error.to_string())), call.permits));
                }
            }
        }
        Ok(())
    }

    pub(super) fn collect_completed(&mut self, session: &NativeSession) {
        self.sent.retain(|id, _| session.request_pending(*id));
    }

    pub(super) fn deliver(
        &mut self,
        traffic: &NativeTraffic,
        session: &mut NativeSession,
        delivery: NativeDelivery,
    ) -> ContractResult<()> {
        match delivery {
            NativeDelivery::Completion { id, outcome } => self.reply(id, completion(outcome)),
            NativeDelivery::Event {
                receipt,
                route,
                payload,
            } => {
                if !traffic.event(receipt, route, payload)? {
                    session.complete_event(receipt).map_err(protocol)?;
                }
            }
            NativeDelivery::PeerShutdown { cancelled_outbound } => {
                self.cancelled(cancelled_outbound.into_iter().map(|id| NativeDelivery::Completion {
                    id,
                    outcome: NativeCompletion::Cancelled,
                }));
            }
            NativeDelivery::Request { .. } | NativeDelivery::CancelRequest { .. } => {
                return Err(issue(
                    DiagnosticCode::Rejected,
                    "unexpected helper-initiated service request",
                ));
            }
            NativeDelivery::Stream(_) => {
                return Err(issue(
                    DiagnosticCode::Rejected,
                    "unexpected stream signal on a native service route",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn cancelled(&mut self, deliveries: impl IntoIterator<Item = NativeDelivery>) {
        for delivery in deliveries {
            if let NativeDelivery::Completion { id, outcome } = delivery {
                self.reply(id, completion(outcome));
            }
        }
    }

    fn reply(&mut self, id: WireCounter, result: ContractResult<Vec<u8>>) {
        if let Some((call, settled)) = self.sent.get_mut(&id)
            && !*settled
        {
            *settled = true;
            let _ = call.reply.send((result, call.permits.clone()));
        }
    }
}

fn completion(outcome: NativeCompletion) -> ContractResult<Vec<u8>> {
    match outcome {
        NativeCompletion::Response(NativeOutcome::Ok { output }) => {
            Ok(serde_json::to_vec(&output).expect("JSON reply"))
        }
        NativeCompletion::Response(NativeOutcome::Failed { code, message }) => Err(issue(code, message)),
        NativeCompletion::Cancelled | NativeCompletion::Response(NativeOutcome::Cancelled {}) => {
            Err(issue(DiagnosticCode::Cancelled, "native service request was cancelled"))
        }
        NativeCompletion::Deadline => Err(issue(DiagnosticCode::Timeout, "native service deadline elapsed")),
    }
}

fn issue(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}

fn protocol(error: NativeSessionError) -> Box<Diagnostic> {
    issue(DiagnosticCode::Rejected, error.to_string())
}
