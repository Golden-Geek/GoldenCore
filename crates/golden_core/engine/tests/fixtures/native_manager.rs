#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::{ExtensionManager, ProductionRuntime},
    extensions::{
        ArchiveLimits, DiagnosticCode, ExtensionChange, PackageArtifact, PackageSelection, PackageStore,
        native_helper::{
            NATIVE_PROTOCOL, NativeCredit, NativeFraming, NativeHello, NativeHelperFrame, NativeIdentity, NativePeer,
            NativeRetirementReason, NativeSession, NativeVersionRange, NativeWrite,
        },
    },
    node::Node,
    ui_sync::UiProjectFileSpec,
};
use golden_io::owned_process::{CONTROL_HANDLE_ARGUMENT, take_inherited_control};
use serde_json::json;

#[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
#[path = "native_d3d11.rs"]
mod d3d11;
#[path = "native_routes.rs"]
mod routes;
#[path = "native_streams.rs"]
mod streams;

const WAIT: Duration = Duration::from_secs(8);
const VARIANT: &str = if cfg!(windows) {
    "windows-x64"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "macos-arm64"
} else if cfg!(target_os = "macos") {
    "macos-x64"
} else {
    "linux-x64"
};

#[golden_core::node("native_manager_test_root")]
struct Root {}

#[golden_core::node("native_manager_test_root", from_struct)]
impl Node for Root {}

golden_core::define_node_enum! {
    enum TestNode {
        Root,
    }
}

impl ProjectLifecycle for TestNode {
    fn application_id() -> &'static str {
        "native-manager-test"
    }

    fn create_project_root() -> Self {
        Root::new().into()
    }
}

pub(super) fn run() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|argument| argument == "--native-stream-churn") {
        streams::churn();
        return;
    }
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    if args
        .get(1)
        .is_some_and(|argument| argument == "--native-d3d11-hardware")
    {
        d3d11::verify();
        return;
    }
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    if args
        .get(1)
        .is_some_and(|argument| argument == "--native-d3d11-external")
    {
        assert_eq!(args.len(), 3, "pass the standalone Color Surface archive");
        d3d11::external::verify(Path::new(&args[2]));
        return;
    }
    if args.get(1).is_some_and(|argument| argument == "--native-descendant") {
        thread::sleep(Duration::from_secs(120));
    } else if args
        .last()
        .is_some_and(|argument| argument.to_string_lossy().starts_with(CONTROL_HANDLE_ARGUMENT))
    {
        helper(&args);
    } else {
        manager_lifecycle();
        println!(
            "Native manager verified staged launch, publication, update rollback, restart, revocation and retirement"
        );
        routes::verify();
        streams::verify();
    }
}

