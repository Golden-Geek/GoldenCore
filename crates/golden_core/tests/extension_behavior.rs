#[path = "fixtures/extension_level.rs"]
#[allow(dead_code)]
mod level;

use std::time::{Duration, Instant};

use golden_core::{
    app::create_new_project_engine,
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, DiagnosticCode, ExtensionChange, PackageArtifact, PackageManifest,
        PackageOrigin, PackageSelection, PackageStore, PermissionScope, PublisherDescription, describe_host,
    },
    parameter::{ParamValue, ParameterEventBehaviour},
    ui_sync::{UiEditIntent, UiProjectFileSpec},
};
use level::{FixtureNode, LevelInput, LevelOutput};

const MANIFEST: &str = include_str!("../../golden_extensions/tests/fixtures/level-package/manifest.json");
const DOUBLE: &[u8] = include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js");
const DOUBLE_ID: &str = "studio.levels:double";

fn stage(runtime: &ProductionRuntime<FixtureNode>, version: &str, source: &[u8]) -> PackageSelection {
    let package = artifact(version, source);
    runtime.extensions().stage(package.archive_bytes().to_vec()).unwrap()
}

fn artifact(version: &str, source: &[u8]) -> PackageArtifact {
    let mut manifest: PackageManifest = serde_json::from_str(MANIFEST).unwrap();
    manifest.version = version.parse().unwrap();
    manifest.files.clear();
    PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), source.to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

