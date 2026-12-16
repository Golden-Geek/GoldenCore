use std::{
    ffi::OsString,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
};

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::{
            BM_CLICK, EnumWindows, GetClassNameW, GetDlgItem, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
            SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_CLOSE, WM_KEYDOWN,
        },
    },
    core::{BOOL, PWSTR},
};

use super::*;

const PACKAGE: &str = "studio.color-surface";
const EDITOR_CLASS: &str = "GoldenColorSurfaceEditor";
const OCEAN: [u8; 3] = [220, 100, 34];
const AMBER: [u8; 3] = [36, 154, 246];
const ROSE: [u8; 3] = [121, 76, 222];
const ROSE_WITHOUT_RED: [u8; 3] = [121, 76, 0];
const AMBER_BUTTON: i32 = 201;
const ROSE_BUTTON: i32 = 202;

struct Editor {
    window: HWND,
    process: OwnedHandle,
}

impl Editor {
    fn find(profile: &Path) -> Self {
        struct Search<'a> {
            profile: &'a Path,
            selected: Option<Editor>,
        }
        unsafe extern "system" fn visit(window: HWND, context: LPARAM) -> BOOL {
            // SAFETY: EnumWindows runs synchronously with a live local search object.
            let search = unsafe { &mut *(context.0 as *mut Search<'_>) };
            if let Some(editor) = owned_editor(window, search.profile) {
                search.selected = Some(editor);
                return BOOL(0);
            }
            BOOL(1)
        }
        wait_for(|| {
            let mut search = Search {
                profile,
                selected: None,
            };
            // SAFETY: the LPARAM is valid for this synchronous enumeration.
            let _ = unsafe { EnumWindows(Some(visit), LPARAM((&mut search as *mut Search<'_>) as isize)) };
            search.selected
        })
    }

    fn click(&self, id: i32) {
        // SAFETY: the visible editor belongs to the owned helper verified by `find`.
        let button = unsafe { GetDlgItem(Some(self.window), id) }.unwrap();
        send(button, BM_CLICK, 0);
    }

    fn zero_red(&self) {
        // SAFETY: this is the red trackbar in the owned editor.
        let slider = unsafe { GetDlgItem(Some(self.window), 100) }.unwrap();
        send(slider, WM_KEYDOWN, 0x24); // VK_HOME
    }

    fn close(&self) {
        send(self.window, WM_CLOSE, 0);
        wait_for(|| (!unsafe { IsWindowVisible(self.window) }.as_bool()).then_some(()));
    }

    fn crash(&self) {
        // SAFETY: this is the owned process whose executable matched our private stage path.
        unsafe { TerminateProcess(HANDLE(self.process.as_raw_handle()), 41) }.unwrap();
    }

    fn retired(&self, expected_exit: u32) {
        // SAFETY: the handle was opened with synchronization access and the wait is bounded.
        assert_eq!(
            unsafe { WaitForSingleObject(HANDLE(self.process.as_raw_handle()), WAIT.as_millis() as u32) },
            WAIT_OBJECT_0
        );
        assert!(!unsafe { IsWindow(Some(self.window)) }.as_bool());
        let mut code = 0;
        // SAFETY: query the terminal code through the same retained process handle.
        unsafe { GetExitCodeProcess(HANDLE(self.process.as_raw_handle()), &mut code) }.unwrap();
        assert_eq!(code, expected_exit);
    }
}

fn owned_editor(window: HWND, profile: &Path) -> Option<Editor> {
    let mut class = [0_u16; 128];
    // SAFETY: the class buffer is writable, and the window comes from enumeration.
    let length = unsafe { GetClassNameW(window, &mut class) };
    if length <= 0
        || String::from_utf16_lossy(&class[..length as usize]) != EDITOR_CLASS
        || !unsafe { IsWindowVisible(window) }.as_bool()
    {
        return None;
    }
    let mut pid = 0;
    // SAFETY: this queries the owner of the enumerated native window.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
            false,
            pid,
        )
    }
    .ok()?;
    // SAFETY: OpenProcess returned an owned process handle.
    let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
    let mut image = vec![0_u16; 32768];
    let mut len = image.len() as u32;
    // SAFETY: the live process handle and writable image buffer last through the query.
    unsafe {
        QueryFullProcessImageNameW(
            HANDLE(process.as_raw_handle()),
            PROCESS_NAME_WIN32,
            PWSTR(image.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    let actual = fs::canonicalize(PathBuf::from(OsString::from_wide(&image[..len as usize]))).ok()?;
    run_directories(profile)
        .into_iter()
        .any(|run| fs::canonicalize(run.join("payload/color-surface.exe")).is_ok_and(|entry| entry == actual))
        .then_some(Editor { window, process })
}

fn send(window: HWND, message: u32, parameter: usize) {
    // SAFETY: the caller checked that the window belongs to the staged helper. These
    // fixed UI messages copy no pointers across processes and have a bounded wait.
    let delivered = unsafe {
        SendMessageTimeoutW(
            window,
            message,
            WPARAM(parameter),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            1000,
            None,
        )
    };
    assert_ne!(delivered.0, 0, "native editor did not handle the message");
}

pub(in crate::fixture) fn verify(archive: &Path) {
    let archive = PackageArtifact::read(File::open(archive).unwrap(), Default::default()).unwrap();
    assert_eq!(archive.manifest().id.as_str(), PACKAGE);
    let profile = tempfile::tempdir().unwrap();
    let host = runtime(profile.path());
    let manager = host.extensions();
    let selection = manager.stage(archive.archive_bytes().to_vec()).unwrap();
    let requested = [
        PermissionKind::SharedStream,
        PermissionKind::ExternalHandle,
        PermissionKind::Gpu,
    ]
    .map(permission)
    .into();
    assert_eq!(
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone()
            })
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied
    );
    approve(&manager, &selection);
    let grant = |scopes: &BTreeSet<_>| {
        let review = manager.review_activation(&selection).unwrap();
        manager.approve_activation(&selection, review.epoch, scopes).unwrap();
    };
    grant(&requested);
    let adapter = preferred_adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .expect("hardware adapter");
    let (sink, frames) = readback_channel();
    let mut render = VideoRuntime::spawn_d3d11(
        config(),
        D3d11Config {
            adapter: adapter.id,
            outputs: vec![OutputBinding::Readback {
                id: OutputId::new(1).unwrap(),
                extent: extent(),
                frames: sink,
            }],
            diagnostics: None,
            output_rates: vec![],
            inputs: Default::default(),
        },
    )
    .unwrap();
    let control = render.d3d11_control().unwrap();
    let target = wait_for(|| control.shared_texture_target());
    let budget = GpuFrameBudget::new(8 * 1024);
    manager.set_native_d3d11_backend(Some((control, budget.clone())));
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let open = || {
        let lease = host.extension_registry().lease(&selection.package).unwrap();
        let live = host
            .subscribe_native_d3d11(&lease, &SCOPE.parse().unwrap(), extent(), 2)
            .unwrap();
        let stream = wait_for(|| live.try_stream().unwrap());
        (lease, live, stream, Editor::find(profile.path()))
    };

    let (lease, live, stream, editor) = open();
    let plan = submit(&mut render, stream.clone());
    pixels(&frames, plan, OCEAN);
    editor.click(AMBER_BUTTON);
    pixels(&frames, plan, AMBER);
    editor.click(ROSE_BUTTON);
    pixels(&frames, plan, ROSE);
    editor.zero_red();
    pixels(&frames, plan, ROSE_WITHOUT_RED);
    editor.close();
    let plan = submit(&mut render, stream);
    pixels(&frames, plan, ROSE_WITHOUT_RED);
    println!(
        "Color Surface native editor changed the rendered GPU frame on {}",
        adapter.description
    );

    manager
        .revoke_grant(&selection, &permission(PermissionKind::ExternalHandle))
        .unwrap();
    assert_eq!(live.try_stream().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert!(lease.check().is_err());
    pixels(&frames, plan, [0; 3]);
    editor.retired(0);
    wait_for(|| (budget.retained_bytes() == 0).then_some(()));

    manager
        .apply(ExtensionChange::Disable {
            package: selection.package.clone(),
        })
        .unwrap();
    wait_for(|| run_directories(profile.path()).is_empty().then_some(()));
    grant(&requested);
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let (lease, crashed, stream, editor) = open();
    let plan = submit(&mut render, stream);
    pixels(&frames, plan, OCEAN);
    editor.click(AMBER_BUTTON);
    editor.crash();
    editor.retired(41);
    wait_for(|| lease.check().is_err().then_some(()));
    assert_eq!(crashed.try_stream().unwrap_err().code, DiagnosticCode::StaleGeneration);
    pixels(&frames, plan, [0; 3]);
    wait_for(|| (run_directories(profile.path()).is_empty() && budget.retained_bytes() == 0).then_some(()));

    manager
        .apply(ExtensionChange::Update {
            selection: selection.clone(),
        })
        .unwrap();
    let (lease, closing, stream, editor) = open();
    let plan = submit(&mut render, stream);
    pixels(&frames, plan, OCEAN);
    assert!(budget.retained_bytes() > 0);
    editor.click(AMBER_BUTTON);
    manager.shutdown();
    assert!(lease.check().is_err());
    assert_eq!(closing.try_stream().unwrap_err().code, DiagnosticCode::StaleGeneration);
    pixels(&frames, plan, [0; 3]);
    editor.retired(0);
    wait_for(|| (run_directories(profile.path()).is_empty() && budget.retained_bytes() == 0).then_some(()));
    let retirement = render.retirement();
    drop(render);
    assert!(retirement.wait(WAIT));
    assert!(!target.is_live());
    println!(
        "Color Surface revoked, crashed and shut down with live streams. Process, window and GPU storage retired."
    );
}
