use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::RecvTimeoutError,
};
use std::time::{Duration, Instant};

use cef::{rc::Rc, *};
use golden_video::web::{Command, Event, PROTOCOL_VERSION};

mod controls;
mod frames;
mod input;
mod local;
#[cfg(target_os = "macos")]
mod macos;
mod pages;
mod pipe;

#[cfg(target_os = "macos")]
pub use macos::run;

#[cfg(windows)]
#[unsafe(no_mangle)]
unsafe extern "C" fn RunConsoleMain(
    _argc: i32,
    _argv: *mut *mut std::ffi::c_char,
    sandbox: *mut std::ffi::c_void,
    _version: *mut std::ffi::c_void,
) -> i32 {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    run_process(args.as_main_args(), sandbox.cast())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn run() -> i32 {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    run_process(args.as_main_args(), std::ptr::null_mut())
}

#[cfg(not(target_os = "macos"))]
fn run_process(args: &MainArgs, sandbox: *mut u8) -> i32 {
    let (ready, mut app) = browser_app();
    let exit = execute_process(Some(args), Some(&mut app), sandbox);
    if exit >= 0 {
        return exit;
    }
    if cfg!(windows) && sandbox.is_null() {
        eprintln!("The browser runtime requires the CEF sandbox bootstrap.");
        return 1;
    }

    launch_browser(args, sandbox, ready, &mut app)
}

fn browser_app() -> (Arc<AtomicBool>, App) {
    let ready = Arc::new(AtomicBool::new(false));
    let app = WebApp::new(ready.clone(), controls::renderer());
    (ready, app)
}

fn launch_browser(args: &MainArgs, sandbox: *mut u8, ready: Arc<AtomicBool>, app: &mut App) -> i32 {
    match run_browser(args, sandbox, ready, app) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Browser runtime failed: {error}");
            // A failed pipe can leave a thread blocked in an OS read.
            std::process::exit(1);
        }
    }
}

fn run_browser(args: &MainArgs, sandbox: *mut u8, ready: Arc<AtomicBool>, app: &mut App) -> Result<(), String> {
    let root = PathBuf::from(std::env::var_os("GOLDEN_WEB_PROFILE_ROOT").ok_or("Browser profile root is missing")?);
    if !root.is_absolute() {
        return Err("Browser profile root must be absolute".into());
    }
    let path = root.to_str().ok_or("Browser profile root must be valid Unicode")?;
    std::fs::create_dir_all(&root).map_err(|error| format!("Could not create browser profile root: {error}"))?;
    let frame_budget = frames::start_budget()?;
    let settings = Settings {
        root_cache_path: CefString::from(path),
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        ..Default::default()
    };
    if initialize(Some(args), Some(&settings), Some(app), sandbox) != 1 {
        return Err("CEF initialization failed".into());
    }

    let deadline = Instant::now() + Duration::from_secs(15);
    let result = loop {
        pump_messages();
        if ready.load(Ordering::Acquire) {
            break workbench_pipe(&root, frame_budget);
        }
        if Instant::now() >= deadline {
            break Err("CEF context initialization timed out".into());
        }
        std::thread::sleep(Duration::from_millis(4));
    };
    shutdown();
    result
}

fn workbench_pipe(root: &std::path::Path, frame_budget: frames::FrameBudget) -> Result<(), String> {
    let pipe::Pipe {
        commands,
        events,
        reader,
        writer,
    } = pipe::start();
    let mut pages = pages::Pages::new(root, events.clone(), frame_budget);
    events.report(Event::Ready {
        version: PROTOCOL_VERSION,
        texture_input: true,
    });
    loop {
        pump_messages();
        pages.poll_opening();
        pages.poll_input();
        pages.retire_closed(false);
        if events.failed() {
            break;
        }
        let command = match commands.recv_timeout(Duration::from_millis(4)) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if matches!(command, Command::Shutdown) {
            break;
        }
        pages.apply(command);
        // Admit a short FIFO prefix between message-pump turns.
        let mut shutdown_requested = false;
        for command in commands.try_iter().take(15) {
            if matches!(command, Command::Shutdown) {
                shutdown_requested = true;
                break;
            }
            pages.apply(command);
        }
        if shutdown_requested {
            break;
        }
    }
    pages.close_all();
    while !pages.is_empty() {
        pump_messages();
        pages.retire_closed(true);
        std::thread::sleep(Duration::from_millis(4));
    }
    let failed = events.failed();
    drop((pages, events));
    drop(commands);
    if failed {
        return Err("Browser event pipe closed or stopped accepting messages".into());
    }
    reader.join().map_err(|_| "Browser command reader failed")?;
    writer.join().map_err(|_| "Browser event writer failed")?;
    Ok(())
}

fn pump_messages() {
    #[cfg(target_os = "macos")]
    objc2::rc::autoreleasepool(|_| do_message_loop_work());
    #[cfg(not(target_os = "macos"))]
    do_message_loop_work();
}

wrap_app! {
    struct WebApp {
        ready: Arc<AtomicBool>,
        renderer: RenderProcessHandler,
    }
    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(WebProcess::new(self.ready.clone()))
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(self.renderer.clone())
        }

        fn on_before_command_line_processing(&self, kind: Option<&CefString>, command: Option<&mut CommandLine>) {
            if kind.is_none_or(|kind| kind.to_string().is_empty()) && let Some(command) = command {
                command.append_switch(Some(&CefString::from("no-startup-window")));
                command.append_switch(Some(&CefString::from("disable-extensions")));
            }
        }
    }
}

wrap_browser_process_handler! {
    struct WebProcess {
        ready: Arc<AtomicBool>,
    }
    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            self.ready.store(true, Ordering::Release);
        }
    }
}
