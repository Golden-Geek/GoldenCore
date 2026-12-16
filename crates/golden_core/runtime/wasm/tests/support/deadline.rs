use std::time::{Duration, Instant};

use super::{WasmError, WasmRuntime};
use golden_io::WorkerCancellation;

#[test]
fn epoch_interrupts_a_live_call_and_the_same_module_can_run_again() {
    let runtime = WasmRuntime::new().unwrap();
    let bytes = wat::parse_str(
        r#"(module
        (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64)
            local.get 0 i32.load8_u
            if (loop br 0) end
            local.get 1 i64.extend_i32_u))"#,
    )
    .unwrap();
    let guest = runtime.compile(&bytes).unwrap();
    let cancellation = WorkerCancellation::default();
    let start = Instant::now();
    // Let fuel outlast the deadline so this exercises epoch interruption independently.
    assert_eq!(
        guest.run_with_fuel(&[1], 1, start + Duration::from_millis(100), &cancellation, |_| {
            8_000_000_000
        }),
        Err(WasmError::TimedOut)
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(
        guest
            .run(&[0], 1, Instant::now() + Duration::from_secs(1), &cancellation)
            .unwrap(),
        [0]
    );
}
