use std::{
    collections::BTreeSet,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use golden_engine::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::{NativeEventSubscription, ProductionRuntime},
    extensions::{
        ArchiveLimits, ContentDigest, DiagnosticCode, ExtensionChange, PackageArtifact, PackageSelection,
        PermissionKind, PermissionScope, PublishedServiceMethod,
    },
};
use serde_json::{Value, json};

use crate::{ExtensionLaunchOperation as Operation, UiServerConfig, UiServerShutdown};

golden_engine::define_node_enum!(
    enum ExternalNativeApp {}
);
impl ProjectLifecycle for ExternalNativeApp {}

const CONTRACT: &str = "studio.payload-audit.checksum@1";
const WAIT: Duration = Duration::from_secs(8);

struct Archive {
    file: PathBuf,
    selection: PackageSelection,
    executable: ContentDigest,
    checksum: String,
    byte_count: usize,
}

impl Archive {
    fn open(path: PathBuf) -> Self {
        let archive = PackageArtifact::read(File::open(&path).unwrap(), ArchiveLimits::default()).unwrap();
        let variant = &archive.manifest().variants[0];
        let executable = archive
            .manifest()
            .files
            .iter()
            .find(|file| file.path == variant.path)
            .unwrap()
            .sha256;
        let reference = archive.file("payload/reference.txt").unwrap();
        Self {
            file: path,
            selection: PackageSelection::from(&archive),
            executable,
            checksum: ContentDigest::hash(reference).to_string(),
            byte_count: reference.len(),
        }
    }
}

fn run(
    profile: &Path,
    extension_launch: Vec<Operation>,
    ready: impl FnOnce(ProductionRuntime<ExternalNativeApp>),
) -> io::Result<()> {
    let shutdown = UiServerShutdown::default();
    crate::run_with_ui_server_config_and_ready(
        create_new_project_engine::<ExternalNativeApp>().unwrap(),
        UiServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            extension_profile: Some(profile.to_path_buf()),
            shutdown: Some(shutdown.clone()),
            extension_launch,
            ..Default::default()
        },
        |runtime| {
            ready(runtime);
            shutdown.request();
            Ok(())
        },
    )
}

fn scope(kind: PermissionKind, name: &str) -> PermissionScope {
    PermissionScope {
        kind,
        scope: name.parse().unwrap(),
    }
}

fn event_scope() -> PermissionScope {
    scope(PermissionKind::Event, "publish-audit")
}

fn grant(host: &ProductionRuntime<ExternalNativeApp>, selection: &PackageSelection) {
    let manager = host.extensions();
    let review = manager.review_activation(selection).unwrap();
    manager
        .approve_activation(
            selection,
            review.epoch,
            &BTreeSet::from([scope(PermissionKind::Service, "inspect-payload"), event_scope()]),
        )
        .unwrap();
}

fn method(
    host: &ProductionRuntime<ExternalNativeApp>,
    selection: &PackageSelection,
    name: &str,
) -> PublishedServiceMethod {
    let lease = host.extension_registry().lease(&selection.package).unwrap();
    host.resolve_published_service_method(&lease, &CONTRACT.parse().unwrap(), &name.parse().unwrap())
        .unwrap()
        .unwrap()
}

fn events(
    host: &ProductionRuntime<ExternalNativeApp>,
    selection: &PackageSelection,
    name: &str,
) -> NativeEventSubscription {
    let lease = host.extension_registry().lease(&selection.package).unwrap();
    host.subscribe_native_service_event(&lease, &CONTRACT.parse().unwrap(), &name.parse().unwrap())
        .unwrap()
}

fn until<T>(mut observe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = observe() {
            return value;
        }
        assert!(Instant::now() < deadline, "native qualification deadline exceeded");
        thread::sleep(Duration::from_millis(5));
    }
}