fn helper(args: &[std::ffi::OsString]) {
    // SAFETY: this branch runs only as the test's native helper, with the
    // control endpoint inherited through the owner's explicit handle list.
    let mut pipe = unsafe { take_inherited_control(args.last().unwrap()) }.unwrap();
    let mode = fs::read_to_string("mode.txt").unwrap();
    assert!(!Path::new("../unlisted.dat").exists());
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    if mode == "d3d11" {
        d3d11::helper(pipe);
        return;
    }
    if matches!(mode.as_str(), "tree" | "invalid") {
        let mut starts = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("../../{mode}-starts"))
            .unwrap();
        writeln!(starts, "{}", std::process::id()).unwrap();
    }
    fs::write("root.pid", std::process::id().to_string()).unwrap();
    if mode == "tree" {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg("--native-descendant");
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let spawn = command.spawn();
        if cfg!(target_os = "macos") {
            assert_eq!(spawn.err().unwrap().kind(), std::io::ErrorKind::WouldBlock);
            fs::write("descendant-refused", []).unwrap();
        } else {
            let descendant = spawn.unwrap();
            fs::write("descendant.pid", descendant.id().to_string()).unwrap();
        }
    }
    let schemas = if mode == "service" { routes::schemas() } else { vec![] };
    let offer = NativeHello {
        protocol: if mode == "invalid" {
            NativeVersionRange {
                major: 2,
                min_minor: 0,
                max_minor: 0,
            }
        } else if mode == "stream-legacy" {
            NativeVersionRange {
                major: 1,
                min_minor: 0,
                max_minor: 1,
            }
        } else {
            NATIVE_PROTOCOL
        },
        features: if matches!(mode.as_str(), "stream" | "stream-legacy") {
            vec![streams::feature()]
        } else {
            vec![]
        },
        routes: routes::fingerprints(&schemas),
        max_frame_bytes: 4096,
        receive_credit: NativeCredit { frames: 4, bytes: 4096 },
    };
    let codec = NativeFraming::default();
    codec
        .write_helper(&mut pipe, &NativeHelperFrame::Hello { offer: offer.clone() })
        .unwrap();
    let Some(frame) = codec.read_host(&mut pipe).unwrap() else {
        assert_eq!(mode, "invalid");
        return;
    };
    let receipt = offer.verify_accept(frame, Duration::ZERO).unwrap();
    fs::write("accepted.json", serde_json::to_vec(&receipt.identity).unwrap()).unwrap();
    let can_emit = receipt
        .routes
        .iter()
        .any(|route| route.key.kind == golden_core::extensions::native_helper::NativeRouteKind::Event);
    if matches!(mode.as_str(), "crash" | "stream") {
        thread::spawn(|| {
            loop {
                if Path::new("exit-now").exists() {
                    std::process::exit(19);
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
    }
    let clock = Instant::now();
    let mut session = NativeSession::new(NativePeer::Helper, receipt, schemas).unwrap();
    let mut producer = streams::Producer::default();
    loop {
        let read = session.read_next(&mut pipe, || clock.elapsed());
        if session.take_retirement().is_some() {
            return;
        }
        if let Some(delivery) = read.unwrap() {
            match delivery {
                golden_core::extensions::native_helper::NativeDelivery::Stream(delivery) => {
                    producer.deliver(&mut session, &mut pipe, delivery);
                }
                delivery => routes::handle(&mut session, delivery, clock.elapsed(), can_emit),
            }
        }
        loop {
            let write = session.write_next(&mut pipe, clock.elapsed());
            if let Some(report) = session.take_retirement() {
                assert_eq!(report.reason, NativeRetirementReason::GracefulShutdown);
                return;
            }
            if write.unwrap() == NativeWrite::Idle {
                if !producer.advance(&mut session) {
                    break;
                }
            }
        }
    }
}

fn runtime(directory: &Path) -> ProductionRuntime<TestNode> {
    ProductionRuntime::with_extension_store(
        create_new_project_engine::<TestNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory, ArchiveLimits::default()).unwrap()),
    )
    .unwrap()
}

fn artifact(binary: &[u8], id: &str, version: &str, mode: &str) -> PackageArtifact {
    PackageArtifact::pack(
        serde_json::from_value(json!({
            "format": "golden.package/1", "sdkAbi": 1, "id": id, "name": "Native Fixture",
            "version": version,
            "permissions":[{"kind":"nativeHelper","scope":VARIANT,"required":true}],
            "variants":[{"id":VARIANT,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"execution":"nativeHelper",
                "path":"payload/helper.exe","dependencies":["payload/mode.txt"]}]
        }))
        .unwrap(),
        [
            ("payload/helper.exe".parse().unwrap(), binary.to_vec()),
            ("payload/mode.txt".parse().unwrap(), mode.as_bytes().to_vec()),
            ("unlisted.dat".parse().unwrap(), vec![1]),
        ]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn approve(manager: &ExtensionManager<TestNode>, selection: &PackageSelection) {
    let (epoch, review) = manager.review_native_helper(selection).unwrap();
    manager.approve_native_helper(&review, epoch).unwrap();
}

fn stage_unrelated(manager: &ExtensionManager<TestNode>, version: &str) -> PackageSelection {
    let artifact = PackageArtifact::pack(
        serde_json::from_value(json!({
            "format": "golden.package/1", "sdkAbi": 1, "id": "test.unrelated", "name": "Unrelated Fixture",
            "version": version,
        }))
        .unwrap(),
        Default::default(),
        ArchiveLimits::default(),
    )
    .unwrap();
    manager.stage(artifact.archive_bytes().to_vec()).unwrap()
}

fn run_directories(profile: &Path) -> Vec<PathBuf> {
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

fn wait_for<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    loop {
        if let Some(result) = poll() {
            return result;
        }
        assert!(Instant::now() < end, "native manager fixture timed out");
        thread::sleep(Duration::from_millis(15));
    }
}

fn accepted(run: &Path) -> NativeIdentity {
    wait_for(|| serde_json::from_slice(&fs::read(run.join("payload/accepted.json")).ok()?).ok())
}

fn starts(profile: &Path, mode: &str) -> usize {
    fs::read_to_string(profile.join(format!("{mode}-starts"))).map_or(0, |starts| starts.lines().count())
}

fn manager_lifecycle() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let binary = fs::read(std::env::current_exe().unwrap()).unwrap();
    let host = runtime(profile);
    let manager = host.extensions();
    let initial = manager
        .stage(
            artifact(&binary, "test.native", "1.0.0", "tree")
                .archive_bytes()
                .to_vec(),
        )
        .unwrap();
    let enable = || ExtensionChange::Enable {
        selection: initial.clone(),
    };
    assert_eq!(
        manager.apply(enable()).unwrap_err().code,
        DiagnosticCode::PermissionDenied
    );
    assert!(run_directories(profile).is_empty());
    approve(&manager, &initial);
    let superseded = manager.prepare(enable()).unwrap();
    let unrelated = stage_unrelated(&manager, "1.0.0");
    manager.apply(ExtensionChange::Enable { selection: unrelated }).unwrap();
    assert_eq!(
        manager.commit(superseded).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    wait_for(|| run_directories(profile).is_empty().then_some(()));

    let prepared = manager.prepare(enable()).unwrap();
    let first = run_directories(profile).pop().unwrap();
    let receipt = accepted(&first);
    assert_eq!(receipt.archive_digest, initial.digest);
    assert_eq!(receipt.variant.as_str(), VARIANT);
    if cfg!(target_os = "macos") {
        assert!(first.join("payload/descendant-refused").is_file());
    } else {
        assert!(first.join("payload/descendant.pid").is_file());
    }
    #[cfg(windows)]
    assert!(
        fs::OpenOptions::new()
            .write(true)
            .open(first.join("payload/mode.txt"))
            .is_err()
    );
    assert!(
        !manager.status().active.contains_key(&initial.package),
        "handshake must remain private before publication"
    );
    let status = manager.commit(prepared).unwrap();
    assert_eq!(status.active[&initial.package].generation, receipt.generation);

    let invalid = manager
        .stage(
            artifact(&binary, "test.native", "1.1.0", "invalid")
                .archive_bytes()
                .to_vec(),
        )
        .unwrap();
    approve(&manager, &invalid);
    assert_eq!(
        manager
            .apply(ExtensionChange::Update { selection: invalid })
            .unwrap_err()
            .code,
        DiagnosticCode::Rejected
    );
    assert_eq!(manager.status().active[&initial.package].selection, initial);
    wait_for(|| (run_directories(profile) == [first.clone()]).then_some(()));

    let broken = manager
        .stage(
            artifact(&binary, "test.zz-broken", "1.0.0", "invalid")
                .archive_bytes()
                .to_vec(),
        )
        .unwrap();
    approve(&manager, &broken);
    // Simulate an independently confirmed revision which fails on the next boot.
    let store = PackageStore::open(profile, ArchiveLimits::default()).unwrap();
    let expected = store.profile().unwrap();
    let mut enabled = expected.enabled.clone();
    enabled.insert(broken.package.clone(), broken.digest);
    store.confirm_enabled(&expected, enabled).unwrap();
    let healthy_starts = starts(profile, "tree");
    let failed_starts = starts(profile, "invalid");

    manager.shutdown();
    wait_for(|| run_directories(profile).is_empty().then_some(()));
    drop(manager);
    drop(host);

    let host = runtime(profile);
    let manager = host.extensions();
    assert_eq!(manager.status().active[&initial.package].selection, initial);
    assert!(!manager.status().active.contains_key(&broken.package));
    assert_eq!(starts(profile, "tree"), healthy_starts + 1);
    assert_eq!(starts(profile, "invalid"), failed_starts + 1);
    let restored = wait_for(|| {
        let dirs = run_directories(profile);
        (dirs.len() == 1).then(|| dirs.into_iter().next().unwrap())
    });
    assert_ne!(restored, first);
    assert_eq!(accepted(&restored).archive_digest, initial.digest);
    let (_, review) = manager.review_native_helper(&initial).unwrap();
    let revoked = manager.revoke_grant(&initial, &review.permission()).unwrap();
    assert!(!revoked.active.contains_key(&initial.package));
    wait_for(|| run_directories(profile).is_empty().then_some(()));

    let crashing = manager
        .stage(
            artifact(&binary, "test.native", "2.0.0", "crash")
                .archive_bytes()
                .to_vec(),
        )
        .unwrap();
    approve(&manager, &crashing);
    let retry = || ExtensionChange::Update {
        selection: crashing.clone(),
    };
    let active = manager.apply(retry()).unwrap().active[&initial.package].clone();
    let crashing_run = run_directories(profile).pop().unwrap();
    assert_eq!(accepted(&crashing_run).generation, active.generation);
    fs::write(crashing_run.join("payload/exit-now"), []).unwrap();
    wait_for(|| {
        let status = manager.status();
        (!status.active.contains_key(&initial.package)
            && status.diagnostics.iter().any(|issue| {
                issue.package.as_ref() == Some(&initial.package)
                    && issue.message.contains("native helper control ended")
            }))
        .then_some(())
    });
    wait_for(|| run_directories(profile).is_empty().then_some(()));
    let unrelated = stage_unrelated(&manager, "1.1.0");
    manager.apply(ExtensionChange::Update { selection: unrelated }).unwrap();
    assert!(!manager.status().active.contains_key(&initial.package));
    assert!(run_directories(profile).is_empty());
    assert_eq!(starts(profile, "invalid"), failed_starts + 1);
    let retry = manager.apply(retry()).unwrap();
    assert_ne!(retry.active[&initial.package].generation, active.generation);
    manager
        .apply(ExtensionChange::Disable {
            package: initial.package.clone(),
        })
        .unwrap();
    wait_for(|| run_directories(profile).is_empty().then_some(()));
    manager.remove(&initial.package).unwrap();
    assert!(!manager.status().installed.contains_key(&initial.package));
}
