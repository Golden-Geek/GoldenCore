use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use golden_io::WorkerCancellation;
use rquickjs::{Exception, Module, Persistent, promise::MaybePromise};

use super::*;

mod bake;
mod services;
pub use services::{
    BehaviorServiceHandle, BehaviorServiceHost, BehaviorServiceReply, DEVICE_PACKET_BYTES, PendingBehaviorService,
};

const MAX_PROMISE_JOBS: usize = 64;
const BEHAVIOR_MODULE: &str = "behavior.js";

// Keep the intrinsic private and read only an own string value. Exception
// reporting must not call guest getters or convert thrown values to strings.
const READ_ERROR_STACK: &str = r#"
    (() => {
        const own = Object.getOwnPropertyDescriptor;
        return (error) => {
            const stack = own(error, 'stack');
            const data = stack && own(stack, 'value');
            const value = data && data.value;
            return typeof value === 'string' && value.length <= 8192 ? value : null;
        };
    })()
"#;

// Author tests use January 1, 2000, at midnight UTC. The deadline interrupt still
// uses the real monotonic clock, including while guest code is suspended.
const AUTHOR_TEST_CLOCK: &str = r#"
    (() => {
        const SystemDate = globalThis.Date;
        const instant = 946684800000;
        function Date(...args) {
            if (!new.target) return new SystemDate(instant).toString();
            return Reflect.construct(SystemDate, args.length ? args : [instant], new.target);
        }
        Date.prototype = SystemDate.prototype;
        Object.defineProperty(Date.prototype, 'constructor', { value: Date, configurable: true, writable: true });
        Object.defineProperties(Date, {
            now: { value: () => instant, configurable: true, writable: true },
            parse: Object.getOwnPropertyDescriptor(SystemDate, 'parse'),
            UTC: Object.getOwnPropertyDescriptor(SystemDate, 'UTC')
        });
        globalThis.Date = Date;
    })();
"#;

/// Failure reported by the restricted package runtime.
#[derive(Debug, PartialEq, Eq)]
pub enum BehaviorError {
    /// Activation did not register the exact declared handlers.
    Bindings(String),
    /// A handler did not return JSON within its wire budget.
    InvalidResult,
    /// Execution exceeded the bounded JavaScript turn.
    Timeout,
    /// The owning worker cancelled the generation.
    Cancelled,
    /// The caller stopped waiting while the runtime was suspended.
    RequestCancelled,
    /// The end-to-end deadline elapsed outside a JavaScript slice.
    RequestTimeout,
    /// QuickJS could no longer complete the current operation safely.
    GuestFault,
    /// A JavaScript exception with a position in the generated behavior module.
    GuestException {
        /// One-based line in the bundled behavior module.
        line: u32,
        /// One-based column in the bundled behavior module.
        column: u32,
    },
}

type Handler = Persistent<QuickJsFunction<'static>>;
type Handlers = BTreeMap<String, Handler>;

struct BindingRegistration {
    remaining: BTreeSet<String>,
    handlers: Handlers,
    invalid: bool,
    open: bool,
}

/// One isolated runtime owned by a package worker thread.
///
/// The activation context only registers handlers. Ordinary project
/// script globals, module loading hooks and project handles are absent.
pub struct QuickJsBehavior {
    composites: BTreeSet<String>,
    // Drop all VM-owned values before the context and runtime.
    handlers: Handlers,
    services: Handlers,
    service_availability: Option<Handler>,
    command_availability: Option<Handler>,
    read_error_stack: Handler,
    service_turn: services::ServiceSlot,
    context: QuickJsContext,
    _runtime: QuickJsRuntimeHandle,
    interrupts: Arc<ScriptInterruptState>,
    cancellation: WorkerCancellation,
}

impl QuickJsBehavior {
    /// Loads the bundled module and closes its exact registration window.
    pub fn activate(
        source: &[u8],
        handlers: BTreeSet<String>,
        cancellation: WorkerCancellation,
    ) -> Result<Self, BehaviorError> {
        Self::activate_with_services(source, handlers, BTreeSet::new(), cancellation)
    }

    /// Loads a bundled module with separate declared feature and service bindings.
    pub fn activate_with_services(
        source: &[u8],
        handlers: BTreeSet<String>,
        services: BTreeSet<String>,
        cancellation: WorkerCancellation,
    ) -> Result<Self, BehaviorError> {
        Self::activate_with_composites(source, handlers, BTreeSet::new(), services, cancellation)
    }

    /// Activate a module whose composite handlers were declared in the manifest.
    pub fn activate_with_composites(
        source: &[u8],
        handlers: BTreeSet<String>,
        composites: BTreeSet<String>,
        services: BTreeSet<String>,
        cancellation: WorkerCancellation,
    ) -> Result<Self, BehaviorError> {
        Self::activate_module(source, handlers, composites, services, cancellation, None)
    }