fn audit(host: &ProductionRuntime<ExternalNativeApp>, archive: &Archive, revision: u32) -> Value {
    let observed = events(host, &archive.selection, "audited");
    let method = method(host, &archive.selection, "audit");
    let result = host.invoke_published_service_method(&method, b"true").unwrap();
    assert_eq!(result["revision"], revision);
    assert_eq!(result["bytes"], archive.byte_count);
    assert_eq!(result["sha256"], archive.checksum);
    assert_eq!(until(|| observed.try_receive().unwrap()), result);
    println!(
        "Payload Audit revision {revision} published {} bytes with SHA-256 {}",
        archive.byte_count, archive.checksum
    );
    result
}

fn staged_native_runs(profile: &Path) -> Vec<PathBuf> {
    fs::read_dir(profile)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("native-run-")
                .then(|| entry.path())
        })
        .collect()
}

#[cfg(windows)]
fn crash_owned_helper(profile: &Path, pid: u32) {
    use std::{
        ffi::OsString,
        os::windows::{
            ffi::OsStringExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
    };
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
            QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
        },
    };

    // SAFETY: the PID came from the live package and the returned handle is owned here.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    assert!(!handle.is_null(), "{}", io::Error::last_os_error());
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut image = vec![0_u16; 32768];
    let mut len = image.len() as u32;
    // SAFETY: the process handle and the writable buffer stay live across the query.
    assert_ne!(
        unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, image.as_mut_ptr(), &mut len) },
        0
    );
    let running = fs::canonicalize(PathBuf::from(OsString::from_wide(&image[..len as usize]))).unwrap();
    assert!(
        staged_native_runs(profile).into_iter().any(|entry| {
            fs::canonicalize(entry.join("payload/audit.exe")).is_ok_and(|candidate| candidate == running)
        }),
        "process image must match a helper in this test's private staging directory"
    );
    // SAFETY: the handle identifies the staged helper verified above and has terminate access.
    assert_ne!(unsafe { TerminateProcess(process.as_raw_handle(), 41) }, 0);
    // SAFETY: the live owned handle is waitable and the wait is bounded.
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 5000) },
        WAIT_OBJECT_0
    );
}

