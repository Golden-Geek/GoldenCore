use std::any::Any;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_extensions::ContentDigest;
use rquickjs::{Promise, TypedArray, function::Opt};

use super::*;

const MAX_CALLS: usize = 64;
const MAX_FINGERPRINT_BYTES: usize = 256 * 1024;
const SERVICE_POLL_INTERVAL: Duration = Duration::from_millis(1);

const FILE_API: &str = r#"
    (request) => ({
        async openFile(scope, path, mode) {
            const id = await request({ op: 'open', scope, path, mode });
            const close = async () => { await request({ op: 'close', id }); };
            const discard = async () => { await request({ op: 'discard', id }); };
            if (mode === 'read') {
                return { close, discard, async read(length) {
                    return new Uint8Array(await request({ op: 'read', id, length }));
                }};
            }
            return { close, discard, async write(bytes) {
                if (!(bytes instanceof Uint8Array) || bytes.length > 4096) {
                    throw new TypeError('Expected a Uint8Array of at most 4096 bytes');
                }
                await request({ op: 'write', id, bytes: Array.from(bytes) });
            }};
        }
    })
"#;

const HTTP_BODY_LIMIT: usize = 64 * 1024;
const HTTP_API: &str = r#"
    (request, encode, decode) => async (scope) => {
        const id = await request({ op: 'open', scope });
        return {
            async request(body) {
                const reply = await request({ op: 'request', id, body: body === undefined ? undefined : encode(body) });
                return { status: reply.status, body: decode(reply.body) };
            },
            async close() { await request({ op: 'close', id }); }
        };
    }
"#;

/// Maximum bytes in an event or command on a brokered device connection.
pub const DEVICE_PACKET_BYTES: usize = 4096;
const DEVICE_API: &str = r#"
    (request, encode, decode) => async (scope) => {
        const id = await request({ op: 'open', scope });
        return {
            async receive() { return decode(await request({ op: 'receive', id })); },
            async send(bytes) { await request({ op: 'send', id, bytes: encode(bytes) }); },
            async close() { await request({ op: 'close', id }); }
        };
    }
"#;

const OBSERVATION_API: &str = r#"
    (create) => ({
        async subscribe(scope, target, fields) {
            const port = create(scope, target, fields);
            try {
                const snapshot = await port.read(true);
                return {
                    snapshot,
                    poll: async () => port.read(false),
                    resnapshot: async () => port.read(true),
                    dispose: () => port.dispose()
                };
            } catch (error) {
                port.dispose();
                throw error;
            }
        }
    })
"#;

/// A host token exposed to the guest as a callable proxy.
pub type BehaviorServiceHandle = Box<dyn Any + Send + Sync>;
/// A checked JSON reply or a host diagnostic encoded as JSON.
pub type BehaviorServiceReply = Result<Vec<u8>, Vec<u8>>;

