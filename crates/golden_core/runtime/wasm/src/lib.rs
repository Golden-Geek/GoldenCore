//! Bounded execution of the Golden core Wasm guest ABI.

use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use golden_io::WorkerCancellation;
use sha2::{Digest, Sha256};
use thiserror::Error;
use wasmtime::{
    Config, Engine, ExternType, Instance, Module, Store, StoreLimits, StoreLimitsBuilder, Trap, UpdateDeadline, ValType,
};

mod clock;
use clock::EpochClock;

/// Largest accepted portable core module.
pub const MAX_MODULE_BYTES: usize = golden_extensions::MAX_WASM_MODULE_BYTES as usize;
/// Maximum linear memory for an instance.
pub const MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum bytes in either direction of the binary ABI.
pub const MAX_PAYLOAD_BYTES: usize = golden_extensions::MAX_PACKED_BYTES as usize;
/// Maximum compiled images retained by one runtime.
pub const MAX_COMPILED_ENTRIES: usize = 8;
/// Maximum combined size of those compiled images.
pub const MAX_COMPILED_BYTES: usize = 64 * 1024 * 1024;
const MAX_STACK_BYTES: usize = 512 * 1024;
const MAX_TABLE_ELEMENTS: usize = 4096;
const MAX_CALL_TIME: Duration = Duration::from_secs(2);

/// Stable failure categories for the caller's ordinary extension diagnostics.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum WasmError {
    #[error("could not initialize the Wasm runtime: {0}")]
    Unavailable(String),
    #[error("invalid Wasm module: {0}")]
    InvalidModule(String),
    #[error("Wasm module exceeds the 2 MiB limit")]
    ModuleTooLarge,
    #[error("the compiled Wasm cache is at capacity")]
    CacheFull,
    #[error("Wasm input exceeds the host byte limit")]
    InputTooLarge,
    #[error("Wasm output exceeds the host byte limit")]
    OutputTooLarge,
    #[error("Wasm returned a span outside its linear memory")]
    InvalidSpan,
    #[error("the Wasm invocation exhausted its fuel")]
    FuelExhausted,
    #[error("the Wasm invocation reached its deadline")]
    TimedOut,
    #[error("the Wasm invocation was cancelled")]
    Cancelled,
    #[error("the Wasm guest trapped")]
    GuestTrap,
}

struct Runtime {
    engine: Engine,
    clock: EpochClock,
}

/// An engine and bounded cache owned by the extension host.
///
/// Compilation may block and belongs on the preparation path. Invocation belongs
/// on an admitted execution worker. Neither holds the cache while running guest code.
pub struct WasmRuntime {
    runtime: Arc<Runtime>,
    cache: Mutex<VecDeque<CacheEntry>>,
}

struct CacheEntry {
    digest: [u8; 32],
    compiled: Arc<Compiled>,
}

/// Validated compiled code. Each call creates a fresh store and instance.
#[derive(Clone)]
pub struct CompiledWasm(Arc<Compiled>);

struct Compiled {
    runtime: Arc<Runtime>,
    module: Module,
    image_bytes: usize,
}

impl WasmRuntime {
    pub fn new() -> Result<Self, WasmError> {
        let mut config = Config::new();
        config
            .consume_fuel(true)
            .epoch_interruption(true)
            .max_wasm_stack(MAX_STACK_BYTES)
            .memory_reservation(MAX_MEMORY_BYTES as u64)
            .memory_reservation_for_growth(0)
            .memory_init_cow(false)
            .wasm_custom_page_sizes(false)
            .wasm_multi_memory(false)
            .wasm_memory64(false);
        let engine = Engine::new(&config).map_err(|error| WasmError::Unavailable(error.to_string()))?;
        let clock = EpochClock::start(engine.clone()).map_err(|error| WasmError::Unavailable(error.to_string()))?;
        Ok(Self {
            runtime: Arc::new(Runtime { engine, clock }),
            cache: Mutex::new(VecDeque::new()),
        })
    }

