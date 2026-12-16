#[cfg(target_os = "linux")]
#[path = "fixtures/linux_owned_process.rs"]
mod fixture;

fn main() {
    #[cfg(target_os = "linux")]
    fixture::run();
}