/// Services available under the current invocation's authority and deadline.
pub trait BehaviorServiceHost: Send + Sync {
    /// True only for a composite turn with no service or resource authority.
    fn is_composite(&self) -> bool {
        false
    }
    /// Exact local input selection, or null for a provider's local default.
    fn selected_child(&self, _input: &str) -> BehaviorServiceReply {
        Ok(b"null".to_vec())
    }
    /// Opaque options of an admitted composite. The parent cannot address the child by ID.
    fn child_options(&self, _key: &str, _implementation: &str, _input: &str, _path: &[u8]) -> BehaviorServiceReply {
        Err(br#"{"code":"unsupported","phase":"invoke","message":"child options unavailable"}"#.to_vec())
    }
    /// Starts a composite with explicit local choices.
    fn start_composite(
        &self,
        _key: &str,
        _implementation: &str,
        _choices: &[u8],
        _input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(br#"{"code":"unsupported","phase":"invoke","message":"composite unavailable"}"#.to_vec())
    }
    /// Host-originated diagnostic for a failed child. Never supplied by guest JS.
    fn child_error(&self) -> Option<Vec<u8>> {
        None
    }
    /// Admits the locally selected project command.
    fn start_command(&self, _input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(
            br#"{"code":"permission_denied","phase":"invoke","message":"this call has no project command authority"}"#
                .to_vec(),
        )
    }
    /// Returns the implementation keys of a published decision bound to the caller.
    fn feature_candidates(&self, key: &str) -> BehaviorServiceReply;
    /// Returns static descriptors only for declared, available providers.
    fn feature_catalog(&self, _key: &str) -> BehaviorServiceReply {
        Err(br#"{"code":"unsupported","phase":"invoke","message":"provider catalogs unavailable"}"#.to_vec())
    }
    /// Resolve a short handle within the host's approved generation scope.
    fn start_approved_decision(
        &self,
        _key: &str,
        _handle: &str,
        _input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(br#"{"code":"permission_denied","phase":"invoke","message":"no approved generation"}"#.to_vec())
    }
    /// Admits a call to a pure package decision bound to the current guest.
    fn start_decision(
        &self,
        _key: &str,
        _implementation: Option<&str>,
        _input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(br#"{"code":"unsupported","phase":"invoke","message":"this host does not provide published decision calls"}"#.to_vec())
    }
    /// Creates an opaque subscription for the current package. The first read admits its filter.
    fn create_observation(
        &self,
        _scope: String,
        _target: String,
        _fields: Vec<String>,
    ) -> Result<BehaviorServiceHandle, Vec<u8>> {
        Err(
            br#"{"code":"unsupported","phase":"invoke","message":"this host does not provide project observations"}"#
                .to_vec(),
        )
    }
    /// Admits a snapshot or page on a subscription belonging to the current package.
    fn start_observation(
        &self,
        _subscription: &BehaviorServiceHandle,
        _snapshot: bool,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(
            br#"{"code":"unsupported","phase":"invoke","message":"this host does not provide project observations"}"#
                .to_vec(),
        )
    }
    /// Resolves a declared method, or reports an absent optional binding.
    fn resolve(&self, key: &str, method: &str) -> Result<Option<BehaviorServiceHandle>, Vec<u8>>;
    /// Validates and admits an invocation to the provider worker.
    fn start(&self, handle: &BehaviorServiceHandle, input: Vec<u8>)
    -> Result<Box<dyn PendingBehaviorService>, Vec<u8>>;
    /// Admits a resource operation under authority supplied by the trusted local caller.
    fn start_resource(&self, _input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(
            br#"{"code":"permission_denied","phase":"invoke","message":"this call has no local resource authority"}"#
                .to_vec(),
        )
    }
    /// Admits an HTTP operation under authority supplied by the trusted local caller.
    fn start_http(&self, _input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(
            br#"{"code":"permission_denied","phase":"invoke","message":"this call has no local network authority"}"#
                .to_vec(),
        )
    }
    /// Admits a device operation under authority supplied by the trusted local caller.
    fn start_device(&self, _input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        Err(
            br#"{"code":"permission_denied","phase":"invoke","message":"this call has no local device authority"}"#
                .to_vec(),
        )
    }
    /// Reports revoked authority or an abandoned request in the call chain.
    fn is_cancelled(&self) -> bool;
}

/// A pending host reply. Dropping it abandons the request.
pub trait PendingBehaviorService {
    /// Returns a checked result when ready, waiting at most `timeout`.
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply>;
    /// Rechecks the reply lease immediately before delivering it to JavaScript.
    fn validate_reply(&self) -> Result<(), Vec<u8>>;
}

pub(super) type ServiceSlot = Rc<RefCell<Option<ServiceTurn>>>;

pub(super) struct ServiceTurn {
    host: Arc<dyn BehaviorServiceHost>,
    pub(super) bake: bake::Queue,
    started: usize,
    pending: Vec<PendingPromise>,
}

struct PendingPromise {
    call: Box<dyn PendingBehaviorService>,
    resolve: Handler,
    reject: Handler,
}

struct ServiceCheckpoint;

impl PendingBehaviorService for ServiceCheckpoint {
    fn receive(&mut self, _timeout: Duration) -> Option<BehaviorServiceReply> {
        Some(Ok(b"null".to_vec()))
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        Ok(())
    }
}

impl QuickJsBehavior {
    pub(super) fn run_service(
        &self,
        handler: &str,
        input: &[u8],
        maximum_output: usize,
        deadline: Instant,
        host: Arc<dyn BehaviorServiceHost>,
    ) -> Result<Vec<u8>, BehaviorError> {
        let composite = host.is_composite();
        let handler = if composite {
            self.handlers.get(handler).filter(|_| self.composites.contains(handler))
        } else {
            self.services.get(handler)
        }
        .ok_or(BehaviorError::GuestFault)?;
        // Service proxies are reusable under the current service's grants.
        // A composite never opens that slot or reactivates old child handles.
        let slot = if composite {
            ServiceSlot::default()
        } else {
            self.service_turn.clone()
        };
        self.context.with(|ctx| {
            *slot.borrow_mut() = Some(ServiceTurn {
                host: host.clone(),
                bake: bake::Queue::default(),
                started: 0,
                pending: Vec::new(),
            });
            let result = (|| {
                let mut jobs = MAX_PROMISE_JOBS;
                let mut handler_result = None;
                let mut replies = Vec::new();
                let mut baked: Option<(Handler, Vec<u8>)> = None;
                loop {
                    if self.cancellation.is_cancelled() {
                        return Err(BehaviorError::Cancelled);
                    }
                    if host.is_cancelled() {
                        return Err(BehaviorError::RequestCancelled);
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(BehaviorError::RequestTimeout);
                    }
                    let output = self.timed(remaining.min(Duration::from_millis(20)), || {
                        let result = (|| {
                            if handler_result.is_none() {
                                let handler = handler.clone().restore(&ctx)?;
                                let context = if composite {
                                    child_context(&ctx, slot.clone())?
                                } else {
                                    service_context(&ctx, slot.clone())?
                                };
                                handler_result =
                                    Some(handler.call::<_, MaybePromise>((ctx.json_parse(input)?, context))?);
                            }
                            if let Some((callback, bytes)) = baked.take() {
                                callback.restore(&ctx)?.call::<_, ()>((ctx.json_parse(bytes)?,))?;
                            }
                            for (promise, reply) in replies.drain(..) {
                                deliver(&ctx, promise, reply)?;
                            }
                            drain_jobs(&ctx, &mut jobs)?;
                            let Some(value) = handler_result.as_ref().and_then(MaybePromise::result::<QuickJsValue>)
                            else {
                                return Ok(None);
                            };
                            let bytes = ctx.json_stringify(value?)?.map(|json| json.to_string()).transpose()?;
                            drain_jobs(&ctx, &mut jobs)?;
                            Ok(Some(bytes.map(String::into_bytes)))
                        })();
                        map_js(&ctx, result, &self.read_error_stack)
                    })?;
                    if let Some(output) = output {
                        return output
                            .filter(|value| value.len() <= maximum_output)
                            .ok_or(BehaviorError::InvalidResult);
                    }
                    let mut turn = slot.borrow_mut();
                    let active = turn.as_mut().expect("active service turn");
                    // The package VM is suspended. Generated code receives no
                    // outer VM objects and uses the remaining service deadline.
                    if let Some(request) = active.bake.take() {
                        baked = Some(request.run(deadline, host.clone(), self.cancellation.clone()));
                        continue;
                    }
                    let pending = &mut active.pending;
                    if pending.is_empty() {
                        return Err(BehaviorError::GuestFault);
                    }
                    // Awaiting a reply leaves the VM idle. Ready replies are delivered inside
                    // the next bounded JavaScript slice, along with their promise jobs.
                    for index in (0..pending.len()).rev() {
                        if let Some(reply) = pending[index].call.receive(Duration::ZERO) {
                            replies.push((pending.swap_remove(index), reply));
                        }
                    }
                    if replies.is_empty()
                        && let Some(reply) = pending[0].call.receive(SERVICE_POLL_INTERVAL.min(remaining))
                    {
                        replies.push((pending.swap_remove(0), reply));
                    }
                }
            })();
            slot.borrow_mut().take();
            result
        })
    }
}

fn child_context<'js>(ctx: &QuickJsCtx<'js>, slot: ServiceSlot) -> Result<QuickJsObject<'js>, QuickJsError> {
    let api = QuickJsObject::new(ctx.clone())?;
    for name in ["selected", "catalog"] {
        let slot = slot.clone();
        api.set(
            name,
            QuickJsFunction::new(ctx.clone(), move |ctx: QuickJsCtx<'js>, input: String| {
                let host = current_host(&ctx, &slot)?;
                let data = if name == "selected" {
                    host.selected_child(&input)
                } else {
                    host.feature_catalog(&input)
                };
                ctx.json_parse(data.map_err(|error| throw_diagnostic(&ctx, error))?)
            })?,
        )?;
    }
    api.set(
        "invoke",
        QuickJsFunction::new(
            ctx.clone(),
            move |name: String, handle: String, input: QuickJsValue<'js>| {
                start_call(input, &slot, |host, bytes| {
                    host.start_decision(&name, Some(&handle), bytes)
                })
            },
        )?,
    )?;
    Ok(api)
}

fn selection_json<'js>(ctx: &QuickJsCtx<'js>, selection: Opt<QuickJsValue<'js>>) -> Result<Vec<u8>, QuickJsError> {
    let Some(value) = selection.0 else {
        return Ok(b"[]".to_vec());
    };
    let json = ctx
        .json_stringify(value)?
        .ok_or_else(|| Exception::throw_type(ctx, "expected child choices"))?
        .to_string()?;
    if json.len() > 16384 {
        return Err(Exception::throw_type(ctx, "child choices exceed 16 KiB"));
    }
    Ok(json.into_bytes())
}

