use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine, default_project_settings_tree, prepare_engine_for_runtime},
    application::ProductionRuntime,
    edit::NodeTree,
    extensions::{
        ArchiveLimits, ChoiceStatus, ContractResult, DiagnosticCode, ExecutionClass, ExtensionChange, ModuleExtensions,
        PackageArtifact, PackageSelection, PackageStore, describe_host,
    },
    node::{DeclId, Folder, Node},
    parameter::{ParamValue, Parameter, ParameterChangeCheck, ParameterEnumDomainPolicy, ParameterEnumOption},
    ui_sync::{UiEditIntent, UiProjectFileSpec},
};
use golden_timeline::{
    Block, BlockLayer, BlockSample,
    extensions::{PreparedBlockFade, block_fade_contract, prepare_block_fade, register_timeline_extensions},
};
use serde_json::json;
use uuid::Uuid;

const CHOICE_PATH: &[&str] = &["timeline", "block_fade"];
const BUILTIN: &str = "golden.timeline:linear";
const ALTERNATIVE: &str = "studio.fade:curve";

golden_core::define_node_enum!(
    enum TimelineApp {}
);
impl ProjectLifecycle for TimelineApp {
    fn register_extension_modules(modules: &mut ModuleExtensions<'_>) -> ContractResult<()> {
        register_timeline_extensions(modules, CHOICE_PATH)
    }

    fn project_settings_tree() -> Option<NodeTree> {
        let mut folder = Folder::new_schema_owned("Timeline");
        folder.node_data_mut().meta.decl_id = DeclId(CHOICE_PATH[0].into());
        let default = ParamValue::Enum("default".into());
        let mut choice = Parameter::new("Block Fade", default.clone(), ParameterChangeCheck::ValueChange);
        choice.node_data_mut().meta.decl_id = DeclId(CHOICE_PATH[1].into());
        choice.constraints.enum_domain = Some(ParameterEnumDomainPolicy::Open);
        choice.constraints.enum_options = vec![ParameterEnumOption {
            variant_id: "default".into(),
            value: default,
            label: "Default".into(),
            tags: Vec::new(),
            ordering: None,
        }]
        .into();
        choice.control_modes_enabled = false;
        Some(default_project_settings_tree().with_child(NodeTree::new(folder).with_child(NodeTree::new(choice))))
    }
}

golden_core::define_node_enum!(
    enum CoreOnly {}
);
impl ProjectLifecycle for CoreOnly {}

fn stage(runtime: &ProductionRuntime<TimelineApp>, version: &str, curve: &str) -> PackageSelection {
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":"studio.fade", "name":"Fade", "version":version,
        "requires":[{"id":"golden.timeline.block-fade","major":1}],
        "contributes":[{
            "id":"curve", "contract":"golden.timeline.block-fade", "major":1, "kind":"provide", "execution":"timeline",
            "data":{"curve":curve}
        }]
    }))
    .unwrap();
    let artifact = PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default()).unwrap();
    runtime.extensions().stage(artifact.archive_bytes().to_vec()).unwrap()
}

#[test]
fn timeline_extension_requires_explicit_module_registration() {
    let host = describe_host::<CoreOnly>().unwrap();
    assert!(!host.classes.contains(&ExecutionClass::Timeline));
    assert!(
        host.contracts
            .iter()
            .all(|row| row.descriptor.key != block_fade_contract())
    );
    let mut engine = create_new_project_engine::<CoreOnly>().unwrap();
    engine.prepare_extension_registry().unwrap();
    assert!(matches!(prepare_block_fade(&engine), Err(error) if error.code == DiagnosticCode::Unavailable));
}

