//! A data-only script invocation inside an extension service. This runtime
//! never loads the package module and never receives service or project APIs.
use super::*;
use rquickjs::{Promise, context::intrinsic};
use serde_json::json;

const FILE: &str = "script.js";
const SOURCE_BYTES: usize = 16 * 1024;
const DATA_BYTES: usize = 64 * 1024;
const PASS_TIME: Duration = Duration::from_millis(50);
const HEAP_BYTES: usize = 8 * 1024 * 1024;

// Capture the operations before the guest can change its intrinsics. Copy
// own data into prototype-free containers. Plain JSON.stringify would silently
// turn non-finite numbers into null, drop fields and call getters/toJSON.
const ENCODE: &str = r#"
(() => {
    delete Math.random;
    const keys = Reflect.ownKeys, descriptor = Object.getOwnPropertyDescriptor;
    const getProto = Object.getPrototypeOf, setProto = Object.setPrototypeOf;
    const create = Object.create, plain = Object.prototype, array = Array.isArray;
    const finite = Number.isFinite, stringify = JSON.stringify;
    let left = 16384;
    function copy(value, depth) {
        if (depth > 32 || --left < 0) throw null;
        if (value === null || typeof value === 'string' || typeof value === 'boolean' || finite(value)) return value;
        if (typeof value !== 'object') throw null;
        const list = array(value);
        if (!list && getProto(value) !== null && getProto(value) !== plain) throw null;
        const names = keys(value);
        if (list && (value.length > left || names.length !== value.length + 1)) throw null;
        const result = list ? setProto([], null) : create(null);
        for (let i = 0; i < names.length; ++i) {
            const key = names[i];
            if (list && key === 'length') continue;
            if (typeof key !== 'string' || (list && key !== '' + i)) throw null;
            const field = descriptor(value, key);
            if (!field.enumerable || !descriptor(field, 'value')) throw null;
            result[key] = copy(field.value, depth + 1);
        }
        return result;
    }
    return value => stringify(copy(value, 0));
})()
"#;

#[derive(Default)]
pub(super) struct Queue {
    used: bool,
    request: Option<Request>,
}

impl Queue {
    pub(super) fn take(&mut self) -> Option<Request> {
        self.request.take()
    }
}

pub(super) struct Request {
    source: String,
    input: String,
    resolve: Handler,
    reject: Handler,
}

pub(super) fn api<'js>(ctx: &QuickJsCtx<'js>, slot: services::ServiceSlot) -> Result<QuickJsObject<'js>, QuickJsError> {
    let scripts = QuickJsObject::new(ctx.clone())?;
    scripts.set(
        "bake",
        QuickJsFunction::new(ctx.clone(), move |source: String, data: QuickJsValue<'js>| {
            let ctx = data.ctx().clone();
            // Package input serialization can reenter this function.
            let input = ctx.json_stringify(data)?.map(|s| s.to_string()).transpose()?;
            let (promise, resolve, reject) = Promise::new(&ctx)?;
            let mut turn = slot.borrow_mut();
            let Some(active) = turn.as_mut() else {
                return Err(Exception::throw_type(&ctx, "baking requires a service invocation"));
            };
            let queue = &mut active.bake;
            let error = if std::mem::replace(&mut queue.used, true) {
                fault("limit", "Only one script is allowed per service invocation.")
            } else if let Some(input) = input.filter(|s| source.len() <= SOURCE_BYTES && s.len() <= DATA_BYTES) {
                queue.request = Some(Request {
                    source,
                    input,
                    resolve: Persistent::save(&ctx, resolve),
                    reject: Persistent::save(&ctx, reject),
                });
                return Ok(promise);
            } else {
                fault("input", "Expected up to 16 KiB of script and 64 KiB of JSON input.")
            };
            drop(turn);
            reject.call::<_, ()>((ctx.json_parse(error)?,))?;
            Ok(promise)
        })?,
    )?;
    Ok(scripts)
}

fn fault(code: &str, message: &str) -> Vec<u8> {
    json!({"code":code, "message":message}).to_string().into_bytes()
}