    /// Loads a package into a fresh bounded author-test runtime with a fixed JavaScript clock.
    pub fn activate_for_author_test(
        source: &[u8],
        handlers: BTreeSet<String>,
        services: BTreeSet<String>,
        cancellation: WorkerCancellation,
    ) -> Result<Self, BehaviorError> {
        Self::activate_composites_for_author_test(source, handlers, BTreeSet::new(), services, cancellation)
    }

    /// Activate an isolated module including its declared composite providers.
    pub fn activate_composites_for_author_test(
        source: &[u8],
        handlers: BTreeSet<String>,
        composites: BTreeSet<String>,
        services: BTreeSet<String>,
        cancellation: WorkerCancellation,
    ) -> Result<Self, BehaviorError> {
        Self::activate_module(
            source,
            handlers,
            composites,
            services,
            cancellation,
            Some(AUTHOR_TEST_CLOCK),
        )
    }

    fn activate_module(
        source: &[u8],
        mut handlers: BTreeSet<String>,
        composites: BTreeSet<String>,
        services: BTreeSet<String>,
        cancellation: WorkerCancellation,
        bootstrap: Option<&str>,
    ) -> Result<Self, BehaviorError> {
        for name in &composites {
            if !handlers.remove(name) {
                return Err(BehaviorError::Bindings("undeclared composite handler".into()));
            }
        }
        let runtime = QuickJsRuntimeHandle::new().map_err(|_| BehaviorError::GuestFault)?;
        runtime.set_memory_limit(32 * 1024 * 1024);
        runtime.set_max_stack_size(SCRIPT_MAX_STACK_BYTES);
        let interrupts = Arc::new(ScriptInterruptState::new());
        let state = interrupts.clone();
        let cancelled = cancellation.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            if cancelled.is_cancelled() {
                return state.record_reason(ScriptInterruptReason::Cancelled);
            }
            state.should_interrupt()
        })));
        let context = QuickJsContext::full(&runtime).map_err(|_| BehaviorError::GuestFault)?;
        let read_error_stack = context.with(|ctx| {
            ctx.eval::<QuickJsFunction, _>(READ_ERROR_STACK)
                .map(|read| Persistent::save(&ctx, read))
                .map_err(|_| BehaviorError::GuestFault)
        })?;
        let mut behavior = Self {
            composites: composites.clone(),
            handlers: BTreeMap::new(),
            services: BTreeMap::new(),
            service_availability: None,
            command_availability: None,
            read_error_stack,
            service_turn: Rc::default(),
            context,
            _runtime: runtime,
            interrupts,
            cancellation,
        };
        (
            behavior.handlers,
            behavior.services,
            behavior.service_availability,
            behavior.command_availability,
        ) = behavior.timed(Duration::from_millis(250), || {
            behavior.context.with(|ctx| {
                if let Some(bootstrap) = bootstrap {
                    ctx.eval::<(), _>(bootstrap).map_err(|_| BehaviorError::GuestFault)?;
                }
                activate_module(ctx, source, handlers, composites, services, &behavior.read_error_stack)
            })
        })?;
        Ok(behavior)
    }

    /// Delivers the latest committed availability snapshot to the registered observer.
    pub fn notify_service_availability(&self, snapshot: &[u8]) -> Result<(), BehaviorError> {
        self.notify_availability(&self.service_availability, snapshot)
    }

    /// Delivers the latest committed project command availability to the registered observer.
    pub fn notify_command_availability(&self, snapshot: &[u8]) -> Result<(), BehaviorError> {
        self.notify_availability(&self.command_availability, snapshot)
    }

    fn notify_availability(&self, observer: &Option<Handler>, snapshot: &[u8]) -> Result<(), BehaviorError> {
        let Some(observer) = observer else {
            return Ok(());
        };
        self.timed(Duration::from_millis(20), || {
            self.context.with(|ctx| {
                let result = (|| {
                    let observer = observer.clone().restore(&ctx)?;
                    let result: MaybePromise = observer.call((ctx.json_parse(snapshot)?,))?;
                    settle(result)?;
                    Ok(())
                })();
                map_js(&ctx, result, &self.read_error_stack)
            })
        })
    }

    /// Invokes one privately bound handler with only the validated JSON input.
    pub fn invoke(
        &self,
        handler: &str,
        input: &[u8],
        maximum_output: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, BehaviorError> {
        if self.composites.contains(handler) {
            return Err(BehaviorError::Bindings(
                "composite decision requires a scoped caller".into(),
            ));
        }
        self.invoke_bound(&self.handlers, handler, input, maximum_output, timeout)
    }

    /// Invokes one privately bound service method with checked wire data.
    pub fn invoke_service(
        &self,
        handler: &str,
        input: &[u8],
        maximum_output: usize,
        deadline: Instant,
        host: Arc<dyn BehaviorServiceHost>,
    ) -> Result<Vec<u8>, BehaviorError> {
        self.run_service(handler, input, maximum_output, deadline, host)
    }

    fn invoke_bound(
        &self,
        bindings: &Handlers,
        handler: &str,
        input: &[u8],
        maximum_output: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, BehaviorError> {
        let function = bindings.get(handler).ok_or(BehaviorError::GuestFault)?;
        self.timed(timeout.min(Duration::from_millis(20)), || {
            self.context.with(|ctx| {
                let result = (|| {
                    let argument = ctx.json_parse(input)?;
                    let function = function.clone().restore(&ctx)?;
                    let result: MaybePromise = function.call((argument,))?;
                    let mut jobs = MAX_PROMISE_JOBS;
                    drain_jobs(&ctx, &mut jobs)?;
                    let result = result.result::<QuickJsValue>().ok_or(QuickJsError::WouldBlock)??;
                    let json = ctx.json_stringify(result)?;
                    drain_jobs(&ctx, &mut jobs)?;
                    json.map(|json| json.to_string().map(String::into_bytes)).transpose()
                })();
                let json = map_js(&ctx, result, &self.read_error_stack)?.ok_or(BehaviorError::InvalidResult)?;
                if json.len() > maximum_output {
                    return Err(BehaviorError::InvalidResult);
                }
                Ok(json)
            })
        })
    }

    fn timed<T>(&self, timeout: Duration, run: impl FnOnce() -> Result<T, BehaviorError>) -> Result<T, BehaviorError> {
        if self.cancellation.is_cancelled() {
            return Err(BehaviorError::Cancelled);
        }
        let start = Instant::now();
        let _entry = self
            .interrupts
            .begin(timeout, ScriptBudgets::default().max_instructions_per_load);
        let result = run();
        if self.cancellation.is_cancelled() {
            return Err(BehaviorError::Cancelled);
        }
        match self.interrupts.interrupt_reason() {
            ScriptInterruptReason::Cancelled => Err(BehaviorError::Cancelled),
            ScriptInterruptReason::Deadline | ScriptInterruptReason::InstructionBudget => Err(BehaviorError::Timeout),
            ScriptInterruptReason::None if start.elapsed() >= timeout => Err(BehaviorError::Timeout),
            ScriptInterruptReason::None => result,
        }
    }
}

fn activate_module(
    ctx: QuickJsCtx<'_>,
    source: &[u8],
    handlers: BTreeSet<String>,
    composites: BTreeSet<String>,
    services: BTreeSet<String>,
    read_error_stack: &Handler,
) -> Result<(Handlers, Handlers, Option<Handler>, Option<Handler>), BehaviorError> {
    let features = registration(handlers);
    let composites = registration(composites);
    let services = registration(services);
    let service_availability = registration(BTreeSet::from(["availability".into()]));
    let command_availability = registration(BTreeSet::from(["availability".into()]));
    let operation = (|| {
        let (module, ready) = Module::declare(ctx.clone(), BEHAVIOR_MODULE, source)?.eval()?;
        settle(MaybePromise::from_value(ready.into_value()))?;
        let entry: QuickJsObject = module.get("default")?;
        let activate: QuickJsFunction = entry.get("activate")?;
        let api = QuickJsObject::new(ctx.clone())?;
        let feature_api = binding_api(&ctx, features.clone())?;
        let composite = composites.clone();
        feature_api.set(
            "bindComposite",
            QuickJsFunc::from(move |name: String, function: QuickJsFunction<'_>| {
                bind_handler(&composite, &name, function)
            }),
        )?;
        api.set("features", feature_api)?;
        let service_api = binding_api(&ctx, services.clone())?;
        availability_api(&service_api, service_availability.clone())?;
        api.set("services", service_api)?;
        let commands = QuickJsObject::new(ctx.clone())?;
        availability_api(&commands, command_availability.clone())?;
        api.set("commands", commands)?;
        let result: MaybePromise = activate.call((api,))?;
        settle(result)?;
        Ok(())
    })();

    let mut feature_handlers = close_bindings(&features);
    feature_handlers.extend(close_bindings(&composites));
    let service_handlers = close_bindings(&services);
    let service_observer = close_bindings(&service_availability).remove("availability");
    let command_observer = close_bindings(&command_availability).remove("availability");
    if features.borrow().invalid
        || composites.borrow().invalid
        || services.borrow().invalid
        || service_availability.borrow().invalid
        || command_availability.borrow().invalid
    {
        return Err(BehaviorError::Bindings(
            "handler binding is duplicate or undeclared".into(),
        ));
    }
    map_js(&ctx, operation, read_error_stack)?;
    check_bindings(&features.borrow(), "feature")?;
    check_bindings(&composites.borrow(), "composite")?;
    check_bindings(&services.borrow(), "service")?;
    Ok((feature_handlers, service_handlers, service_observer, command_observer))
}

