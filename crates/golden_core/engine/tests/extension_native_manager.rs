#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
extern crate golden_engine as golden_core;

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
#[path = "fixtures/native_manager.rs"]
mod fixture;

fn main() {
    #[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
    fixture::run();
}
