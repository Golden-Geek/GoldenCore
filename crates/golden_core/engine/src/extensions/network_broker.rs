use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, ready},
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_script::{BehaviorServiceReply, PendingBehaviorService};
use reqwest::{
    Certificate, Client, Method, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header, redirect, retry,
};
use serde::{Deserialize, Serialize};
use tokio::{sync::mpsc as async_mpsc, task::JoinSet};

use super::{
    ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, LocalId, PackageSelection,
    guest::{QuotaPermit, RequestQuota},
};

const MAX_BINDINGS: usize = 512;
const MAX_URL_BYTES: usize = 2048;
const MAX_SCOPES: usize = 16;
const MAX_OPEN: usize = 4;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_ENCODED: usize = MAX_BODY_BYTES.div_ceil(3) * 4;
const MAX_WIRE: usize = MAX_ENCODED + 512;
const MAX_REQUESTS: usize = 16;
const CANCEL_POLL: Duration = Duration::from_millis(5);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(700);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// The single method approved for a bound HTTP endpoint.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HttpMethod {
    /// Fetch the selected resource without a request body.
    Get,
    /// Submit bytes to the selected resource with the local-resource service effect.
    Post,
}

/// One URL, peer address and method selected by the trusted local application.
pub struct HttpEndpoint {
    url: Url,
    peer: SocketAddr,
    method: HttpMethod,
    client: Client,
}

impl HttpEndpoint {
    /// Prepare a fixed HTTP(S) route. The host resolves or selects the address
    /// before binding it. HTTPS uses certificate verification for the URL's host.
    pub fn new(url: &str, peer: SocketAddr, method: HttpMethod) -> ContractResult<Self> {
        Self::prepare(url, peer, method, None)
    }

    /// Trust a local service's additional DER-encoded CA for this endpoint only.
    /// Normal HTTPS hostname verification still applies.
    pub fn with_local_ca(
        url: &str,
        peer: SocketAddr,
        method: HttpMethod,
        certificate_der: &[u8],
    ) -> ContractResult<Self> {
        if certificate_der.len() > MAX_BODY_BYTES {
            return Err(fault(
                DiagnosticCode::Rejected,
                "network endpoint certificate is too large",
            ));
        }
        let ca = Certificate::from_der(certificate_der)
            .map_err(|_| fault(DiagnosticCode::Rejected, "network endpoint certificate is invalid"))?;
        Self::prepare(url, peer, method, Some(ca))
    }

