use std::cell::Cell;
use std::ffi::OsStr;
use std::path::Path;
use std::ptr::null_mut;

use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
use cef::args::Args;
use cef::library_loader::LibraryLoader;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::Bool;
use objc2::{ClassType, MainThreadMarker, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSEvent};

thread_local! {
    static SENDING_EVENT: Cell<Bool> = const { Cell::new(Bool::NO) };
}

struct SendingEvent(Bool);

impl Drop for SendingEvent {
    fn drop(&mut self) {
        SENDING_EVENT.set(self.0);
    }
}

define_class!(
    #[unsafe(super(NSApplication))]
    #[name = "GoldenWebApplication"]
    #[thread_kind = objc2::MainThreadOnly]
    struct Application;

    unsafe impl CrAppProtocol for Application {
        #[unsafe(method(isHandlingSendEvent))]
        fn is_handling_send_event(&self) -> Bool {
            SENDING_EVENT.get()
        }
    }

    unsafe impl CrAppControlProtocol for Application {
        #[unsafe(method(setHandlingSendEvent:))]
        fn set_handling_send_event(&self, handling: Bool) {
            SENDING_EVENT.set(handling);
        }
    }

    unsafe impl CefAppProtocol for Application {}

    impl Application {
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            let _sending = SendingEvent(SENDING_EVENT.replace(Bool::YES));
            // SAFETY: this override forwards AppKit's live event to the NSApplication implementation.
            let _: () = unsafe { msg_send![super(self), sendEvent: event] };
        }
    }
);

pub fn run() -> i32 {
    autoreleasepool(|_| match run_in_bundle() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Browser runtime failed: {error}");
            1
        }
    })
}

fn run_in_bundle() -> Result<i32, String> {
    let path = std::env::current_exe().map_err(|error| error.to_string())?;
    let subprocess = std::env::args_os()
        .skip(1)
        .take_while(|arg| arg != OsStr::new("--"))
        .any(|arg| arg.as_encoded_bytes().starts_with(b"--type="));
    let args = Args::new();
    let framework = framework_path(&path, subprocess)?;
    let _sandbox = if subprocess {
        if !framework.join("Libraries/libcef_sandbox.dylib").is_file() {
            return Err("Missing CEF sandbox library".into());
        }
        let mut sandbox = cef::sandbox::Sandbox::new();
        // CEF's helper must enter its sandbox before loading the browser framework.
        sandbox.initialize(args.as_main_args());
        Some(sandbox)
    } else {
        None
    };
    let _library = LibraryLoader::new(&path, subprocess);
    if !_library.load() {
        return Err("Could not load the CEF framework".into());
    }
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    let (ready, mut app) = super::browser_app();
    if subprocess {
        let code = cef::execute_process(Some(args.as_main_args()), Some(&mut app), null_mut());
        return (code >= 0)
            .then_some(code)
            .ok_or_else(|| "Invalid CEF subprocess".into());
    }

    let _main_thread = MainThreadMarker::new().ok_or("CEF must initialize on the main thread")?;
    // SAFETY: Cocoa's shared application is created on the main thread with the CEF subclass.
    let application: Retained<NSApplication> = unsafe { msg_send![Application::class(), sharedApplication] };
    let _application = application
        .downcast::<Application>()
        .map_err(|_| "CEF application was initialized with the wrong class")?;
    Ok(super::launch_browser(args.as_main_args(), null_mut(), ready, &mut app))
}

fn framework_path(executable: &Path, subprocess: bool) -> Result<std::path::PathBuf, &'static str> {
    let executable_dir = executable.parent().ok_or("Missing browser executable directory")?;
    let framework = executable_dir
        .join(if subprocess { "../../.." } else { "../Frameworks" })
        .join("Chromium Embedded Framework.framework");
    if !framework.join("Chromium Embedded Framework").is_file() {
        return Err("Missing CEF framework in the application bundle");
    }
    Ok(framework)
}