#[test]
#[ignore = "requires two standalone Payload Audit archives built with the public author toolkit"]
fn standalone_payload_audit_delivers_events_and_fences_updates_and_shutdown() {
    let artifacts =
        PathBuf::from(std::env::var_os("GOLDEN_PAYLOAD_AUDIT_ARCHIVES").expect("set the standalone archive directory"));
    let first = Archive::open(artifacts.join("audit-v1.golden-extension"));
    let next = Archive::open(artifacts.join("audit-v2.golden-extension"));
    assert_ne!(first.executable, next.executable);
    assert_eq!(first.checksum, next.checksum);
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("profile");
    let first_review = directory.path().join("first.json");
    let next_review = directory.path().join("next.json");

    let first_artifact = PackageArtifact::read(File::open(&first.file).unwrap(), ArchiveLimits::default()).unwrap();
    let mut unsupported = first_artifact.manifest().clone();
    unsupported.variants[0].os = (if cfg!(target_os = "linux") { "windows" } else { "linux" })
        .parse()
        .unwrap();
    let files = unsupported
        .files
        .iter()
        .map(|file| {
            (
                file.path.clone(),
                first_artifact.file(file.path.as_str()).unwrap().to_vec(),
            )
        })
        .collect();
    let unsupported = PackageArtifact::pack(unsupported, files, ArchiveLimits::default()).unwrap();
    let unsupported_path = directory.path().join("unsupported.golden-extension");
    let unsupported_review = directory.path().join("unsupported.json");
    fs::write(&unsupported_path, unsupported.archive_bytes()).unwrap();
    let refusal = run(
        &profile,
        vec![
            Operation::Install(unsupported_path),
            Operation::ReviewNative {
                selection: PackageSelection::from(&unsupported),
                output: unsupported_review.clone(),
            },
        ],
        |_| panic!("a foreign platform variant must fail the local review"),
    )
    .unwrap_err();
    assert!(refusal.to_string().contains("no native helper for"));
    assert!(!unsupported_review.exists());

    run(
        &profile,
        vec![
            Operation::Install(first.file.clone()),
            Operation::Install(next.file.clone()),
            Operation::ReviewNative {
                selection: first.selection.clone(),
                output: first_review.clone(),
            },
        ],
        |host| {
            grant(&host, &first.selection);
            grant(&host, &next.selection);
            assert_eq!(
                host.extensions()
                    .apply(ExtensionChange::Enable {
                        selection: first.selection.clone()
                    })
                    .unwrap_err()
                    .code,
                DiagnosticCode::PermissionDenied
            );
        },
    )
    .unwrap();

    run(
        &profile,
        vec![
            Operation::ApproveNative {
                review: first_review.clone(),
                executable: first.executable,
            },
            Operation::Enable(first.selection.clone()),
        ],
        |host| {
            let before = audit(&host, &first, 1);
            let manager = host.extensions();
            assert_eq!(
                manager
                    .apply(ExtensionChange::Update {
                        selection: next.selection.clone()
                    })
                    .unwrap_err()
                    .code,
                DiagnosticCode::PermissionDenied
            );
            assert_eq!(audit(&host, &first, 1), before);
            let old_events = events(&host, &first.selection, "waiting");
            let pending = host
                .start_published_service_method(&method(&host, &first.selection, "wait"), b"true")
                .unwrap();
            assert_eq!(until(|| old_events.try_receive().unwrap()), json!(true));
            manager.revoke_grant(&first.selection, &event_scope()).unwrap();
            assert_eq!(
                old_events.try_receive().unwrap_err().code,
                DiagnosticCode::StaleGeneration
            );
            assert_eq!(pending.wait().unwrap_err().code, DiagnosticCode::StaleGeneration);
        },
    )
    .unwrap();

    let invalid_approval = run(
        &profile,
        vec![Operation::ApproveNative {
            review: first_review,
            executable: next.executable,
        }],
        |_| {
            panic!("a review of the old executable must never approve the changed binary");
        },
    )
    .unwrap_err();
    assert_eq!(invalid_approval.kind(), io::ErrorKind::InvalidInput);

    let mut pending = None;
    run(
        &profile,
        vec![
            Operation::ReviewNative {
                selection: next.selection.clone(),
                output: next_review.clone(),
            },
            Operation::ApproveNative {
                review: next_review,
                executable: next.executable,
            },
            Operation::Update(next.selection.clone()),
        ],
        |host| {
            let reading = audit(&host, &next, 2);
            #[cfg(windows)]
            {
                let observing = events(&host, &next.selection, "waiting");
                let wait = method(&host, &next.selection, "wait");
                let calls: Vec<_> = (0..3)
                    .map(|_| host.start_published_service_method(&wait, b"true").unwrap())
                    .collect();
                for _ in &calls {
                    assert_eq!(until(|| observing.try_receive().unwrap()), json!(true));
                }
                crash_owned_helper(&profile, reading["pid"].as_u64().unwrap() as u32);
                for call in calls {
                    assert!(matches!(
                        call.wait().unwrap_err().code,
                        DiagnosticCode::StaleGeneration | DiagnosticCode::Unavailable
                    ));
                }
                until(|| observing.try_receive().is_err().then_some(()));
                let manager = host.extensions();
                until(|| {
                    (staged_native_runs(&profile).is_empty()
                        && !manager.status().active.contains_key(&next.selection.package))
                    .then_some(())
                });
                manager
                    .apply(ExtensionChange::Update {
                        selection: next.selection.clone(),
                    })
                    .unwrap();
                audit(&host, &next, 2);
                println!(
                    "Payload Audit crash closed its routes and all three outstanding calls before explicit restart"
                );
            }
            #[cfg(not(windows))]
            drop(reading);
            let observing = events(&host, &next.selection, "waiting");
            let call = host
                .start_published_service_method(&method(&host, &next.selection, "wait"), b"true")
                .unwrap();
            assert_eq!(until(|| observing.try_receive().unwrap()), json!(true));
            pending = Some(call);
        },
    )
    .unwrap();
    assert!(matches!(
        pending.unwrap().wait().unwrap_err().code,
        DiagnosticCode::StaleGeneration | DiagnosticCode::Unavailable
    ));
    until(|| staged_native_runs(&profile).is_empty().then_some(()));
    println!(
        "Payload Audit refused unapproved executables, fenced a changed binary and retired queued work on revoke and host exit"
    );
}
