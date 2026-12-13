use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
};

use crate::{parameter::ParamValue, presets::interpolate};

thread_local! {
    static MEASURED_ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_allocation() {
    // The test runner can execute other tests concurrently. Only the measuring thread counts.
    let _ = MEASURED_ALLOCATIONS.try_with(|count| {
        if let Some(value) = count.get() {
            count.set(Some(value + 1));
        }
    });
}

struct TestAllocator;

// SAFETY: pointers and layouts are unchanged. Only calls on the measuring thread are counted.
unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_allocation();
        unsafe { System.realloc(pointer, layout, size) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

#[test]
fn basic_interpolation_kernel_does_not_allocate() {
    let inputs = [
        (ParamValue::Int(1), ParamValue::Int(4000)),
        (ParamValue::Float(0.0), ParamValue::Float(100.0)),
        (ParamValue::Vec2(0.0, 0.1), ParamValue::Vec2(1.0, 10.0)),
        (ParamValue::Vec3(0.0, 0.1, 0.2), ParamValue::Vec3(1.0, 10.0, 100.0)),
    ];
    MEASURED_ALLOCATIONS.set(Some(0));
    for index in 0..10_000 {
        let (start, end) = &inputs[index % inputs.len()];
        black_box(interpolate(
            black_box(start),
            black_box(end),
            black_box(index as f64 / 10_000.0),
        ));
    }
    assert_eq!(MEASURED_ALLOCATIONS.replace(None), Some(0));
}