fn availability_api(
    api: &QuickJsObject<'_>,
    registration: Rc<RefCell<BindingRegistration>>,
) -> Result<(), QuickJsError> {
    api.set(
        "onAvailability",
        QuickJsFunc::from(move |observer: QuickJsFunction<'_>| bind_handler(&registration, "availability", observer)),
    )
}

fn registration(remaining: BTreeSet<String>) -> Rc<RefCell<BindingRegistration>> {
    Rc::new(RefCell::new(BindingRegistration {
        remaining,
        handlers: BTreeMap::new(),
        invalid: false,
        open: true,
    }))
}

fn binding_api<'js>(
    ctx: &QuickJsCtx<'js>,
    bindings: Rc<RefCell<BindingRegistration>>,
) -> Result<QuickJsObject<'js>, QuickJsError> {
    let api = QuickJsObject::new(ctx.clone())?;
    api.set(
        "bind",
        QuickJsFunc::from(move |name: String, function: QuickJsFunction<'_>| bind_handler(&bindings, &name, function)),
    )?;
    Ok(api)
}

fn bind_handler(
    registration: &RefCell<BindingRegistration>,
    name: &str,
    function: QuickJsFunction<'_>,
) -> Result<(), QuickJsError> {
    let ctx = function.ctx().clone();
    let mut binding = registration.borrow_mut();
    if !binding.open || !binding.remaining.remove(name) {
        binding.invalid = true;
        return Err(Exception::throw_type(
            &ctx,
            "handler binding is closed, duplicate, or undeclared",
        ));
    }
    binding
        .handlers
        .insert(name.to_owned(), Persistent::save(&ctx, function));
    Ok(())
}

