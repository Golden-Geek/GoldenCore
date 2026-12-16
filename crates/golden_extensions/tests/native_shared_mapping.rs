#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[path = "fixtures/native_shared_mapping.rs"]
mod fixture;

fn main() {
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    fixture::run();
}