fn service_context<'js>(ctx: &QuickJsCtx<'js>, slot: ServiceSlot) -> Result<QuickJsObject<'js>, QuickJsError> {
    let api = QuickJsObject::new(ctx.clone())?;
    let data = QuickJsObject::new(ctx.clone())?;
    data.set(
        "fingerprint",
        QuickJsFunction::new(ctx.clone(), |ctx: QuickJsCtx<'js>, text: String| {
            if text.len() > MAX_FINGERPRINT_BYTES {
                return Err(Exception::throw_type(
                    &ctx,
                    "fingerprint input exceeds 256 KiB of UTF-8",
                ));
            }
            Ok(ContentDigest::hash(text.as_bytes()).to_string())
        })?,
    )?;
    let checkpoint_slot = slot.clone();
    data.set(
        "checkpoint",
        QuickJsFunction::new(ctx.clone(), move |ctx: QuickJsCtx<'js>| {
            start_call(QuickJsValue::new_null(ctx), &checkpoint_slot, |_, _| {
                Ok(Box::new(ServiceCheckpoint))
            })
        })?,
    )?;
    api.set("data", data)?;
    api.set("scripts", bake::api(ctx, slot.clone())?)?;
    let services = QuickJsObject::new(ctx.clone())?;
    let resolve_slot = slot.clone();
    let resolve = QuickJsFunction::new(ctx.clone(), move |ctx: QuickJsCtx<'js>, key: String, method: String| {
        let host = current_host(&ctx, &resolve_slot)?;
        let handle = host
            .resolve(&key, &method)
            .map_err(|error| throw_diagnostic(&ctx, error))?;
        let Some(handle) = handle else {
            return Ok(QuickJsValue::new_null(ctx));
        };
        let slot = resolve_slot.clone();
        QuickJsFunction::new(ctx.clone(), move |input: QuickJsValue<'js>| {
            start_call(input, &slot, |host, bytes| host.start(&handle, bytes))
        })
        .map(QuickJsFunction::into_value)
    })?;
    services.set("resolve", resolve)?;
    api.set("services", services)?;
    let resource_slot = slot.clone();
    let request = QuickJsFunction::new(ctx.clone(), move |input: QuickJsValue<'js>| {
        start_call(input, &resource_slot, |host, bytes| host.start_resource(bytes))
    })?;
    let resources = ctx
        .eval::<QuickJsFunction, _>(FILE_API)?
        .call::<_, QuickJsObject>((request,))?;
    let network_slot = slot.clone();
    let http_request = QuickJsFunction::new(ctx.clone(), move |input: QuickJsValue<'js>| {
        start_call(input, &network_slot, |host, bytes| host.start_http(bytes))
    })?;
    let encode = QuickJsFunction::new(ctx.clone(), |ctx: QuickJsCtx<'js>, input: TypedArray<'js, u8>| {
        input
            .as_bytes()
            .filter(|bytes| bytes.len() <= HTTP_BODY_LIMIT)
            .map(|bytes| STANDARD.encode(bytes))
            .ok_or_else(|| Exception::throw_type(&ctx, "HTTP body must be an attached Uint8Array of at most 64 KiB"))
    })?;
    let decode = QuickJsFunction::new(ctx.clone(), |ctx: QuickJsCtx<'js>, input: String| {
        let bytes = STANDARD
            .decode(input)
            .map_err(|_| Exception::throw_type(&ctx, "invalid resource bytes"))?;
        TypedArray::<u8>::new(ctx, bytes)
    })?;
    let open_http =
        ctx.eval::<QuickJsFunction, _>(HTTP_API)?
            .call::<_, QuickJsFunction>((http_request, encode, decode.clone()))?;
    resources.set("openHttp", open_http)?;
    let device_slot = slot.clone();
    let device_request = QuickJsFunction::new(ctx.clone(), move |input: QuickJsValue<'js>| {
        start_call(input, &device_slot, |host, bytes| host.start_device(bytes))
    })?;
    let encode_device = QuickJsFunction::new(ctx.clone(), |ctx: QuickJsCtx<'js>, input: TypedArray<'js, u8>| {
        input
            .as_bytes()
            .filter(|bytes| bytes.len() <= DEVICE_PACKET_BYTES)
            .map(|bytes| STANDARD.encode(bytes))
            .ok_or_else(|| {
                Exception::throw_type(
                    &ctx,
                    "device packet must be an attached Uint8Array of at most 4096 bytes",
                )
            })
    })?;
    let open_device = ctx
        .eval::<QuickJsFunction, _>(DEVICE_API)?
        .call::<_, QuickJsFunction>((device_request, encode_device, decode))?;
    resources.set("openDevice", open_device)?;
    api.set("resources", resources)?;
    api.set("events", observation_api(ctx, slot.clone())?)?;
    let command_slot = slot.clone();
    let command = QuickJsFunction::new(ctx.clone(), move |input: QuickJsValue<'js>| {
        start_call(input, &command_slot, |host, bytes| host.start_command(bytes))
    })?;
    let commands = ctx
        .eval::<QuickJsFunction, _>("request => ({ invoke: (id, target) => request({ id, target }) })")?
        .call::<_, QuickJsObject>((command,))?;
    api.set("commands", commands)?;
    let features = QuickJsObject::new(ctx.clone())?;
    let options = slot.clone();
    features.set(
        "childOptions",
        QuickJsFunction::new(
            ctx.clone(),
            move |ctx: QuickJsCtx<'js>, key: String, id: String, name: String, path: Opt<QuickJsValue<'js>>| {
                let path = selection_json(&ctx, path)?;
                let data = current_host(&ctx, &options)?
                    .child_options(&key, &id, &name, &path)
                    .map_err(|error| throw_diagnostic(&ctx, error))?;
                ctx.json_parse(data)
            },
        )?,
    )?;
    let composite = slot.clone();
    features.set(
        "invokeComposite",
        QuickJsFunction::new(
            ctx.clone(),
            move |key: String, id: String, input: QuickJsValue<'js>, choices: Opt<QuickJsValue<'js>>| {
                let choices = selection_json(input.ctx(), choices)?;
                start_call(input, &composite, |host, bytes| {
                    host.start_composite(&key, &id, &choices, bytes)
                })
            },
        )?,
    )?;
    let decision_slot = slot.clone();
    features.set(
        "invoke",
        QuickJsFunction::new(
            ctx.clone(),
            move |key: String, input: QuickJsValue<'js>, Opt(implementation): Opt<Option<String>>| {
                let implementation = implementation.flatten();
                start_call(input, &decision_slot, |host, bytes| {
                    host.start_decision(&key, implementation.as_deref(), bytes)
                })
            },
        )?,
    )?;
    let approved_slot = slot.clone();
    features.set(
        "invokeApproved",
        QuickJsFunction::new(
            ctx.clone(),
            move |key: String, handle: String, input: QuickJsValue<'js>| {
                start_call(input, &approved_slot, |host, bytes| {
                    host.start_approved_decision(&key, &handle, bytes)
                })
            },
        )?,
    )?;
    for name in ["candidates", "catalog"] {
        let slot = slot.clone();
        features.set(
            name,
            QuickJsFunction::new(ctx.clone(), move |ctx: QuickJsCtx<'js>, key: String| {
                let host = current_host(&ctx, &slot)?;
                let data = if name == "catalog" {
                    host.feature_catalog(&key)
                } else {
                    host.feature_candidates(&key)
                };
                ctx.json_parse(data.map_err(|error| throw_diagnostic(&ctx, error))?)
            })?,
        )?;
    }
    api.set("features", features)?;
    Ok(api)
}

