use std::{
    num::NonZeroUsize,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use golden_io::{BoundedWorker, RetirementPool, WorkerCancellation, WorkerLimits, WorkerReceive};
use golden_wasm::{
    CompiledWasm, MAX_COMPILED_ENTRIES, MAX_MODULE_BYTES, MAX_PAYLOAD_BYTES, WasmError, WasmRuntime, fuel_budget,
};

const WAIT: Duration = Duration::from_secs(2);
const ABI: &str = r#"
    (memory (export "memory") 2)
    (func (export "alloc") (param i32) (result i32) i32.const 0)
"#;

fn module(body: &str) -> Vec<u8> {
    wat::parse_str(format!("(module {ABI} {body})")).unwrap()
}

fn echo() -> Vec<u8> {
    module(r#"(func (export "run") (param i32 i32) (result i64) local.get 1 i64.extend_i32_u)"#)
}

fn run(module: &CompiledWasm, input: &[u8], maximum: usize) -> Result<Vec<u8>, WasmError> {
    module.run(input, maximum, Instant::now() + WAIT, &WorkerCancellation::default())
}

#[test]
fn admits_only_the_bounded_core_abi() {
    let runtime = WasmRuntime::new().unwrap();
    assert!(matches!(
        runtime.compile(&vec![0; MAX_MODULE_BYTES + 1]),
        Err(WasmError::ModuleTooLarge)
    ));
    let valid_run = r#"(func (export "run") (param i32 i32) (result i64) i64.const 0)"#;
    for source in [
        format!(r#"(module (import "host" "call" (func)) {ABI} {valid_run})"#),
        format!(r#"(module {ABI} (memory 1) {valid_run})"#),
        format!(
            r#"(module (memory (export "memory") 257) (func (export "alloc") (param i32) (result i32) i32.const 0) {valid_run})"#
        ),
        format!(
            r#"(module (memory (export "memory") i64 1) (func (export "alloc") (param i32) (result i32) i32.const 0) {valid_run})"#
        ),
        format!(r#"(module {ABI} (func (export "run") (param i32 i32) (result i32) i32.const 0))"#),
    ] {
        let bytes = wat::parse_str(source).unwrap();
        assert!(matches!(runtime.compile(&bytes), Err(WasmError::InvalidModule(_))));
    }
    let valid = runtime.compile(&echo()).unwrap();
    assert_eq!(run(&valid, b"golden", 16).unwrap(), b"golden");
}

#[test]
fn validates_allocator_and_result_spans_before_copying() {
    let runtime = WasmRuntime::new().unwrap();
    let bad_allocator = wat::parse_str(
        r#"(module
        (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const -1)
        (func (export "run") (param i32 i32) (result i64) i64.const 0))"#,
    )
    .unwrap();
    assert_eq!(
        run(&runtime.compile(&bad_allocator).unwrap(), b"a", 32),
        Err(WasmError::InvalidSpan)
    );
    let bad_span = module(r#"(func (export "run") (param i32 i32) (result i64) i64.const 0xffffffff00000002)"#);
    assert_eq!(
        run(&runtime.compile(&bad_span).unwrap(), b"", 32),
        Err(WasmError::InvalidSpan)
    );
    let oversize = module(r#"(func (export "run") (param i32 i32) (result i64) i64.const 1048577)"#);
    assert_eq!(
        run(&runtime.compile(&oversize).unwrap(), b"", usize::MAX),
        Err(WasmError::OutputTooLarge)
    );
    let echo = runtime.compile(&echo()).unwrap();
    assert_eq!(run(&echo, b"ab", 1), Err(WasmError::OutputTooLarge));
    assert_eq!(
        run(&echo, &vec![0; MAX_PAYLOAD_BYTES + 1], 32),
        Err(WasmError::InputTooLarge)
    );
}

#[test]
fn meters_initialization_and_resets_guest_state_between_calls() {
    let runtime = WasmRuntime::new().unwrap();
    let start_loop = module(
        r#"
        (func $init (loop br 0))
        (start $init)
        (func (export "run") (param i32 i32) (result i64) i64.const 0)
    "#,
    );
    assert_eq!(
        run(&runtime.compile(&start_loop).unwrap(), b"", 16),
        Err(WasmError::FuelExhausted)
    );
    let fresh_instance = module(
        r#"
        (global $counter (mut i32) (i32.const 0))
        (func (export "run") (param i32 i32) (result i64)
            global.get $counter i32.const 1 i32.add global.set $counter
            i32.const 0 global.get $counter i32.store8
            i64.const 1)
    "#,
    );
    let guest = runtime.compile(&fresh_instance).unwrap();
    assert_eq!(run(&guest, b"", 16).unwrap(), [1]);
    assert_eq!(run(&guest, b"", 16).unwrap(), [1]);
    assert_eq!(
        guest.run(b"", 16, Instant::now(), &WorkerCancellation::default()),
        Err(WasmError::TimedOut)
    );
}

#[test]
fn runs_a_packed_little_endian_workload_with_the_published_fuel_schedule() {
    let runtime = WasmRuntime::new().unwrap();
    let bytes = module(
        r#"
        (func (export "run") (param $ptr i32) (param $len i32) (result i64)
            (local $index i32)
            (block $done (loop $next
                local.get $index local.get $len i32.ge_u br_if $done
                local.get $index
                local.get $index i32.load i32.const 2 i32.mul i32.store
                local.get $index i32.const 4 i32.add local.set $index
                br $next))
            local.get $len i64.extend_i32_u)
    "#,
    );
    assert_eq!(fuel_budget(Duration::from_millis(50)), 1_275_000);
    let guest = runtime.compile(&bytes).unwrap();
    let input: Vec<u8> = (0..16_384u32).flat_map(u32::to_le_bytes).collect();
    let expected: Vec<u8> = (0..16_384u32).flat_map(|value| (value * 2).to_le_bytes()).collect();
    assert_eq!(
        guest
            .run(
                &input,
                expected.len(),
                Instant::now() + Duration::from_millis(50),
                &WorkerCancellation::default()
            )
            .unwrap(),
        expected
    );
}

#[test]
fn cache_capacity_counts_live_images_and_reclaims_unused_entries() {
    let runtime = WasmRuntime::new().unwrap();
    let mut held = Vec::new();
    for value in 0..MAX_COMPILED_ENTRIES {
        let bytes = module(&format!(
            r#"(func (export "run") (param i32 i32) (result i64)
            i32.const 0 i32.const {value} i32.store8 i64.const 1)"#
        ));
        held.push(runtime.compile(&bytes).unwrap());
    }
    assert!(matches!(runtime.compile(&echo()), Err(WasmError::CacheFull)));
    held.pop();
    assert_eq!(run(&runtime.compile(&echo()).unwrap(), b"ok", 4).unwrap(), b"ok");
    assert_eq!(run(&held[0], b"", 4).unwrap(), [0]);
}

#[test]
fn a_real_worker_can_run_again_after_a_trap_and_retire_on_cancellation() {
    let runtime = WasmRuntime::new().unwrap();
    let bytes = module(
        r#"
        (func (export "run") (param i32 i32) (result i64)
            local.get 0 i32.load8_u
            i32.const 1 i32.eq if unreachable end
            local.get 0 i32.load8_u
            i32.const 2 i32.eq if (loop br 0) end
            local.get 1 i64.extend_i32_u)
    "#,
    );
    let guest = runtime.compile(&bytes).unwrap();
    let pool = RetirementPool::new(NonZeroUsize::new(1).unwrap());
    let (begin, entered) = mpsc::sync_channel(0);
    let (reply, result) = mpsc::channel();
    let caller = thread::current().id();
    let worker = BoundedWorker::<u8, ()>::spawn(
        "wasm-conformance-worker",
        &pool,
        WorkerLimits {
            command_items: 1,
            command_weight: 1,
            event_items: 1,
            event_weight: 1,
        },
        move |worker| {
            assert_ne!(thread::current().id(), caller);
            while let WorkerReceive::Command(input) = worker.receive_until(Instant::now() + WAIT) {
                if input == 2 {
                    begin.send(()).unwrap();
                }
                let value = guest.run(&[input], 1, Instant::now() + WAIT, worker.cancellation());
                reply.send(value).unwrap();
            }
        },
    )
    .unwrap();
    worker.send_weighted(1, 1).unwrap();
    assert_eq!(result.recv_timeout(WAIT).unwrap(), Err(WasmError::GuestTrap));
    worker.send_weighted(8, 1).unwrap();
    assert_eq!(result.recv_timeout(WAIT).unwrap().unwrap(), [8]);
    worker.send_weighted(2, 1).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    worker.cancel();
    assert_eq!(result.recv_timeout(WAIT).unwrap(), Err(WasmError::Cancelled));
    assert!(worker.wait_for_exit(WAIT));
    assert!(pool.wait_for_idle(WAIT));
}