    /// Validates and compiles bytes under this engine's fixed settings.
    pub fn compile(&self, bytes: &[u8]) -> Result<CompiledWasm, WasmError> {
        if bytes.len() > MAX_MODULE_BYTES {
            return Err(WasmError::ModuleTooLarge);
        }
        let digest = Sha256::digest(bytes).into();
        let mut cache = self.cache.lock().expect("compiled Wasm cache poisoned");
        if let Some(index) = cache.iter().position(|entry| entry.digest == digest) {
            let entry = cache.remove(index).expect("known compiled module");
            let module = CompiledWasm(entry.compiled.clone());
            cache.push_back(entry);
            return Ok(module);
        }

        if cache.len() == MAX_COMPILED_ENTRIES && cache.iter().all(|entry| Arc::strong_count(&entry.compiled) != 1) {
            return Err(WasmError::CacheFull);
        }
        let module = Module::from_binary(&self.runtime.engine, bytes)
            .map_err(|error| WasmError::InvalidModule(error.to_string()))?;
        validate_abi(&module)?;
        let image = module.image_range();
        let image_bytes = image.end.addr() - image.start.addr();
        if image_bytes > MAX_COMPILED_BYTES {
            return Err(WasmError::CacheFull);
        }
        let mut retained: usize = cache.iter().map(|entry| entry.compiled.image_bytes).sum();
        let leased: usize = cache
            .iter()
            .filter(|entry| Arc::strong_count(&entry.compiled) != 1)
            .map(|entry| entry.compiled.image_bytes)
            .sum();
        if image_bytes + leased > MAX_COMPILED_BYTES {
            return Err(WasmError::CacheFull);
        }
        while cache.len() == MAX_COMPILED_ENTRIES || retained + image_bytes > MAX_COMPILED_BYTES {
            let index = cache
                .iter()
                .position(|entry| Arc::strong_count(&entry.compiled) == 1)
                .expect("enough compiled images can be evicted");
            retained -= cache
                .remove(index)
                .expect("evictable compiled image")
                .compiled
                .image_bytes;
        }

        let compiled = Arc::new(Compiled {
            runtime: self.runtime.clone(),
            module,
            image_bytes,
        });
        cache.push_back(CacheEntry {
            digest,
            compiled: compiled.clone(),
        });
        Ok(CompiledWasm(compiled))
    }
}

fn validate_abi(module: &Module) -> Result<(), WasmError> {
    let invalid = |message: &str| WasmError::InvalidModule(message.to_owned());
    if module.imports().next().is_some() {
        return Err(invalid("core Wasm guests require zero imports"));
    }
    let Some(ExternType::Memory(memory)) = module.get_export("memory") else {
        return Err(invalid("export memory as `memory`"));
    };
    if memory.is_shared() || memory.is_64() || memory.minimum() > (MAX_MEMORY_BYTES as u64 / memory.page_size()) {
        return Err(invalid("memory must be 32-bit, unshared and within 16 MiB"));
    }
    let valid_function = |name, params, result| {
        let Some(ExternType::Func(call)) = module.get_export(name) else {
            return false;
        };
        let mut input = call.params();
        let results = call.results().collect::<Vec<_>>();
        input.len() == params
            && input.all(|value| matches!(value, ValType::I32))
            && matches!(
                (results.as_slice(), result),
                ([ValType::I32], false) | ([ValType::I64], true)
            )
    };
    if !valid_function("alloc", 1, false) || !valid_function("run", 2, true) {
        return Err(invalid("export alloc(i32) -> i32 and run(i32, i32) -> i64"));
    }
    Ok(())
}

/// Fuel budget for one call, including its start function and allocator.
pub fn fuel_budget(time: Duration) -> u64 {
    const BASE: u64 = 25_000;
    const PER_MILLISECOND: u64 = 25_000;
    const CAP: u64 = 10_000_000;
    (BASE + PER_MILLISECOND * time.min(MAX_CALL_TIME).as_millis() as u64).min(CAP)
}

