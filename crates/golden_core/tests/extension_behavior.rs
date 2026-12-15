#[path = "fixtures/extension_level.rs"]
#[allow(dead_code)]
mod level;

use golden_core::{
    app::create_new_project_engine,
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, DiagnosticCode, ExtensionChange, PackageArtifact, PackageManifest,
        PackageSelection, PackageStore, PublisherDescription, describe_host,
    },
    parameter::{ParamValue, ParameterEventBehaviour},
    ui_sync::{UiEditIntent, UiProjectFileSpec},
};
use level::{FixtureNode, LevelInput, LevelOutput};

const MANIFEST: &str = include_str!("../../golden_extensions/tests/fixtures/level-package/manifest.json");
const DOUBLE: &[u8] = include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js");
const DOUBLE_ID: &str = "studio.levels:double";

fn stage(runtime: &ProductionRuntime<FixtureNode>, version: &str, source: &[u8]) -> PackageSelection {
    let mut manifest: PackageManifest = serde_json::from_str(MANIFEST).unwrap();
    manifest.version = version.parse().unwrap();
    manifest.files.clear();
    let package = PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), source.to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    runtime.extensions().stage(package.archive_bytes().to_vec()).unwrap()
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
    let looping = stage(
        &runtime,
        "1.0.3",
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
