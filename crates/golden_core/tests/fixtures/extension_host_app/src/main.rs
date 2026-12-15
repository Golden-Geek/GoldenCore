#[path = "../../extension_catalog.rs"]
mod fixture;

use std::{
    io,
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use fixture::{CATALOG_TYPE, CatalogNode};
use golden_core::{
    app::{
        DesktopHostConfig, HostServices, UiAsset, UiServerConfig, parse_launch_args_from_env, run_default_with_services,
    },
    application::ProductionRuntime,
    extensions::ExtensionChange,
};

static FRONTEND: &[UiAsset] = &[UiAsset {
    path: "/index.html",
    content_type: "text/html",
    bytes: b"<!doctype html><title>Golden Extension Fixture</title>",
}];

fn main() -> io::Result<()> {
    let args = parse_launch_args_from_env()?;
    let headless = args.headless;
    let stop = args
        .automation_shutdown_file
        .ok_or_else(|| io::Error::other("expected an owned shutdown file"))?;
    let (page_ready, page) = mpsc::sync_channel(1);
    let (completed, outcome) = mpsc::sync_channel(1);
    let services = HostServices::default()
        .with_desktop_plugin(
            tauri::plugin::Builder::<tauri::Wry, ()>::new("extension-fixture-ready")
                .on_page_load(move |view, event| {
                    if view.label() == "main" && event.event() == tauri::webview::PageLoadEvent::Finished {
                        let _ = page_ready.try_send(());
                    }
                })
                .build(),
        )
        .with_background(move |runtime| {
            thread::Builder::new().name("catalog-fixture".into()).spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !headless {
                        page.recv_timeout(Duration::from_secs(30))
                            .expect("main WebView did not load");
                    }
                    exercise(runtime)
                }))
                .map_err(|_| "catalog assertions failed");
                let _ = completed.send(result);
                std::fs::write(stop, b"done").expect("write fixture shutdown file");
            })
        });
    run_default_with_services::<CatalogNode, _>(
        tauri::generate_context!(),
        DesktopHostConfig {
            ui_server: UiServerConfig {
                frontend_assets: FRONTEND,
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
    println!(
        "{}: installed, enabled, created, recreated, disabled, shutdown",
        if headless { "headless" } else { "desktop WebView" }
    );
    Ok(())
}

fn exercise(runtime: ProductionRuntime<CatalogNode>) -> golden_core::extensions::ExtensionLease {
    let read = runtime.read_model();
    let manager = runtime.extensions();
    let initial_history = read.current_snapshot().history.clone();
    let visible = || {
        read.current_snapshot().nodes.iter().any(|node| {
            node.creatable_user_items
                .iter()
                .any(|item| item.node_type == CATALOG_TYPE)
        })
    };
    assert!(!visible());
    let artifact = fixture::artifact("1.0.0", "Extension folder");
    let selected = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
    assert!(!visible());
    synchronize("staged");
    manager
        .apply(ExtensionChange::Enable {
            selection: selected.clone(),
        })
        .unwrap();
    assert!(visible());
    assert_eq!(read.current_snapshot().history, initial_history);
    let registry = runtime.extension_registry();
    let lease = registry.lease(&selected.package).unwrap();
    synchronize("enabled");
    assert!(std::sync::Arc::ptr_eq(&registry, &runtime.extension_registry()));
    assert!(visible());
    assert!(lease.check().is_ok());
    let before_disable = read.current_snapshot();
    manager
        .apply(ExtensionChange::Disable {
            package: selected.package.clone(),
        })
        .unwrap();
    assert!(!visible());
    assert!(lease.check().is_err());
    assert_eq!(read.current_snapshot().history, before_disable.history);
    assert_eq!(read.current_snapshot().nodes.len(), before_disable.nodes.len());
    synchronize("disabled");
    manager
        .apply(ExtensionChange::Enable {
            selection: selected.clone(),
        })
        .unwrap();
    let current = runtime.extension_registry().lease(&selected.package).unwrap();
    assert!(current.check().is_ok());
    current
}

fn synchronize(phase: &str) {
    let directory = PathBuf::from(std::env::var_os("GOLDEN_EXTENSION_FIXTURE_GATE").expect("fixture runner directory"));
    std::fs::write(directory.join(format!("{phase}.ready")), b"").unwrap();
    let resume = directory.join(format!("{phase}.resume"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !resume.exists() {
        assert!(Instant::now() < deadline, "observer did not finish {phase}");
        thread::sleep(Duration::from_millis(20));
    }
}