impl Request {
    pub(super) fn run(
        self,
        deadline: Instant,
        host: Arc<dyn BehaviorServiceHost>,
        cancellation: WorkerCancellation,
    ) -> (Handler, Vec<u8>) {
        let pass = || {
            let until = deadline.min(Instant::now() + PASS_TIME);
            let host = host.clone();
            let cancellation = cancellation.clone();
            let stop = move || Instant::now() >= until || cancellation.is_cancelled() || host.is_cancelled();
            let result = evaluate(&self.source, &self.input, stop.clone());
            if stop() {
                return Err(fault("timeout", "Script exceeded its time budget or was cancelled."));
            }
            result
        };
        match pass().and_then(|first| {
            if pass()? == first {
                Ok(first)
            } else {
                Err(fault("unstable", "Independent runs returned different JSON."))
            }
        }) {
            Ok(bytes) => (self.resolve, bytes),
            Err(error) => (self.reject, error),
        }
    }
}

fn evaluate(source: &str, input: &str, stop: impl Fn() -> bool + Send + 'static) -> BehaviorServiceReply {
    let unavailable = |_| fault("runtime", "Could not initialize the isolated script runtime.");
    let runtime = QuickJsRuntimeHandle::new().map_err(unavailable)?;
    runtime.set_memory_limit(HEAP_BYTES);
    runtime.set_max_stack_size(SCRIPT_MAX_STACK_BYTES);
    runtime.set_interrupt_handler(Some(Box::new(stop)));
    // No Date, performance, shared memory, atomics, proxies, finalizers,
    // module loader, random source, imports or host callbacks.
    type Builtins = (
        intrinsic::Eval,
        intrinsic::RegExpCompiler,
        intrinsic::RegExp,
        intrinsic::Json,
        intrinsic::MapSet,
        intrinsic::Promise,
        intrinsic::BigInt,
    );
    let context = QuickJsContext::custom::<Builtins>(&runtime).map_err(unavailable)?;
    let result = context.with(|ctx| {
        let encode: QuickJsFunction = ctx.eval(ENCODE).map_err(unavailable)?;
        let read_stack: QuickJsFunction = ctx.eval(READ_ERROR_STACK).map_err(unavailable)?;
        let input = ctx
            .json_parse(input)
            .map_err(|_| fault("input", "Invalid script input."))?;
        let mut options = QuickJsEvalOptions::default();
        options.filename = Some(FILE.to_owned());
        let script = format!("(function(input){{\n{source}\n}})");
        let value = ctx
            .eval_with_options::<QuickJsFunction, _>(script, options)
            .and_then(|function| function.call::<_, QuickJsValue>((input,)))
            .map_err(|error| script_fault(&ctx, read_stack, error))?;
        let output = encode
            .call::<_, String>((value,))
            .map_err(|_| fault("output", "Return finite JSON data within the depth and value limits."))?;
        if output.len() > DATA_BYTES {
            return Err(fault("output", "Script output exceeds 64 KiB."));
        }
        Ok(output.into_bytes())
    })?;
    if runtime.is_job_pending() {
        return Err(fault("output", "Script must be synchronous."));
    }
    Ok(result)
}

// Keep guest messages, file paths and stack strings out of diagnostics.
fn script_fault<'js>(ctx: &QuickJsCtx<'js>, read_stack: QuickJsFunction<'js>, error: QuickJsError) -> Vec<u8> {
    if matches!(error, QuickJsError::Exception) {
        let thrown = ctx.catch();
        if thrown.is_error()
            && let Ok(Some(stack)) = read_stack.call::<_, Option<String>>((thrown,))
            && let Some((line, column)) = script_position(&stack, FILE)
        {
            // The function wrapper occupies one line before the supplied body.
            return json!({
                "code": "script", "message": "Script failed.",
                "line": line.saturating_sub(1).max(1), "column": column
            })
            .to_string()
            .into_bytes();
        }
    }
    fault("script", "Script failed or exceeded its memory or stack limit.")
}
