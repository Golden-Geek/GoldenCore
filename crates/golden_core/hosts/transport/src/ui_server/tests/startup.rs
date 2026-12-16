use golden_engine::app::{ProjectLifecycle, create_new_project_engine};
use golden_engine::engine::Engine;
use golden_engine::node::{Folder, Node};

use super::super::startup::prepare_engine_for_host_startup;

golden_engine::define_node_enum!(
    enum StartupNode {}
);

impl ProjectLifecycle for StartupNode {
    fn initialize_new_project(engine: &mut Engine<Self>) -> Result<(), String> {
        engine.add_node(Folder::new("Seed").into(), None);
        Ok(())
    }

    fn prepare_project_candidate(engine: &mut Engine<Self>) -> Result<(), String> {
        if engine.nodes.get(engine.root).unwrap().node_data().first_child.is_none() {
            return Err("required seeded child is missing".into());
        }
        engine.add_node(Folder::new("Prepared").into(), None);
        Ok(())
    }
}

#[test]
fn startup_validates_attached_defaults_and_settles_candidate_hook_edits_before_activation() {
    let mut engine = create_new_project_engine::<StartupNode>().unwrap();
    prepare_engine_for_host_startup(&mut engine).unwrap();
    for label in ["Seed", "Prepared"] {
        let (_, node) = engine
            .nodes
            .iter()
            .find(|(_, node)| node.node_data().meta.label == label)
            .unwrap();
        assert_eq!(node.node_data().parent, Some(engine.root));
    }
    assert_eq!(engine.undo_len(), 0);
}

#[test]
fn startup_rejects_an_invalid_app_candidate() {
    let mut engine = Engine::<StartupNode>::new(Folder::new("Root").into());
    let error = prepare_engine_for_host_startup(&mut engine).unwrap_err();
    assert!(error.to_string().contains("required seeded child is missing"));
}

#[test]
fn host_service_startup_observes_the_prepared_authoritative_engine_and_propagates_failure() {
    let engine = create_new_project_engine::<StartupNode>().unwrap();
    let shutdown = crate::UiServerShutdown::default();
    let error = crate::run_with_ui_server_config_and_ready(
        engine,
        crate::UiServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            shutdown: Some(shutdown.clone()),
            ..Default::default()
        },
        |runtime| {
            let prepared = runtime
                .capture_app(|engine| {
                    engine
                        .nodes
                        .iter()
                        .any(|(_, node)| node.node_data().meta.label == "Prepared")
                })
                .unwrap();
            assert!(prepared);
            Err::<(), _>(std::io::Error::other("app service rejected startup"))
        },
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "app service rejected startup");
    assert!(shutdown.is_requested());
}

#[test]
fn bind_failure_never_starts_app_services() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let engine = create_new_project_engine::<StartupNode>().unwrap();
    let invoked = std::sync::atomic::AtomicBool::new(false);
    let result = crate::run_with_ui_server_config_and_ready(
        engine,
        crate::UiServerConfig {
            bind_addr: listener.local_addr().unwrap().to_string(),
            ..Default::default()
        },
        |_| {
            invoked.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        },
    );
    assert!(result.is_err());
    assert!(!invoked.load(std::sync::atomic::Ordering::Acquire));
}

#[test]
#[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
fn native_launch_approval_reopens_the_reviewed_archive_and_does_not_enable_it() {
    use std::{fs, path::PathBuf};

    use golden_engine::extensions::{
        ArchiveLimits, ContentDigest, PackageArtifact, PackageSelection, PackageStore, PermissionScope,
    };
    use serde_json::json;

    use crate::{ExtensionLaunchOperation as Operation, UiServerConfig, UiServerShutdown};

    let profile = tempfile::tempdir().unwrap();
    let executable = b"review-only native executable";
    let artifact = PackageArtifact::pack(
        serde_json::from_value(json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"studio.native-review", "name":"Review Fixture", "version":"1.0.0",
            "permissions":[{"kind":"nativeHelper", "scope":"local-target", "required":true}],
            "variants":[{"id":"local-target", "os":std::env::consts::OS, "arch":std::env::consts::ARCH,
                "execution":"nativeHelper", "path":"payload/helper.bin", "dependencies":["payload/data.txt"]}]
        })).unwrap(),
        [
            ("payload/helper.bin".parse().unwrap(), executable.to_vec()),
            ("payload/data.txt".parse().unwrap(), b"private fixture data".to_vec()),
        ].into(),
        ArchiveLimits::default(),
    ).unwrap();
    let archive_path = profile.path().join("package.golden-extension");
    fs::write(&archive_path, artifact.archive_bytes()).unwrap();
    let selection = PackageSelection::from(&artifact);
    let review = profile.path().join("trust.json");
    let native_permission = PermissionScope::from(&artifact.manifest().permissions[0]);
    let executable = ContentDigest::hash(executable);
    let run = |extension_launch| {
        let shutdown = UiServerShutdown::default();
        crate::run_with_ui_server_config_and_ready(
            create_new_project_engine::<StartupNode>().unwrap(),
            UiServerConfig {
                bind_addr: "127.0.0.1:0".into(),
                extension_profile: Some(profile.path().join("extensions")),
                shutdown: Some(shutdown.clone()),
                extension_launch,
                ..Default::default()
            },
            |runtime| {
                assert!(runtime.extensions().status().active.is_empty());
                shutdown.request();
                Ok(())
            },
        )
    };
    let allowed = || {
        PackageStore::open(&profile.path().join("extensions"), ArchiveLimits::default())
            .unwrap()
            .grants()
            .unwrap()
            .allows(&artifact, &native_permission)
    };
    let result = run(vec![
        Operation::Install(archive_path),
        Operation::ReviewNative {
            selection,
            output: review.clone(),
        },
    ]);
    #[cfg(target_os = "linux")]
    if !golden_io::owned_process::has_delegated_native_scope() {
        assert!(result.unwrap_err().to_string().contains("ownership is unavailable"));
        assert!(!review.exists());
        return;
    }
    #[cfg(target_os = "macos")]
    if !golden_io::owned_process::has_macos_native_owner() {
        assert!(result.unwrap_err().to_string().contains("ownership is unavailable"));
        assert!(!review.exists());
        return;
    }
    result.unwrap();
    assert!(!allowed());
    let approve = |path: PathBuf, digest| {
        run(vec![Operation::ApproveNative {
            review: path,
            executable: digest,
        }])
    };
    assert!(approve(review.clone(), ContentDigest::hash(b"different binary")).is_err());
    assert!(!allowed());

    let forged = profile.path().join("forged.json");
    let review_bytes = fs::read(&review).unwrap();
    let mut changed: serde_json::Value = serde_json::from_slice(&review_bytes).unwrap();
    changed["reviewed"]["target"]["dependencies"][0]["sha256"] = json!(ContentDigest::hash(b"different dependency"));
    fs::write(&forged, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(approve(forged, executable).unwrap_err().to_string().contains("changed"));
    assert!(!allowed());
    approve(review, executable).unwrap();
    assert!(allowed());
}
