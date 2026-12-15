use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use golden_io::WorkerCancellation;
use rquickjs::{Exception, Module, Persistent, promise::MaybePromise};

use super::*;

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
    /// QuickJS could no longer complete the current operation safely.
    GuestFault,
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
    // Drop all VM-owned values before the context and runtime.
    handlers: Handlers,
    services: Handlers,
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
        let mut behavior = Self {
            handlers: BTreeMap::new(),
            services: BTreeMap::new(),
            context,
            _runtime: runtime,
            interrupts,
            cancellation,
        };
        (behavior.handlers, behavior.services) = behavior.timed(Duration::from_millis(250), || {
            behavior
                .context
                .with(|ctx| activate_module(ctx, source, handlers, services))
        })?;
        Ok(behavior)
    }

    /// Invokes one privately bound handler with only the validated JSON input.
    pub fn invoke(
        &self,
        handler: &str,
        input: &[u8],
        maximum_output: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, BehaviorError> {
        self.invoke_bound(&self.handlers, handler, input, maximum_output, timeout)
    }

    /// Invokes one privately bound service method with checked wire data.
    pub fn invoke_service(
        &self,
        handler: &str,
        input: &[u8],
        maximum_output: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, BehaviorError> {
        self.invoke_bound(&self.services, handler, input, maximum_output, timeout)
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
                    let result = settle(result)?;
                    let Some(json) = ctx.json_stringify(result)? else {
                        return Ok(None);
                    };
                    Ok(Some(json.to_string()?.into_bytes()))
                })();
                let json = map_js(&ctx, result)?.ok_or(BehaviorError::InvalidResult)?;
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
    services: BTreeSet<String>,
) -> Result<(Handlers, Handlers), BehaviorError> {
    let features = registration(handlers);
    let services = registration(services);
    let operation = (|| {
        let (module, ready) = Module::declare(ctx.clone(), "behavior.js", source)?.eval()?;
        settle(MaybePromise::from_value(ready.into_value()))?;
        let entry: QuickJsObject = module.get("default")?;
        let activate: QuickJsFunction = entry.get("activate")?;
        let api = QuickJsObject::new(ctx.clone())?;
        api.set("features", binding_api(&ctx, features.clone())?)?;
        api.set("services", binding_api(&ctx, services.clone())?)?;
        let result: MaybePromise = activate.call((api,))?;
        settle(result)?;
        Ok(())
    })();

    let feature_handlers = close_bindings(&features);
    let service_handlers = close_bindings(&services);
    if features.borrow().invalid || services.borrow().invalid {
        return Err(BehaviorError::Bindings(
            "handler binding is duplicate or undeclared".into(),
        ));
    }
    map_js(&ctx, operation)?;
    check_bindings(&features.borrow(), "feature")?;
    check_bindings(&services.borrow(), "service")?;
    Ok((feature_handlers, service_handlers))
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
        QuickJsFunc::from(move |name: String, function: QuickJsFunction<'_>| {
            let ctx = function.ctx().clone();
            let mut binding = bindings.borrow_mut();
            if !binding.open || !binding.remaining.remove(&name) {
                binding.invalid = true;
                return Err(Exception::throw_type(
                    &ctx,
                    "handler binding is closed, duplicate, or undeclared",
                ));
            }
            binding.handlers.insert(name, Persistent::save(&ctx, function));
            Ok(())
        }),
    )?;
    Ok(api)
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
    // Don't retain orphaned jobs across invocations. With no async host services
    // an unresolved promise can only be completed by the current bounded job queue.
    for _ in 0..64 {
        if !value.ctx().execute_pending_job() {
            return value.result().ok_or(QuickJsError::WouldBlock)?;
        }
    }
    Err(QuickJsError::WouldBlock)
}

fn map_js<T>(ctx: &QuickJsCtx<'_>, result: Result<T, QuickJsError>) -> Result<T, BehaviorError> {
    result.map_err(|error| {
        if matches!(error, QuickJsError::Exception) {
            // Discard the exception without invoking guest string conversion.
            drop(ctx.catch());
        }
        BehaviorError::GuestFault
    })
}
