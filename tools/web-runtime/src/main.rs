#[cfg(windows)]
fn main() -> std::process::ExitCode {
    eprintln!("Start the browser runtime with the CEF sandbox bootstrap.");
    std::process::ExitCode::FAILURE
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(golden_web_runtime::run() as u8)
}
