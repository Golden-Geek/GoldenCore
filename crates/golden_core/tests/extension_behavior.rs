#[path = "fixtures/extension_level.rs"]
#[allow(dead_code)]
mod level;

use golden_core::{
    app::create_new_project_engine,
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, DiagnosticCode, ExtensionChange, PackageArtifact, PackageManifest,
        PackageSelection, PackageStore,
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