    fn prepare(url: &str, peer: SocketAddr, method: HttpMethod, ca: Option<Certificate>) -> ContractResult<Self> {
        let invalid = || {
            fault(
                DiagnosticCode::Rejected,
                "expected an HTTP(S) URL with a matching fixed network address",
            )
        };
        if url.len() > MAX_URL_BYTES || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(invalid());
        }
        let url = Url::parse(url).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.port_or_known_default() != Some(peer.port())
            || peer.port() == 0
            || peer.ip().is_unspecified()
            || (ca.is_some() && url.scheme() != "https")
        {
            return Err(invalid());
        }
        let host = url.host_str().ok_or_else(invalid)?;
        let literal = host.trim_matches(['[', ']']).parse::<IpAddr>();
        if literal.is_ok_and(|ip| ip != peer.ip()) {
            return Err(invalid());
        }
        let mut builder = Client::builder()
            .tls_backend_rustls()
            .dns_resolver(Arc::new(FixedPeer {
                host: host.into(),
                peer,
            }))
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            .retry(retry::never())
            .no_brotli()
            .no_gzip()
            .no_deflate()
            .no_zstd()
            .http1_only()
            .pool_max_idle_per_host(0)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT);
        if let Some(ca) = ca {
            builder = builder.tls_certs_merge([ca]);
        }
        let client = builder.build().map_err(|_| {
            fault(
                DiagnosticCode::Unavailable,
                "could not prepare network endpoint transport",
            )
        })?;
        Ok(Self {
            url,
            peer,
            method,
            client,
        })
    }

    async fn request(&self, bytes: Vec<u8>) -> ContractResult<Vec<u8>> {
        let mut request = self
            .client
            .request(
                match self.method {
                    HttpMethod::Get => Method::GET,
                    HttpMethod::Post => Method::POST,
                },
                self.url.clone(),
            )
            .header(header::CONNECTION, "close");
        if self.method == HttpMethod::Post {
            request = request
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(bytes);
        }
        let mut response = request.send().await.map_err(transport_error)?;
        if response.remote_addr() != Some(self.peer) {
            return Err(fault(
                DiagnosticCode::Rejected,
                "network response came from a different peer",
            ));
        }
        let status = response.status().as_u16();
        if response
            .content_length()
            .is_some_and(|length| length > MAX_BODY_BYTES as u64)
        {
            return Err(response_limit());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if chunk.len() > MAX_BODY_BYTES - body.len() {
                return Err(response_limit());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(json(HttpResponse {
            status,
            body: STANDARD.encode(body),
        }))
    }
}

struct FixedPeer {
    host: String,
    peer: SocketAddr,
}

impl Resolve for FixedPeer {
    fn resolve(&self, name: Name) -> Resolving {
        if name.as_str() != self.host {
            return Box::pin(ready(Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "network endpoint host changed",
            )
            .into())));
        }
        let addrs: Addrs = Box::new(std::iter::once(self.peer));
        Box::pin(ready(Ok(addrs)))
    }
}

struct Binding {
    endpoint: HttpEndpoint,
    live: AtomicBool,
}

impl Binding {
    fn check(&self) -> ContractResult<()> {
        self.live.load(Ordering::Acquire).then_some(()).ok_or_else(|| {
            fault(
                DiagnosticCode::StaleTarget,
                "the selected network endpoint was withdrawn",
            )
        })
    }
}

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;
type Check = Arc<dyn Fn() -> ContractResult<()> + Send + Sync>;

#[derive(Default)]
struct State {
    closed: bool,
    bindings: BTreeMap<(PackageSelection, LocalId), Arc<Binding>>,
    queue: Option<async_mpsc::Sender<Job>>,
}

pub(crate) struct NetworkBroker {
    state: Mutex<State>,
    requests: Arc<RequestQuota>,
    handles: Arc<RequestQuota>,
}

impl Default for NetworkBroker {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            requests: Arc::new(RequestQuota::new(MAX_REQUESTS, 4 * 1024 * 1024)),
            handles: Arc::new(RequestQuota::new(64, 0)),
        }
    }
}

impl NetworkBroker {
    pub(crate) fn bind(
        &self,
        selection: PackageSelection,
        scope: LocalId,
        endpoint: HttpEndpoint,
    ) -> ContractResult<()> {
        let mut state = self.state.lock().expect("network broker state poisoned");
        let key = (selection, scope);
        if state.closed {
            return Err(fault(DiagnosticCode::Unavailable, "network broker is stopping"));
        }
        if state.bindings.len() >= MAX_BINDINGS && !state.bindings.contains_key(&key) {
            return Err(fault(DiagnosticCode::Busy, "network endpoint capacity is exhausted"));
        }
        if let Some(old) = state.bindings.remove(&key) {
            old.live.store(false, Ordering::Release);
        }
        state.bindings.insert(
            key,
            Arc::new(Binding {
                endpoint,
                live: AtomicBool::new(true),
            }),
        );
        Ok(())
    }

    pub(crate) fn unbind(&self, selection: &PackageSelection, scope: &LocalId) {
        let mut state = self.state.lock().expect("network broker state poisoned");
        if let Some(old) = state.bindings.remove(&(selection.clone(), scope.clone())) {
            old.live.store(false, Ordering::Release);
        }
    }