fn observation_api<'js>(ctx: &QuickJsCtx<'js>, slot: ServiceSlot) -> Result<QuickJsObject<'js>, QuickJsError> {
    let create = QuickJsFunction::new(
        ctx.clone(),
        move |ctx: QuickJsCtx<'js>, scope: String, target: String, fields: Vec<String>| {
            let subscription = current_host(&ctx, &slot)?
                .create_observation(scope, target, fields)
                .map_err(|error| throw_diagnostic(&ctx, error))?;
            let subscription = Rc::new(RefCell::new(Some(subscription)));
            let port = QuickJsObject::new(ctx.clone())?;
            let active = subscription.clone();
            let observation_slot = slot.clone();
            port.set(
                "read",
                QuickJsFunction::new(ctx.clone(), move |ctx: QuickJsCtx<'js>, snapshot: bool| {
                    let active = active.borrow();
                    let handle = active
                        .as_ref()
                        .ok_or_else(|| Exception::throw_type(&ctx, "project observation is disposed"))?;
                    start_call(QuickJsValue::new_null(ctx), &observation_slot, |host, _| {
                        host.start_observation(handle, snapshot)
                    })
                })?,
            )?;
            port.set(
                "dispose",
                QuickJsFunction::new(ctx.clone(), move || {
                    subscription.borrow_mut().take();
                })?,
            )?;
            Ok::<_, QuickJsError>(port)
        },
    )?;
    ctx.eval::<QuickJsFunction, _>(OBSERVATION_API)?.call((create,))
}