#[test]
fn authorized_development_replaces_privately_and_restores_the_installed_package() {
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        ProductionRuntime::with_extension_store(
            create_new_project_engine::<FixtureNode>().unwrap(),
            UiProjectFileSpec::default(),
            Some(PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap()),
        )
        .unwrap()
    };
    let runtime = open();
    let manager = runtime.extensions();
    let installed = stage(&runtime, "1.0.0", DOUBLE);
    manager
        .apply(ExtensionChange::Enable {
            selection: installed.clone(),
        })
        .unwrap();
    let original = runtime.extension_registry().lease(&installed.package).unwrap();
    let persisted = std::fs::read(profile.path().join("profile.json")).unwrap();
    let package = installed.package.clone();
    let session = manager.start_development(package.clone(), Default::default()).unwrap();
    assert_eq!(
        manager
            .start_development(package.clone(), Default::default())
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Conflict,
    );
    let foreign = ProductionRuntime::new(
        create_new_project_engine::<FixtureNode>().unwrap(),
        UiProjectFileSpec::default(),
    )
    .unwrap();
    assert_eq!(
        foreign
            .extensions()
            .apply_development(&session, Vec::new())
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied,
    );

    let key = level::key();
    let implementation = DOUBLE_ID.parse().unwrap();
    let invoke = || {
        runtime
            .invoke_extension_decision::<_, LevelOutput>(
                &key,
                ChoiceRequest::Selected(Some(&implementation)),
                LevelInput { value: 3.0 },
            )
            .unwrap()
            .output
            .value
    };
    let triple = artifact(
        "1.1.0",
        b"export default {activate(ctx){ctx.features.bind('double',({value})=>({value:value*3}))}}",
    );
    let old = manager
        .prepare_development(&session, triple.archive_bytes().to_vec())
        .unwrap();
    let newer = manager
        .prepare_development(&session, triple.archive_bytes().to_vec())
        .unwrap();
    assert_eq!(manager.commit(old).unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(invoke(), 6.0);
    let broken = artifact("1.2.0", b"export default {activate(ctx){}}");
    assert_eq!(
        manager
            .apply_development(&session, broken.archive_bytes().to_vec())
            .unwrap_err()
            .code,
        DiagnosticCode::InvalidPackage,
    );
    assert_eq!(manager.commit(newer).unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert!(original.check().is_ok());
    assert_eq!(invoke(), 6.0);
    let active = manager
        .apply_development(&session, triple.archive_bytes().to_vec())
        .unwrap();
    assert_eq!(original.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(
        active.active[&package].origin,
        PackageOrigin::Development {
            attachment: session.attachment()
        }
    );
    assert_eq!(active.active[&package].selection.digest, triple.digest());
    assert_eq!(active.confirmed_enabled[&package], installed.digest);
    assert_eq!(active.installed[&package], [installed.digest].into());
    assert_eq!(invoke(), 9.0);
    assert_eq!(
        manager
            .apply(ExtensionChange::Disable {
                package: package.clone()
            })
            .unwrap_err()
            .code,
        DiagnosticCode::Conflict,
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while !manager.status().retiring.is_empty() {
        assert!(Instant::now() < deadline, "the replaced worker did not retire");
        std::thread::yield_now();
    }
    let development = runtime.extension_registry().lease(&package).unwrap();
    let pending = manager
        .prepare_development(&session, triple.archive_bytes().to_vec())
        .unwrap();
    let _newer_source = manager.advance_development(&session).unwrap();
    assert_eq!(
        manager.commit(pending).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(invoke(), 9.0);
    let pending = manager
        .prepare_development(&session, triple.archive_bytes().to_vec())
        .unwrap();
    let restored = manager.stop_development(&session).unwrap();
    assert_eq!(
        manager.commit(pending).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(development.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(restored.active[&package].origin, PackageOrigin::Installed);
    assert_eq!(restored.active[&package].selection, installed);
    assert_eq!(invoke(), 6.0);
    assert_eq!(std::fs::read(profile.path().join("profile.json")).unwrap(), persisted);
    assert_eq!(
        manager.apply_development(&session, Vec::new()).unwrap_err().code,
        DiagnosticCode::Cancelled
    );
    let reopened = manager.start_development(package, Default::default()).unwrap();
    assert_ne!(reopened.attachment(), session.attachment());
    assert_eq!(std::fs::read_dir(profile.path().join("content")).unwrap().count(), 1);
}

#[test]
fn a_new_development_package_needs_no_installed_revision() {
    let profile = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<FixtureNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let package = "studio.levels".parse().unwrap();
    let session = manager.start_development(package, Default::default()).unwrap();
    let package = artifact("1.0.0", DOUBLE);
    let published = manager
        .apply_development(&session, package.archive_bytes().to_vec())
        .unwrap();
    assert!(published.installed.is_empty());
    assert!(published.desired_enabled.is_empty());
    assert!(published.confirmed_enabled.is_empty());
    let key = level::key();
    let choice = DOUBLE_ID.parse().unwrap();
    let resolve = || {
        runtime.invoke_extension_decision::<_, LevelOutput>(
            &key,
            ChoiceRequest::Selected(Some(&choice)),
            LevelInput { value: 3.0 },
        )
    };
    assert_eq!(resolve().unwrap().output.value, 6.0);
    assert!(manager.stop_development(&session).unwrap().active.is_empty());
    let result = resolve().unwrap();
    assert_eq!(result.output.value, 3.0);
    assert_eq!(result.status, ChoiceStatus::Fallback);
    assert!(
        std::fs::read_dir(profile.path().join("content"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn development_authorization_is_separate_even_for_identical_installed_bytes() {
    let profile = tempfile::tempdir().unwrap();
    let store = || PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<FixtureNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(store()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let mut manifest: PackageManifest = serde_json::from_str(MANIFEST).unwrap();
    manifest.permissions = vec![
        serde_json::from_value(serde_json::json!({"kind":"projectRead","scope":"fixture","required":true})).unwrap(),
    ];
    let scope = PermissionScope::from(&manifest.permissions[0]);
    let artifact = PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), DOUBLE.to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let bytes = || artifact.archive_bytes().to_vec();
    let installed = manager.stage(bytes()).unwrap();
    store().set_grant(&artifact, &scope, true).unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: installed.clone(),
        })
        .unwrap();
    let package = installed.package.clone();

    let unauthorized = manager.start_development(package.clone(), Default::default()).unwrap();
    assert_eq!(
        manager.apply_development(&unauthorized, bytes()).unwrap_err().code,
        DiagnosticCode::PermissionDenied,
    );
    assert_eq!(manager.status().active[&package].origin, PackageOrigin::Installed);
    let installed_lease = runtime.extension_registry().lease(&package).unwrap();
    manager.stop_development(&unauthorized).unwrap();

    let approved = manager
        .start_development(package.clone(), [scope.clone()].into())
        .unwrap();
    let overlay = manager.apply_development(&approved, bytes()).unwrap();
    assert_eq!(overlay.active[&package].selection, installed);
    assert_eq!(
        installed_lease.check().unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(
        overlay.active[&package].origin,
        PackageOrigin::Development {
            attachment: approved.attachment()
        }
    );
    let live = runtime.extension_registry().lease(&package).unwrap();
    let revoked = manager.revoke_grant(&installed, &scope).unwrap();
    assert_eq!(revoked.active[&package], overlay.active[&package]);
    assert!(live.check().is_ok());

    let stopped = manager.stop_development(&approved).unwrap();
    assert_eq!(live.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert!(!stopped.active.contains_key(&package));
    assert_eq!(stopped.confirmed_enabled[&package], installed.digest);
    assert!(
        stopped
            .diagnostics
            .iter()
            .any(|issue| issue.code == DiagnosticCode::PermissionDenied)
    );
    assert!(!store().grants().unwrap().allows(&artifact, &scope));
}

#[test]
fn local_sdk_exports_use_the_advertised_host_and_exact_staged_revision() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<FixtureNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let bytes = describe_host::<FixtureNode>().unwrap().canonical_bytes().unwrap();
    assert_eq!(manager.host_sdk().unwrap().file("sdk.json").unwrap(), bytes);

    let source = b"throw new Error('SDK exports must never activate the package')";
    let first = stage(&runtime, "1.0.0", source);
    let second = stage(&runtime, "1.1.0", source);
    for (selection, version) in [(&first, "1.0.0"), (&second, "1.1.0")] {
        let sdk = manager.publisher_sdk(selection).unwrap();
        let published: PublisherDescription = serde_json::from_slice(sdk.file("publisher.json").unwrap()).unwrap();
        assert_eq!(published.package, selection.package);
        assert_eq!(published.digest, selection.digest);
        assert_eq!(published.version.to_string(), version);
    }
    assert!(manager.status().active.is_empty());
}

#[test]
fn removing_an_updated_quickjs_package_releases_managed_archives_and_keeps_author_files() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("profile");
    let open = || {
        ProductionRuntime::with_extension_store(
            create_new_project_engine::<FixtureNode>().unwrap(),
            UiProjectFileSpec::default(),
            Some(PackageStore::open(&profile, ArchiveLimits::default()).unwrap()),
        )
        .unwrap()
    };
    let runtime = open();
    let manager = runtime.extensions();
    let original = stage(&runtime, "1.0.0", DOUBLE);
    let updated = stage(
        &runtime,
        "1.1.0",
        b"export default {activate(ctx){ctx.features.bind('double',({value})=>({value:value*3}))}}",
    );
    let archive_path = |selection: &PackageSelection| {
        profile
            .join("content")
            .join(format!("{}.golden-extension", selection.digest))
    };
    let author_file = directory.path().join("author.golden-extension");
    let original_bytes = std::fs::read(archive_path(&original)).unwrap();
    std::fs::write(&author_file, &original_bytes).unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: original.clone(),
        })
        .unwrap();
    manager
        .apply(ExtensionChange::Update {
            selection: updated.clone(),
        })
        .unwrap();
    assert!(archive_path(&original).is_file());
    let before = runtime.current_project_generation();
    let history = runtime.read_model().current_snapshot().history.clone();
    let lease = runtime.extension_registry().lease(&updated.package).unwrap();
    let selected = DOUBLE_ID.parse().unwrap();
    let invoke = || {
        runtime
            .invoke_extension_decision::<_, LevelOutput>(
                &level::key(),
                ChoiceRequest::Selected(Some(&selected)),
                LevelInput { value: 3.0 },
            )
            .unwrap()
    };
    assert_eq!(invoke().output.value, 9.0);

    let removed = manager.remove(&updated.package).unwrap();
    assert!(!removed.installed.contains_key(&updated.package));
    assert!(!removed.confirmed_enabled.contains_key(&updated.package));
    assert!(
        removed
            .retiring
            .iter()
            .all(|entry| entry.selection.package != updated.package)
    );
    assert_eq!(lease.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(invoke().output.value, 3.0);
    assert_eq!(runtime.current_project_generation(), before);
    assert_eq!(runtime.read_model().current_snapshot().history, history);
    assert!(!archive_path(&original).exists() && !archive_path(&updated).exists());
    assert_eq!(std::fs::read(&author_file).unwrap(), original_bytes);
    let restarted = open();
    assert!(!restarted.extensions().status().active.contains_key(&updated.package));
}

#[test]
fn published_quickjs_decision_uses_the_plan_package_and_preserves_a_working_generation() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<FixtureNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selected = stage(&runtime, "1.0.0", DOUBLE);
    manager
        .apply(ExtensionChange::Enable {
            selection: selected.clone(),
        })
        .unwrap();
    let key = level::key();
    let double = DOUBLE_ID.parse().unwrap();
    let invoke = |choice| runtime.invoke_extension_decision::<_, LevelOutput>(&key, choice, LevelInput { value: 3.0 });
    let default = invoke(ChoiceRequest::Selected(None)).unwrap();
    assert_eq!(default.output.value, 3.0);
    assert_eq!(default.status, ChoiceStatus::Default);
    let result = invoke(ChoiceRequest::Selected(Some(&double))).unwrap();
    assert_eq!(result.output.value, 6.0);
    assert_eq!(result.implementation, double);
    assert_eq!(result.status, ChoiceStatus::Selected);
    let old = runtime.extension_registry();
    let broken = stage(&runtime, "1.0.1", b"export default {activate(ctx){}}");
    assert_eq!(
        manager
            .apply(ExtensionChange::Enable { selection: broken })
            .err()
            .unwrap()
            .code,
        DiagnosticCode::InvalidPackage
    );
    assert!(std::sync::Arc::ptr_eq(&old, &runtime.extension_registry()));
    assert_eq!(
        invoke(ChoiceRequest::Selected(Some(&double))).unwrap().output.value,
        6.0
    );

    let bad_result = stage(
        &runtime,
        "1.0.2",
        b"export default {activate(ctx){ctx.features.bind('double',()=>({value:'invalid'}))}}",
    );
    manager
        .apply(ExtensionChange::Enable { selection: bad_result })
        .unwrap();
    assert_eq!(
        invoke(ChoiceRequest::Selected(Some(&double))).err().unwrap().code,
        DiagnosticCode::InvalidPayload
    );
    assert!(manager.status().active.contains_key(&selected.package));
    let throwing = stage(
        &runtime,
        "1.0.3",
        b"export default {activate(ctx){ctx.features.bind('double',()=>{throw Error('failed')})}}",
    );
    manager.apply(ExtensionChange::Enable { selection: throwing }).unwrap();
    assert_eq!(
        invoke(ChoiceRequest::Selected(Some(&double))).err().unwrap().code,
        DiagnosticCode::GuestFault
    );
    assert!(!manager.status().active.contains_key(&selected.package));
    let fallback = invoke(ChoiceRequest::Selected(Some(&double))).unwrap();
    assert_eq!(fallback.status, ChoiceStatus::Fallback);
    assert_eq!(fallback.output.value, 3.0);
    let looping = stage(
        &runtime,
        "1.0.4",
        b"export default {activate(ctx){ctx.features.bind('double',()=>{while(true){}})}}",
    );
    manager.apply(ExtensionChange::Enable { selection: looping }).unwrap();
    assert_eq!(
        invoke(ChoiceRequest::Selected(Some(&double))).err().unwrap().code,
        DiagnosticCode::Timeout
    );
    let (_, value) = runtime.capture_app(level::level_ids).unwrap();
    assert!(
        runtime
            .apply_ui_transaction(
                UiEditIntent::SetParam {
                    node: value,
                    value: ParamValue::Float(4.0),
                    behaviour: ParameterEventBehaviour::Append,
                },
                None
            )
            .unwrap()
            .acknowledgement
            .success
    );
    assert_eq!(invoke(ChoiceRequest::Selected(None)).unwrap().output.value, 3.0);
}