#[test]
fn project_choice_changes_block_opacity_and_recovers_on_package_removal() {
    let profile = tempfile::tempdir().unwrap();
    let mut engine = create_new_project_engine::<TimelineApp>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let sample_choice = || runtime.capture_app(prepare_block_fade).unwrap().unwrap();
    let layer = overlapping_blocks();
    let mut baseline = Vec::new();
    layer.sample(110, &mut baseline);
    let native = sample_choice();
    assert_eq!(native.choice().status, ChoiceStatus::Default);
    assert_eq!(native.choice().effective.as_ref().unwrap().to_string(), BUILTIN);
    assert_eq!(sample(&layer, 110, &native), baseline);
    assert_eq!(baseline[1].opacity, 0.25);

    let manager = runtime.extensions();
    let selected = stage(&runtime, "1.0.0", "smoothstep");
    let package = selected.package.clone();
    manager.apply(ExtensionChange::Enable { selection: selected }).unwrap();
    let report = manager.registry_report().unwrap();
    assert_eq!(report.project_choices[0].choice.status, ChoiceStatus::Default);
    let alternative = ALTERNATIVE.parse().unwrap();
    assert!(report.project_choices[0].candidates.contains(&alternative));
    let choice = serde_json::from_value(json!({
        "kind":"setExtensionProjectChoice",
        "contract":block_fade_contract(),
        "project_generation":report.project_generation,
        "registry_epoch":report.status.epoch,
        "expected":null,
        "requested":alternative
    }))
    .unwrap();
    assert!(
        runtime
            .apply_ui_transaction(choice, None)
            .unwrap()
            .acknowledgement
            .success
    );
    let smooth = sample_choice();
    assert_eq!(smooth.choice().status, ChoiceStatus::Selected);
    assert_eq!(smooth.choice().effective.as_ref(), Some(&alternative));
    let changed = sample(&layer, 110, &smooth);
    assert_eq!(changed[1].opacity, 0.15625);
    assert_eq!(changed[0].weight, 0.84375);
    assert_eq!(changed[1].weight, 0.15625);
    assert_eq!(changed[1].source_time, baseline[1].source_time);
    assert_eq!(sample(&layer, 170, &smooth)[1].opacity, 0.15625);
    assert_eq!(sample(&layer, 180, &smooth).len(), 1);
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert_eq!(sample(&layer, 110, &sample_choice()), baseline);
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Redo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert_eq!(sample(&layer, 110, &sample_choice()), changed);

    let active_epoch = runtime.extension_registry().epoch();
    let invalid = stage(&runtime, "1.0.1", "unbounded");
    let failure = manager
        .apply(ExtensionChange::Update { selection: invalid })
        .unwrap_err();
    assert_eq!(failure.code, DiagnosticCode::InvalidPayload, "{failure:?}");
    assert_eq!(runtime.extension_registry().epoch(), active_epoch);
    assert_eq!(sample(&layer, 110, &sample_choice()), changed);

    let history = runtime.history_state().unwrap();
    manager.apply(ExtensionChange::Disable { package }).unwrap();
    assert_eq!(sample(&layer, 110, &smooth), baseline);
    let fallback = sample_choice();
    assert_eq!(fallback.choice().status, ChoiceStatus::Fallback);
    assert_eq!(fallback.choice().requested.as_ref(), Some(&alternative));
    assert_eq!(fallback.choice().effective.as_ref().unwrap().to_string(), BUILTIN);
    assert_eq!(
        manager.registry_report().unwrap().project_choices[0].choice,
        *fallback.choice()
    );
    assert_eq!(sample(&layer, 110, &fallback), baseline);
    assert_eq!(runtime.history_state().unwrap(), history);
}

fn overlapping_blocks() -> BlockLayer {
    BlockLayer::new(vec![
        Block {
            id: Uuid::from_u128(1),
            start: 0,
            length: 300,
            source_offset: 0,
            fade_in: 0,
            fade_out: 0,
        },
        Block {
            id: Uuid::from_u128(2),
            start: 100,
            length: 80,
            source_offset: 1000,
            fade_in: 0,
            fade_out: 0,
        },
    ])
    .unwrap()
}

fn sample(layer: &BlockLayer, at: u64, fade: &PreparedBlockFade) -> Vec<BlockSample> {
    let mut samples = Vec::new();
    layer.sample_with_fade(at, &mut samples, fade);
    samples
}