impl CompiledWasm {
    /// Runs one invocation using the caller's remaining deadline and output budget.
    pub fn run(
        &self,
        input: &[u8],
        maximum_output: usize,
        deadline: Instant,
        cancellation: &WorkerCancellation,
    ) -> Result<Vec<u8>, WasmError> {
        self.run_with_fuel(input, maximum_output, deadline, cancellation, fuel_budget)
    }

    fn run_with_fuel(
        &self,
        input: &[u8],
        maximum_output: usize,
        deadline: Instant,
        cancellation: &WorkerCancellation,
        fuel: impl FnOnce(Duration) -> u64,
    ) -> Result<Vec<u8>, WasmError> {
        if input.len() > MAX_PAYLOAD_BYTES {
            return Err(WasmError::InputTooLarge);
        }
        let start = Instant::now();
        let deadline = deadline.min(start + MAX_CALL_TIME);
        check_live(deadline, cancellation)?;
        let _active = self.0.runtime.clock.enter();
        let mut store = Store::new(
            &self.0.runtime.engine,
            StoreLimitsBuilder::new()
                .memory_size(MAX_MEMORY_BYTES)
                .table_elements(MAX_TABLE_ELEMENTS)
                .memories(1)
                .tables(1)
                .instances(1)
                .build(),
        );
        store.limiter(|limits: &mut StoreLimits| limits);
        store
            .set_fuel(fuel(deadline.saturating_duration_since(start)))
            .map_err(execution_error)?;
        store.set_epoch_deadline(1);
        let owner = cancellation.clone();
        store.epoch_deadline_callback(move |_| {
            check_live(deadline, &owner).map_err(wasmtime::Error::new)?;
            Ok(UpdateDeadline::Continue(1))
        });

        let result = (|| {
            let instance = Instance::new(&mut store, &self.0.module, &[]).map_err(execution_error)?;
            check_live(deadline, cancellation)?;
            let memory = instance.get_memory(&mut store, "memory").ok_or(WasmError::GuestTrap)?;
            let alloc = instance
                .get_typed_func::<i32, i32>(&mut store, "alloc")
                .map_err(execution_error)?;
            let run = instance
                .get_typed_func::<(i32, i32), i64>(&mut store, "run")
                .map_err(execution_error)?;
            let pointer = alloc.call(&mut store, input.len() as i32).map_err(execution_error)?;
            check_live(deadline, cancellation)?;
            let input_span = span(pointer as u32, input.len() as u32, memory.data_size(&store))?;
            memory
                .write(&mut store, input_span.start, input)
                .map_err(|_| WasmError::InvalidSpan)?;
            let result = run
                .call(&mut store, (pointer, input.len() as i32))
                .map_err(execution_error)? as u64;
            check_live(deadline, cancellation)?;
            let size = result as u32;
            if size as usize > maximum_output.min(MAX_PAYLOAD_BYTES) {
                return Err(WasmError::OutputTooLarge);
            }
            let output_span = span((result >> 32) as u32, size, memory.data_size(&store))?;
            Ok(memory.data(&store)[output_span].to_vec())
        })();
        check_live(deadline, cancellation)?;
        result
    }
}

fn span(start: u32, count: u32, memory_size: usize) -> Result<Range<usize>, WasmError> {
    let end = start
        .checked_add(count)
        .filter(|end| *end as usize <= memory_size)
        .ok_or(WasmError::InvalidSpan)?;
    Ok(start as usize..end as usize)
}

fn check_live(deadline: Instant, cancellation: &WorkerCancellation) -> Result<(), WasmError> {
    if cancellation.is_cancelled() {
        return Err(WasmError::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(WasmError::TimedOut);
    }
    Ok(())
}

fn execution_error(error: wasmtime::Error) -> WasmError {
    match (error.downcast_ref::<WasmError>(), error.downcast_ref::<Trap>()) {
        (Some(WasmError::Cancelled), _) => WasmError::Cancelled,
        (Some(WasmError::TimedOut), _) => WasmError::TimedOut,
        (_, Some(Trap::OutOfFuel)) => WasmError::FuelExhausted,
        _ => WasmError::GuestTrap,
    }
}

#[cfg(test)]
#[path = "../tests/support/deadline.rs"]
mod deadline_tests;