    pub(crate) fn shutdown(&self) {
        let mut state = self.state.lock().expect("network broker state poisoned");
        state.closed = true;
        for binding in std::mem::take(&mut state.bindings).into_values() {
            binding.live.store(false, Ordering::Release);
        }
        state.queue.take();
    }

    pub(super) fn turn(
        self: &Arc<Self>,
        publisher: ExtensionLease,
        scopes: &BTreeSet<LocalId>,
        writable: bool,
    ) -> ContractResult<Arc<HttpTurn>> {
        let state = self.state.lock().expect("network broker state poisoned");
        if scopes.len() > MAX_SCOPES {
            return Err(fault(DiagnosticCode::Rejected, "too many network scopes for one call"));
        }
        let selection = &publisher.identity().selection;
        let endpoints = scopes
            .iter()
            .map(|scope| {
                let binding = state.bindings.get(&(selection.clone(), scope.clone())).ok_or_else(|| {
                    fault(
                        DiagnosticCode::Unavailable,
                        "network scope has no selected local endpoint",
                    )
                })?;
                Ok((scope.clone(), binding.clone()))
            })
            .collect::<ContractResult<_>>()?;
        Ok(Arc::new(HttpTurn {
            broker: self.clone(),
            publisher,
            endpoints,
            writable,
            live: AtomicBool::new(true),
            handles: Mutex::default(),
        }))
    }

    fn submit(&self, job: Job) -> ContractResult<()> {
        let mut state = self.state.lock().expect("network broker state poisoned");
        if state.closed {
            return Err(fault(DiagnosticCode::Unavailable, "network broker is stopping"));
        }
        if state.queue.is_none() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| fault(DiagnosticCode::Unavailable, "could not prepare the network worker"))?;
            let (send, mut receive) = async_mpsc::channel::<Job>(MAX_REQUESTS);
            thread::Builder::new()
                .name("golden-extension-network".into())
                .spawn(move || {
                    runtime.block_on(async {
                        let mut tasks = JoinSet::new();
                        loop {
                            tokio::select! {
                                job = receive.recv() => match job {
                                    Some(job) => { tasks.spawn(job); }
                                    None => break,
                                },
                                _ = tasks.join_next(), if !tasks.is_empty() => {},
                            }
                        }
                        while tasks.join_next().await.is_some() {}
                    })
                })
                .map_err(|_| fault(DiagnosticCode::Unavailable, "could not start the network worker"))?;
            state.queue = Some(send);
        }
        state
            .queue
            .as_ref()
            .expect("network worker started")
            .try_send(job)
            .map_err(|error| match error {
                async_mpsc::error::TrySendError::Full(_) => {
                    fault(DiagnosticCode::Busy, "network request queue is full")
                }
                async_mpsc::error::TrySendError::Closed(_) => {
                    fault(DiagnosticCode::Unavailable, "network worker disconnected")
                }
            })
    }
}

pub(super) struct HttpTurn {
    broker: Arc<NetworkBroker>,
    publisher: ExtensionLease,
    endpoints: BTreeMap<LocalId, Arc<Binding>>,
    writable: bool,
    live: AtomicBool,
    handles: Mutex<BTreeMap<uuid::Uuid, Arc<Handle>>>,
}

struct Handle {
    binding: Arc<Binding>,
    open: AtomicBool,
    busy: AtomicBool,
    _permit: QuotaPermit,
}

impl Handle {
    fn check(&self) -> ContractResult<()> {
        self.binding.check()?;
        self.open
            .load(Ordering::Acquire)
            .then_some(())
            .ok_or_else(|| fault(DiagnosticCode::StaleTarget, "network handle is closed"))
    }
}

