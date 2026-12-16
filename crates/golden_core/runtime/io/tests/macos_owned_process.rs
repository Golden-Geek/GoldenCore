#[cfg(target_os = "macos")]
#[path = "fixtures/macos_owned_process.rs"]
mod fixture;

fn main() {
    #[cfg(target_os = "macos")]
    fixture::run();
}