fn close_bindings(registration: &RefCell<BindingRegistration>) -> Handlers {
    let mut registration = registration.borrow_mut();
    registration.open = false;
    std::mem::take(&mut registration.handlers)
}

fn check_bindings(registration: &BindingRegistration, kind: &str) -> Result<(), BehaviorError> {
    if !registration.remaining.is_empty() {
        return Err(BehaviorError::Bindings(format!(
            "missing {kind} handlers: {}",
            registration.remaining.iter().cloned().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(())
}

fn settle<'js>(value: MaybePromise<'js>) -> Result<QuickJsValue<'js>, QuickJsError> {
    let mut jobs = MAX_PROMISE_JOBS;
    drain_jobs(value.ctx(), &mut jobs)?;
    value.result().ok_or(QuickJsError::WouldBlock)?
}

fn drain_jobs(ctx: &QuickJsCtx<'_>, remaining: &mut usize) -> Result<(), QuickJsError> {
    while ctx.execute_pending_job() {
        *remaining = remaining.checked_sub(1).ok_or(QuickJsError::WouldBlock)?;
    }
    Ok(())
}

fn map_js<'js, T>(
    ctx: &QuickJsCtx<'js>,
    result: Result<T, QuickJsError>,
    read_error_stack: &Handler,
) -> Result<T, BehaviorError> {
    result.map_err(|error| {
        if !matches!(error, QuickJsError::Exception) {
            return BehaviorError::GuestFault;
        }
        let thrown = ctx.catch();
        if !thrown.is_error() {
            return BehaviorError::GuestFault;
        }
        let stack: Result<Option<String>, _> = read_error_stack
            .clone()
            .restore(ctx)
            .and_then(|read| read.call((thrown,)));
        match stack {
            Ok(Some(stack)) => behavior_position(&stack).unwrap_or(BehaviorError::GuestFault),
            Err(QuickJsError::Exception) => {
                drop(ctx.catch());
                BehaviorError::GuestFault
            }
            _ => BehaviorError::GuestFault,
        }
    })
}

fn behavior_position(stack: &str) -> Option<BehaviorError> {
    let (line, column) = script_position(stack, BEHAVIOR_MODULE)?;
    Some(BehaviorError::GuestException { line, column })
}

fn script_position(stack: &str, file: &str) -> Option<(u32, u32)> {
    stack.lines().find_map(|frame| {
        let location = frame.trim().strip_prefix("at ")?;
        let location = match location.strip_suffix(')') {
            Some(location) => location.rsplit_once(" (")?.1,
            None => location,
        };
        let coordinates = location.strip_prefix(file)?.strip_prefix(':')?;
        let (line, column) = coordinates.split_once(':')?;
        let (line, column) = (line.parse().ok()?, column.parse().ok()?);
        (line > 0 && column > 0).then_some((line, column))
    })
}