struct InFlight(Arc<Handle>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Operation {
    Open { scope: LocalId },
    Request { id: uuid::Uuid, body: Option<String> },
    Close { id: uuid::Uuid },
}

#[derive(Serialize)]
struct HttpResponse {
    status: u16,
    body: String,
}

impl HttpTurn {
    pub(super) fn end(&self) {
        self.live.store(false, Ordering::Release);
        self.handles.lock().expect("network handles poisoned").clear();
    }

    pub(super) fn start(
        self: &Arc<Self>,
        input: Vec<u8>,
        check: Check,
        deadline: Instant,
    ) -> ContractResult<Box<dyn PendingBehaviorService>> {
        let turn = self.clone();
        let check: Check = Arc::new(move || {
            check()?;
            turn.check()
        });
        check()?;
        if input.len() > MAX_WIRE {
            return Err(fault(
                DiagnosticCode::InvalidPayload,
                "network request exceeds its wire limit",
            ));
        }
        let op = serde_json::from_slice(&input)
            .map_err(|_| fault(DiagnosticCode::InvalidPayload, "invalid network request"))?;
        let mut handles = self.handles.lock().expect("network handles poisoned");
        match op {
            Operation::Open { scope } => {
                let binding = self
                    .endpoints
                    .get(&scope)
                    .filter(|binding| self.writable || binding.endpoint.method == HttpMethod::Get)
                    .ok_or_else(|| {
                        fault(
                            DiagnosticCode::PermissionDenied,
                            "network scope or method is not approved for this call",
                        )
                    })?;
                binding.check()?;
                if handles.len() == MAX_OPEN {
                    return Err(fault(
                        DiagnosticCode::Busy,
                        "too many open network endpoints in this call",
                    ));
                }
                let id = uuid::Uuid::new_v4();
                if handles.contains_key(&id) {
                    return Err(fault(DiagnosticCode::Busy, "network handle identifier collision"));
                }
                let handle = Arc::new(Handle {
                    binding: binding.clone(),
                    open: AtomicBool::new(true),
                    busy: AtomicBool::new(false),
                    _permit: self.broker.handles.reserve(0)?,
                });
                handles.insert(id, handle.clone());
                Ok(ready_reply(json(id), with_handle(check, handle)))
            }
            Operation::Close { id } => {
                let handle = handles.remove(&id).ok_or_else(stale_handle)?;
                handle.open.store(false, Ordering::Release);
                Ok(ready_reply(json(()), check))
            }
            Operation::Request { id, body } => {
                let handle = handles.get(&id).cloned().ok_or_else(stale_handle)?;
                drop(handles);
                self.request(handle, body, check, deadline)
            }
        }
    }

    fn check(&self) -> ContractResult<()> {
        self.publisher.check()?;
        self.live
            .load(Ordering::Acquire)
            .then_some(())
            .ok_or_else(|| fault(DiagnosticCode::Cancelled, "network call has finished"))
    }

    fn request(
        &self,
        handle: Arc<Handle>,
        body: Option<String>,
        check: Check,
        deadline: Instant,
    ) -> ContractResult<Box<dyn PendingBehaviorService>> {
        let check = with_handle(check, handle.clone());
        check()?;
        if body.is_some() && handle.binding.endpoint.method == HttpMethod::Get {
            return Err(fault(
                DiagnosticCode::InvalidPayload,
                "GET endpoint does not accept a request body",
            ));
        }
        let weight = MAX_WIRE + body.as_ref().map_or(0, String::len) + 2 * MAX_BODY_BYTES;
        let permits = [
            self.broker.requests.reserve(weight)?,
            self.publisher.reserve_request(weight)?,
        ];
        let body = body
            .map(|body| {
                if body.len() > MAX_ENCODED {
                    return Err(body_error());
                }
                let bytes = STANDARD.decode(body).map_err(|_| body_error())?;
                if bytes.len() > MAX_BODY_BYTES {
                    return Err(body_error());
                }
                Ok(bytes)
            })
            .transpose()?
            .unwrap_or_default();
        if handle
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(fault(
                DiagnosticCode::Busy,
                "network handle already has a request in flight",
            ));
        }
        let flight = InFlight(handle);
        let deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
        let (sender, receiver) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let abandon = cancelled.clone();
        let authority = check.clone();
        self.broker.submit(Box::pin(async move {
            let check = || {
                authority()?;
                if abandon.load(Ordering::Acquire) {
                    return Err(fault(DiagnosticCode::Cancelled, "network request was abandoned"));
                }
                if Instant::now() >= deadline {
                    return Err(fault(DiagnosticCode::Timeout, "network request deadline elapsed"));
                }
                Ok(())
            };
            let result = if let Err(fault) = check() {
                Err(fault)
            } else {
                tokio::select! {
                    biased;
                    fault = wait_for_cancellation(&check) => Err(fault),
                    reply = flight.0.binding.endpoint.request(body) => reply.and_then(|bytes| { check()?; Ok(bytes) }),
                }
            };
            drop(flight);
            let _ = sender.try_send((result, permits));
        }))?;
        Ok(Box::new(PendingHttp {
            response: Response::Worker {
                receiver,
                cancelled,
                retained: None,
            },
            check,
        }))
    }
}