fn current_host(ctx: &QuickJsCtx<'_>, slot: &ServiceSlot) -> Result<Arc<dyn BehaviorServiceHost>, QuickJsError> {
    slot.borrow()
        .as_ref()
        .map(|turn| turn.host.clone())
        .ok_or_else(|| Exception::throw_type(ctx, "service access is closed outside a service invocation"))
}

fn start_call<'js>(
    input: QuickJsValue<'js>,
    slot: &ServiceSlot,
    start: impl FnOnce(&dyn BehaviorServiceHost, Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>>,
) -> Result<Promise<'js>, QuickJsError> {
    let ctx = input.ctx().clone();
    let host = current_host(&ctx, slot)?;
    // Serialize without a host borrow. Guest JSON conversion may call this proxy again.
    let incoming = ctx
        .json_stringify(input)?
        .ok_or_else(|| Exception::throw_type(&ctx, "service input must be JSON"))?
        .to_string()?
        .into_bytes();
    let (promise, resolve, reject) = Promise::new(&ctx)?;
    let mut slot = slot.borrow_mut();
    let turn = slot.as_mut().expect("active service turn");
    if turn.started == MAX_CALLS {
        return Err(Exception::throw_type(&ctx, "service call budget exhausted"));
    }
    turn.started += 1;
    match start(host.as_ref(), incoming) {
        Ok(call) => turn.pending.push(PendingPromise {
            call,
            resolve: Persistent::save(&ctx, resolve),
            reject: Persistent::save(&ctx, reject),
        }),
        Err(error) => reject.call::<_, ()>((ctx.json_parse(error)?,))?,
    }
    Ok(promise)
}

fn deliver(ctx: &QuickJsCtx<'_>, promise: PendingPromise, reply: BehaviorServiceReply) -> Result<(), QuickJsError> {
    let (callback, bytes) = match reply.and_then(|output| promise.call.validate_reply().map(|()| output)) {
        Ok(output) => (promise.resolve, output),
        Err(error) => (promise.reject, error),
    };
    callback.restore(ctx)?.call((ctx.json_parse(bytes)?,))
}

fn throw_diagnostic(ctx: &QuickJsCtx<'_>, error: Vec<u8>) -> QuickJsError {
    match ctx.json_parse(error) {
        Ok(diagnostic) => ctx.throw(diagnostic),
        Err(error) => error,
    }
}
