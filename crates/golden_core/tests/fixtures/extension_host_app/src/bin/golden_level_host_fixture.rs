#[path = "../../../extension_behavior_app.rs"]
#[allow(dead_code)]
mod fixture;

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use fixture::BehaviorNode;
use golden_core::{
    app::{
        DesktopHostConfig, HostServices, UiAsset, UiServerConfig, parse_launch_args_from_env, run_default_with_services,
    },
    application::ProductionRuntime,
    extensions::{ArchiveLimits, DiagnosticCode, ExtensionChange, ExtensionLease, PackageArtifact, PackageManifest},
};

static FRONTEND: &[UiAsset] = &[UiAsset {
    path: "/index.html",
    content_type: "text/html",
    bytes: b"<!doctype html><title>Golden Level Fixture</title><main>Golden Level Fixture</main>",
}];

const LEVEL_MANIFEST: &str =
    include_str!("../../../../../../golden_extensions/tests/fixtures/level-package/manifest.json");
const DOUBLE: &[u8] = include_bytes!("../../../../../../golden_extensions/tests/fixtures/level-package/behavior.js");
const TRIPLE: &[u8] = b"export default {activate(ctx){ctx.features.bind('double',({value})=>({value:value*3}))}}";
const BROKEN: &[u8] = b"export default {activate(){}}";

fn main() -> io::Result<()> {
    let args = parse_launch_args_from_env()?;
    let context = tauri::generate_context!();
    if args.export_extension_host.is_some() || args.export_extension_sdk.is_some() {
        return run_default_with_services::<BehaviorNode, _>(
            context,
            DesktopHostConfig {
                ui_server: UiServerConfig::default(),
                dev_server: None,
            },
            HostServices::default(),
        );
    }
    let headless = args.headless;
    let stop = args
        .automation_shutdown_file
        .ok_or_else(|| io::Error::other("expected an owned shutdown file"))?;
    let directory = PathBuf::from(
        std::env::var_os("GOLDEN_EXTENSION_FIXTURE_GATE")
            .ok_or_else(|| io::Error::other("expected a fixture runner directory"))?,
    );
    let extension_profile = directory.join("extensions");
    let (page_ready, page) = mpsc::sync_channel(1);
    let (finished, outcome) = mpsc::sync_channel(1);
    let services = HostServices::default()
        .with_desktop_plugin(
            tauri::plugin::Builder::<tauri::Wry, ()>::new("level-fixture-ready")
                .on_page_load(move |view, event| {
                    if view.label() == "main" && event.event() == tauri::webview::PageLoadEvent::Finished {
                        let _ = page_ready.try_send(());
                    }
                })
                .build(),
        )
        .with_background(move |runtime| {
            thread::Builder::new().name("level-fixture".into()).spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !headless {
                        page.recv_timeout(Duration::from_secs(30))
                            .expect("main WebView did not load");
                    }
                    exercise(runtime, &directory)
                }))
                .map_err(|_| "Level manager assertions failed");
                let _ = finished.send(result);
                fs::write(stop, "done").expect("write fixture shutdown file");
            })
        });
    run_default_with_services::<BehaviorNode, _>(
        context,
        DesktopHostConfig {
            ui_server: UiServerConfig {
                frontend_assets: FRONTEND,
                extension_profile: Some(extension_profile),
                ..Default::default()
            },
            dev_server: None,
        },
        services,
    )?;
    let lease = outcome
        .recv_timeout(Duration::from_secs(2))
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
    assert!(lease.check().is_err(), "host shutdown did not revoke the active lease");
    Ok(())
}

fn exercise(runtime: ProductionRuntime<BehaviorNode>, directory: &Path) -> ExtensionLease {
    let manager = runtime.extensions();
    let stage = |version, source: &[u8]| {
        let mut manifest: PackageManifest = serde_json::from_str(LEVEL_MANIFEST).unwrap();
        manifest.version = version;
        manifest.files.clear();
        let artifact = PackageArtifact::pack(
            manifest,
            [("behavior.js".parse().unwrap(), source.to_vec())].into(),
            ArchiveLimits::default(),
        )
        .unwrap();
        manager.stage(artifact.archive_bytes().to_vec()).unwrap()
    };
    let double = match std::env::var_os("GOLDEN_LEVEL_COMPILED_PACKAGE") {
        Some(path) => manager.stage_file(Path::new(&path)).unwrap(),
        None => stage("1.0.0".parse().unwrap(), DOUBLE),
    };
    let triple = stage("1.1.0".parse().unwrap(), TRIPLE);
    let broken = stage("1.2.0".parse().unwrap(), BROKEN);
    gate(directory, "staged");
    manager.apply(ExtensionChange::Enable { selection: double }).unwrap();
    gate(directory, "enabled");
    manager
        .apply(ExtensionChange::Update {
            selection: triple.clone(),
        })
        .unwrap();
    gate(directory, "updated");
    let registry = runtime.extension_registry();
    assert_eq!(
        manager
            .apply(ExtensionChange::Update { selection: broken })
            .unwrap_err()
            .code,
        DiagnosticCode::InvalidPackage
    );
    assert!(std::sync::Arc::ptr_eq(&registry, &runtime.extension_registry()));
    gate(directory, "failed-update");
    manager
        .apply(ExtensionChange::Disable {
            package: triple.package.clone(),
        })
        .unwrap();
    gate(directory, "disabled");
    manager
        .apply(ExtensionChange::Enable {
            selection: triple.clone(),
        })
        .unwrap();
    gate(directory, "restored");
    runtime.extension_registry().lease(&triple.package).unwrap()
}

fn gate(directory: &Path, phase: &str) {
    fs::write(directory.join(format!("{phase}.ready")), "").unwrap();
    let resume = directory.join(format!("{phase}.resume"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !resume.exists() {
        assert!(Instant::now() < deadline, "automation did not finish {phase}");
        thread::sleep(Duration::from_millis(20));
    }
}
