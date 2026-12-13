use std::collections::VecDeque;

use golden_extensions::{ExtensionDiscovery, split_qualified_id};
use wasmtime::{Config, Engine, Instance, Module, Store, StoreLimitsBuilder, Trap};

use crate::{MAX_OPERATION_BYTES, OperationError, OperationRequest};

const MAX_MODULE_BYTES: usize = 2 * 1024 * 1024;
const MAX_COMPILED_BYTES: usize = 8 * 1024 * 1024;
const MAX_MODULES: usize = 8;
const MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;
const MAX_TABLE_ELEMENTS: usize = 4096;
const FUEL: u64 = 10_000_000;

/// A bounded, import-free package operation prepared for execution on an app worker.
#[derive(Clone)]
pub struct CompiledOperation {
    module: Module,
    entry: String,
}

impl CompiledOperation {
    /// Validate and compile a package module with the standard Golden operation ABI.
    pub fn prepare(source: &[u8], entry: &str) -> Result<Self, OperationError> {
        let engine = GuestEngine::new()?;
        let module = engine.compile(source)?;
        Ok(Self {
            module,
            entry: entry.into(),
        })
    }

    /// Execute immutable data on the calling worker with the standard fuel and memory limits.
    pub fn run(&self, input: &[u8]) -> Result<Vec<u8>, OperationError> {
        if input.len() > MAX_OPERATION_BYTES {
            return Err(OperationError::InputTooLarge);
        }
        execute(self.module.engine(), &self.module, &self.entry, input)
    }
}

struct CompiledModule {
    package: String,
    path: String,
    result: Result<Module, OperationError>,
}

pub(super) struct GuestEngine {
    engine: Engine,
    modules: VecDeque<CompiledModule>,
}

impl GuestEngine {
    pub fn new() -> Result<Self, OperationError> {
        let mut config = Config::new();
        config.consume_fuel(true).wasm_memory64(false).wasm_multi_memory(false);
        let engine = Engine::new(&config).map_err(|error| OperationError::Initialization(diagnostic(error)))?;
        Ok(Self {
            engine,
            modules: VecDeque::new(),
        })
    }

    pub fn invoke(
        &mut self,
        catalog: &ExtensionDiscovery,
        request: &OperationRequest,
    ) -> Result<Vec<u8>, OperationError> {
        let (package_id, operation_id) = split_qualified_id(&request.operation).ok_or(OperationError::InvalidId)?;
        let unavailable = || OperationError::Unavailable(request.operation.clone());
        let package = catalog.get(package_id).ok_or_else(unavailable)?;
        let operation = package
            .manifest()
            .operations
            .iter()
            .find(|operation| operation.id == operation_id)
            .ok_or_else(unavailable)?;
        let source = package.asset(&operation.module).ok_or_else(unavailable)?;
        let module = self.module(package_id, &operation.module, source)?;

        if !request.project.is_current() {
            return Err(OperationError::Retired);
        }
        execute(&self.engine, &module, &operation.entry, &request.input)
    }

    fn module(&mut self, package: &str, path: &str, source: &[u8]) -> Result<Module, OperationError> {
        let entry = if let Some(index) = self
            .modules
            .iter()
            .position(|entry| entry.package == package && entry.path == path)
        {
            self.modules.remove(index).expect("position is current")
        } else {
            if self.modules.len() == MAX_MODULES {
                self.modules.pop_front();
            }
            CompiledModule {
                package: package.into(),
                path: path.into(),
                result: self.compile(source),
            }
        };
        let result = entry.result.clone();
        self.modules.push_back(entry);
        result
    }

    fn compile(&self, source: &[u8]) -> Result<Module, OperationError> {
        if source.len() > MAX_MODULE_BYTES {
            return Err(OperationError::ModuleTooLarge);
        }
        let module =
            Module::new(&self.engine, source).map_err(|error| OperationError::Compilation(diagnostic(error)))?;
        if module.imports().next().is_some() {
            return Err(OperationError::Imports);
        }
        let image = module.image_range();
        if image.end.addr() - image.start.addr() > MAX_COMPILED_BYTES {
            return Err(OperationError::ModuleTooLarge);
        }
        Ok(module)
    }
}

fn execute(engine: &Engine, module: &Module, entry: &str, input: &[u8]) -> Result<Vec<u8>, OperationError> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(MAX_MEMORY_BYTES)
        .table_elements(MAX_TABLE_ELEMENTS)
        .instances(1)
        .memories(1)
        .tables(1)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(engine, limits);
    store.limiter(|limits| limits);
    store
        .set_fuel(FUEL)
        .map_err(|error| OperationError::Initialization(diagnostic(error)))?;
    let instance = Instance::new(&mut store, module, &[]).map_err(trap)?;
    let memory = instance
        .get_memory(&mut store, "memory")
        .ok_or_else(|| OperationError::Abi("expected `memory` export".into()))?;
    let allocate = instance
        .get_typed_func::<u32, u32>(&mut store, "golden_alloc")
        .map_err(|error| OperationError::Abi(diagnostic(error)))?;
    let operation = instance
        .get_typed_func::<(u32, u32), u64>(&mut store, entry)
        .map_err(|error| OperationError::Abi(diagnostic(error)))?;
    let input_len = input.len() as u32;
    let input_ptr = allocate.call(&mut store, input_len).map_err(trap)?;
    memory
        .write(&mut store, input_ptr as usize, input)
        .map_err(|_| OperationError::Abi("input buffer is outside guest memory".into()))?;
    let reply = operation.call(&mut store, (input_ptr, input_len)).map_err(trap)?;
    let len = (reply as u32) as usize;
    if len > MAX_OPERATION_BYTES {
        return Err(OperationError::OutputTooLarge);
    }
    let address = (reply >> 32) as usize;
    let output = address
        .checked_add(len)
        .and_then(|end| memory.data(&store).get(address..end))
        .ok_or_else(|| OperationError::Abi("output buffer is outside guest memory".into()))?;
    Ok(output.to_vec())
}

fn trap(error: wasmtime::Error) -> OperationError {
    if error.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) {
        OperationError::Fuel
    } else {
        OperationError::Trap(diagnostic(error))
    }
}

fn diagnostic(error: impl std::fmt::Display) -> String {
    // Keep diagnostics bounded even when a guest includes long export names.
    use std::fmt::Write as _;
    struct Bounded(String);
    impl std::fmt::Write for Bounded {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            let remaining = 4096 - self.0.len();
            if text.len() <= remaining {
                self.0.push_str(text);
                Ok(())
            } else {
                self.0.push_str(&text[..text.floor_char_boundary(remaining)]);
                Err(std::fmt::Error)
            }
        }
    }
    let mut output = Bounded(String::new());
    let _ = write!(output, "{error:#}");
    output.0
}