async fn wait_for_cancellation(check: &impl Fn() -> ContractResult<()>) -> Box<Diagnostic> {
    loop {
        if let Err(fault) = check() {
            return fault;
        }
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

fn with_handle(check: Check, handle: Arc<Handle>) -> Check {
    Arc::new(move || {
        check()?;
        handle.check()
    })
}

type ReservedReply = (ContractResult<Vec<u8>>, [QuotaPermit; 2]);

enum Response {
    Ready(Option<Vec<u8>>),
    Worker {
        receiver: mpsc::Receiver<ReservedReply>,
        cancelled: Arc<AtomicBool>,
        retained: Option<[QuotaPermit; 2]>,
    },
}

struct PendingHttp {
    response: Response,
    check: Check,
}

fn ready_reply(bytes: Vec<u8>, check: Check) -> Box<dyn PendingBehaviorService> {
    Box::new(PendingHttp {
        response: Response::Ready(Some(bytes)),
        check,
    })
}

impl PendingBehaviorService for PendingHttp {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        match &mut self.response {
            Response::Ready(reply) => reply.take().map(Ok),
            Response::Worker { receiver, retained, .. } => match receiver.recv_timeout(timeout) {
                Ok((reply, permits)) => {
                    *retained = Some(permits);
                    Some(reply.map_err(wire))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(wire(fault(
                    DiagnosticCode::Unavailable,
                    "network reply disconnected",
                )))),
            },
        }
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        (self.check)().map_err(wire)
    }
}

impl Drop for PendingHttp {
    fn drop(&mut self) {
        if let Response::Worker { cancelled, .. } = &self.response {
            cancelled.store(true, Ordering::Release);
        }
    }
}

fn fault(code: DiagnosticCode, message: &'static str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}

fn wire(error: Box<Diagnostic>) -> Vec<u8> {
    json(error.as_ref())
}
fn json(value: impl Serialize) -> Vec<u8> {
    serde_json::to_vec(&value).expect("serializable network response")
}
fn stale_handle() -> Box<Diagnostic> {
    fault(
        DiagnosticCode::StaleTarget,
        "network handle is closed or belongs to another call",
    )
}
fn body_error() -> Box<Diagnostic> {
    fault(
        DiagnosticCode::InvalidPayload,
        "HTTP body must be at most 64 KiB of bytes",
    )
}
fn response_limit() -> Box<Diagnostic> {
    fault(
        DiagnosticCode::InvalidPayload,
        "HTTP response exceeds the 64 KiB body limit",
    )
}
fn transport_error(error: reqwest::Error) -> Box<Diagnostic> {
    if error.is_timeout() {
        fault(DiagnosticCode::Timeout, "network request deadline elapsed")
    } else {
        fault(
            DiagnosticCode::Unavailable,
            "network endpoint did not return a valid response",
        )
    }
}
