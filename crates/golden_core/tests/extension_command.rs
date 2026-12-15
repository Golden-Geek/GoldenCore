#[path = "fixtures/extension_level.rs"]
#[allow(dead_code)]
mod level;

use std::{sync::mpsc, thread, time::Duration};

use golden_core::{
    app::PROJECT_SETTINGS_DECL_ID,
    app::{ProjectLifecycle, create_new_project_engine, load_sparse_project_file, prepare_engine_for_runtime},
    application::{
        ApplicationError, ExtensionDecisionCommand, ExtensionDecisionReceipt, ExtensionParameterWrite,
        ProductionRuntime, ProjectReplacement, ProjectSaveRequest,
    },
    edit::NodeTree,
    engine::Engine,
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase,
        ExtensionBuilder, ExtensionChange, ModifierScope, ModifierSelection, ModifierStage, PackageArtifact,
        PackageManifest, PackageStore, QualifiedId,
    },
    node::{DeclId, Folder, Node, NodeId, NodeUuid},
    parameter::{ParamValue, Parameter, ParameterChangeCheck, ParameterEventBehaviour},
    transport::{UiServerConfig, UiServerShutdown, run_with_ui_server_config_and_ready},
    ui_sync::{UiEditIntent, UiEventKind, UiProjectFileSpec},
};
use level::{IDENTITY, Level, LevelInput, LevelOutput};

const DOUBLE: &str = "studio.levels:double";
const MODIFIER_ROWS: [&str; 2] = ["plus-one", "times-two"];
const PACKAGE_DIGEST: &str = "48029c1b3d276c2d9037e081d4364d0d5985c7c28a7b61a4dfbcc503dabc4210";

golden_core::define_node_enum!(
    pub enum BehaviorNode {
        Level,
    }
);

impl ProjectLifecycle for BehaviorNode {
    fn application_id() -> &'static str {
        "fixture"
    }

    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        level::register_composable_level_decision(builder)
    }

    fn project_settings_tree() -> Option<NodeTree> {
        Some(
            level::settings_tree(false)
                .with_child(modifier_folder("Input modifiers", "input_modifiers", &MODIFIER_ROWS))
                .with_child(modifier_folder(
                    "Output modifiers",
                    "output_modifiers",
                    &["subtract-one"],
                )),
        )
    }

    fn extension_modifier_selections(engine: &Engine<Self>) -> ContractResult<Vec<ModifierSelection>> {
        let tree = engine.process_tree_snapshot();
        let Some(settings) = tree.find_child_by_decl_id(engine.root, PROJECT_SETTINGS_DECL_ID) else {
            return Ok(Vec::new());
        };
        let mut selections = Vec::new();
        for (stage, folder) in [
            (ModifierStage::Input, "input_modifiers"),
            (ModifierStage::Output, "output_modifiers"),
        ] {
            let Some(folder) = tree.find_child_by_decl_id(settings, folder) else {
                continue;
            };
            let mut selected = Vec::new();
            for &row in tree.child_ids_slice(folder) {
                let Some(enabled) = tree.find_child_by_decl_id(row, "selected") else {
                    continue;
                };
                if level::value(engine, enabled) == ParamValue::Bool(true) {
                    let implementation = tree
                        .find_child_by_decl_id(row, "implementation")
                        .map(|key| level::value(engine, key));
                    let Some(ParamValue::Enum(key)) = implementation else {
                        return Err(invalid_modifier_row());
                    };
                    selected.push(key.parse().map_err(|_| invalid_modifier_row())?);
                }
            }
            selections.push(ModifierSelection {
                contract: level::key(),
                stage,
                scope: ModifierScope::Project,
                enabled: selected.iter().cloned().collect(),
                user_order: selected,
            });
        }
        Ok(selections)
    }

    fn initialize_new_project(engine: &mut Engine<Self>) -> Result<(), String> {
        engine.add_node(Level::new().into(), Some(engine.root));
        engine.apply_edits().map_err(|error| error.to_string())
    }

    fn validate_ui_intent(_engine: &Engine<Self>, intent: &UiEditIntent) -> Result<(), String> {
        if matches!(
            intent,
            UiEditIntent::SetParam {
                value: ParamValue::Float(8.0),
                ..
            }
        ) {
            return Err("fixture app policy rejects 8".into());
        }
        Ok(())
    }
}

fn modifier_folder(name: &str, id: &str, rows: &[&str]) -> NodeTree {
    let mut folder = Folder::new(name);
    folder.node_data_mut().meta.decl_id = DeclId(id.into());
    let mut folder = NodeTree::new(folder);
    for &id in rows {
        let mut row = Folder::new(id);
        row.node_data_mut().meta.decl_id = DeclId(id.into());
        let mut selected = Parameter::new(
            "Include modifier",
            ParamValue::Bool(false),
            ParameterChangeCheck::ValueChange,
        );
        selected.node_data_mut().meta.decl_id = DeclId("selected".into());
        selected.control_modes_enabled = false;
        let mut implementation = Parameter::new(
            "Implementation",
            ParamValue::Enum(format!("studio.arithmetic:{id}")),
            ParameterChangeCheck::ValueChange,
        );
        implementation.node_data_mut().meta.decl_id = DeclId("implementation".into());
        implementation.control_modes_enabled = false;
        folder = folder.with_child(
            NodeTree::new(row)
                .with_child(NodeTree::new(implementation))
                .with_child(NodeTree::new(selected)),
        );
    }
    folder
}

fn invalid_modifier_row() -> Box<Diagnostic> {
    Box::new(Diagnostic::new(
        DiagnosticPhase::Resolve,
        DiagnosticCode::InvalidPayload,
        "modifier row has an invalid implementation key",
    ))
}

fn level_param(engine: &Engine<BehaviorNode>, id: NodeId) -> Result<NodeId, String> {
    match engine.nodes.get(id) {
        Some(BehaviorNode::Level(level)) => Ok(level.value_id()),
        _ => Err("Apply requires a Level item".into()),
    }
}

fn observe(engine: &Engine<BehaviorNode>, id: NodeId) -> Result<(Option<QualifiedId>, LevelInput), String> {
    let node = level_param(engine, id)?;
    let ParamValue::Float(value) = level::value(engine, node) else {
        return Err("Level must be a Float".into());
    };
    let ParamValue::Enum(selection) = level::value(engine, level::choice_id(engine)) else {
        return Err("Level transform must be a choice".into());
    };
    let selection = (selection != "default")
        .then(|| selection.parse())
        .transpose()
        .map_err(|_| "invalid Level transform identity")?;
    Ok((selection, LevelInput { value }))
}

fn uuid(engine: &Engine<BehaviorNode>, node: NodeId) -> NodeUuid {
    engine.nodes.get(node).unwrap().node_data().meta.uuid
}

fn command(target: NodeUuid) -> ExtensionDecisionCommand {
    ExtensionDecisionCommand {
        label: "Apply Level transform".into(),
        key: level::key(),
        target,
        cancellation: Default::default(),
    }
}

fn apply(
    runtime: &ProductionRuntime<BehaviorNode>,
    target: NodeUuid,
) -> Result<ExtensionDecisionReceipt<LevelOutput>, ApplicationError> {
    runtime.apply_extension_decision(command(target), observe, |engine, node, output: &LevelOutput| {
        Ok(vec![ExtensionParameterWrite {
            target: uuid(engine, level_param(engine, node)?),
            value: ParamValue::Float(output.value),
        }])
    })
}

fn rejected(result: Result<ExtensionDecisionReceipt<LevelOutput>, ApplicationError>, code: DiagnosticCode) -> String {
    let Some(ApplicationError::Extension(error)) = result.err() else {
        panic!("expected structured extension rejection");
    };
    assert_eq!(error.code, code);
    assert!(error.request_id.is_some());
    error.message
}

type PausedApply = (
    thread::JoinHandle<Result<ExtensionDecisionReceipt<LevelOutput>, ApplicationError>>,
    mpsc::Sender<()>,
);

fn start_fixture_runtime(profile: &std::path::Path) -> ProductionRuntime<BehaviorNode> {
    let mut engine = create_new_project_engine::<BehaviorNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile, ArchiveLimits::default()).unwrap()),
    )
    .unwrap()
}

fn pause_apply_at_reply(runtime: &ProductionRuntime<BehaviorNode>, target: NodeUuid) -> PausedApply {
    let (entered, paused) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let runtime = runtime.clone();
    let worker = thread::spawn(move || {
        level::pause_next_level_reply(entered, wait);
        apply(&runtime, target)
    });
    paused.recv_timeout(Duration::from_secs(5)).unwrap();
    (worker, release)
}

#[test]
fn level_cutover_fences_late_replies_and_preserves_choice_and_history() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(&directory.path().join("extensions"));
    let manager = runtime.extensions();
    let stage = |version: &str, behavior: &[u8]| {
        let mut manifest: PackageManifest = serde_json::from_str(include_str!(
            "../../golden_extensions/tests/fixtures/level-package/manifest.json"
        ))
        .unwrap();
        manifest.version = version.parse().unwrap();
        manifest.files.clear();
        let archive = PackageArtifact::pack(
            manifest,
            [("behavior.js".parse().unwrap(), behavior.to_vec())].into(),
            ArchiveLimits::default(),
        )
        .unwrap();
        manager.stage(archive.archive_bytes().to_vec()).unwrap()
    };
    let double = stage(
        "1.0.0",
        include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js"),
    );
    let triple = stage(
        "1.1.0",
        b"export default {activate(ctx){ctx.features.bind('double',({value})=>({value:value*3}))}}",
    );
    let broken = stage("1.2.0", b"export default {activate(){}}");
    manager.apply(ExtensionChange::Enable { selection: double }).unwrap();
    let (target, choice) = runtime
        .capture_app(|engine| {
            let id = engine
                .nodes
                .iter()
                .find(|(_, node)| matches!(node, BehaviorNode::Level(_)))
                .unwrap()
                .0;
            (uuid(engine, id), level::choice_id(engine))
        })
        .unwrap();
    assert!(
        runtime
            .apply_ui_transaction(
                UiEditIntent::SetParam {
                    node: choice,
                    value: ParamValue::Enum(DOUBLE.into()),
                    behaviour: ParameterEventBehaviour::Append
                },
                None
            )
            .unwrap()
            .acknowledgement
            .success
    );

    let value = || {
        runtime
            .capture_app(move |engine| observe(engine, engine.node_id_by_uuid(target).unwrap()).unwrap())
            .unwrap()
    };
    let undo = || {
        assert!(
            runtime
                .apply_ui_transaction(UiEditIntent::Undo, None)
                .unwrap()
                .acknowledgement
                .success
        )
    };
    let save_path = directory.path().join("level-cutover.json");
    let save = || {
        runtime
            .save_project(ProjectSaveRequest {
                path: save_path.to_string_lossy().into_owned(),
                ui_state: None,
            })
            .unwrap()
    };
    let reopen = || {
        runtime
            .replace_project(ProjectReplacement {
                engine: load_sparse_project_file::<BehaviorNode, _>(&save_path).unwrap(),
                project_file: UiProjectFileSpec {
                    current_path: Some(save_path.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                reason: "reload Level cutover fixture".into(),
                recover: false,
            })
            .unwrap()
    };
    let generation = runtime.current_project_generation();
    let history = runtime.read_model().current_snapshot().history.clone();
    let (old, release) = pause_apply_at_reply(&runtime, target);
    let prepared = manager
        .prepare(ExtensionChange::Update {
            selection: triple.clone(),
        })
        .unwrap();
    let saved = save();
    assert_eq!(saved.document_revision, history.current_history_state_id);
    manager.commit(prepared).unwrap();
    let after_cutover_cursor = runtime.read_model().current_cursor();
    release.send(()).unwrap();
    rejected(old.join().unwrap(), DiagnosticCode::StaleGeneration);
    assert_eq!(value().1.value, 3.0);
    assert_eq!(runtime.read_model().current_cursor(), after_cutover_cursor);
    assert_eq!(runtime.current_project_generation(), generation);
    assert_eq!(runtime.read_model().current_snapshot().history, history);

    let nine = apply(&runtime, target).unwrap();
    assert_eq!(nine.decision.output.value, 9.0);
    assert_eq!(nine.acknowledgement.history.undo_len, history.undo_len + 1);
    undo();
    let before_broken = runtime.extension_registry();
    assert_eq!(
        manager
            .apply(ExtensionChange::Update { selection: broken })
            .unwrap_err()
            .code,
        DiagnosticCode::InvalidPackage
    );
    assert!(std::sync::Arc::ptr_eq(&before_broken, &runtime.extension_registry()));
    assert_eq!(apply(&runtime, target).unwrap().decision.output.value, 9.0);
    undo();

    let (stale, release) = pause_apply_at_reply(&runtime, target);
    let node = runtime
        .capture_app(move |engine| engine.node_id_by_uuid(target).unwrap())
        .unwrap();
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::RemoveNode { node }, None)
            .unwrap()
            .acknowledgement
            .success
    );
    undo();
    assert_eq!(value().1.value, 3.0);
    let restored_cursor = runtime.read_model().current_cursor();
    release.send(()).unwrap();
    rejected(stale.join().unwrap(), DiagnosticCode::StaleTarget);
    assert_eq!(runtime.read_model().current_cursor(), restored_cursor);

    let (old_project, release) = pause_apply_at_reply(&runtime, target);
    reopen();
    release.send(()).unwrap();
    rejected(old_project.join().unwrap(), DiagnosticCode::StaleProject);
    assert_eq!(value().1.value, 3.0);

    manager
        .apply(ExtensionChange::Disable {
            package: triple.package.clone(),
        })
        .unwrap();
    save();
    reopen();
    assert!(runtime.extension_registry().lease(&triple.package).is_none());
    let fallback = apply(&runtime, target).unwrap();
    assert_eq!(fallback.decision.requested.unwrap().to_string(), DOUBLE);
    assert_eq!(fallback.decision.implementation.to_string(), IDENTITY);
    assert_eq!(fallback.decision.status, ChoiceStatus::Fallback);
    assert!(fallback.events.events.is_empty());

    manager.apply(ExtensionChange::Enable { selection: triple }).unwrap();
    let restored = apply(&runtime, target).unwrap();
    assert_eq!(restored.decision.output.value, 9.0);
    assert_eq!(
        restored.acknowledgement.history.undo_len,
        fallback.acknowledgement.history.undo_len + 1
    );
    assert_eq!(
        restored
            .events
            .events
            .iter()
            .filter(|event| matches!(
                &event.kind,
                UiEventKind::ParamChanged {
                    new_value: ParamValue::Float(9.0),
                    ..
                }
            ))
            .count(),
        1
    );
}

#[test]
fn level_modifiers_preserve_authored_order_and_reject_bad_proposals_and_updates_atomically() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(&directory.path().join("extensions"));
    let manager = runtime.extensions();
    let make = |manifest: PackageManifest, source: &[u8]| {
        let archive = PackageArtifact::pack(
            manifest,
            [("behavior.js".parse().unwrap(), source.to_vec())].into(),
            ArchiveLimits::default(),
        )
        .unwrap();
        manager.stage(archive.archive_bytes().to_vec()).unwrap()
    };
    let double = make(
        serde_json::from_str(include_str!(
            "../../golden_extensions/tests/fixtures/level-package/manifest.json"
        ))
        .unwrap(),
        include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js"),
    );
    let modifiers: PackageManifest =
        serde_json::from_str(include_str!("fixtures/level_modifiers/manifest.json")).unwrap();
    let source = include_bytes!("fixtures/level_modifiers/behavior.js");
    let arithmetic = make(modifiers.clone(), source);
    for selection in [double, arithmetic.clone()] {
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
    }
    let (target, value, choice, input, plus, times, plus_enabled, times_enabled, output_enabled) = runtime
        .capture_app(|engine| {
            let (id, value) = engine
                .nodes
                .iter()
                .find_map(|(id, node)| match node {
                    BehaviorNode::Level(level) => Some((id, level.value_id())),
                    _ => None,
                })
                .unwrap();
            let tree = engine.process_tree_snapshot();
            let child = |parent, name| {
                tree.find_child_by_decl_id(parent, name).unwrap_or_else(|| {
                    let declarations: Vec<_> = tree
                        .child_ids_slice(parent)
                        .iter()
                        .map(|id| &engine.nodes.get(*id).unwrap().node_data().meta.decl_id.0)
                        .collect();
                    panic!(
                        "missing setting {name} under {:?}; children: {declarations:?}",
                        engine.nodes.get(parent).unwrap().node_data().meta.decl_id
                    )
                })
            };
            let settings = child(engine.root, PROJECT_SETTINGS_DECL_ID);
            let input = child(settings, "input_modifiers");
            let plus = child(input, "plus-one");
            let times = child(input, "times-two");
            let output = child(child(settings, "output_modifiers"), "subtract-one");
            (
                uuid(engine, id),
                value,
                level::choice_id(engine),
                input,
                plus,
                times,
                child(plus, "selected"),
                child(times, "selected"),
                child(output, "selected"),
            )
        })
        .unwrap();
    let set = |node, value| {
        let receipt = runtime
            .apply_ui_transaction(
                UiEditIntent::SetParam {
                    node,
                    value,
                    behaviour: ParameterEventBehaviour::Append,
                },
                None,
            )
            .unwrap();
        assert!(receipt.acknowledgement.success, "{:?}", receipt.acknowledgement);
    };
    let undo = || {
        assert!(
            runtime
                .apply_ui_transaction(UiEditIntent::Undo, None)
                .unwrap()
                .acknowledgement
                .success
        )
    };
    let current = || {
        runtime
            .capture_app(move |engine| (level::value(engine, value), engine.ui_history_state()))
            .unwrap()
    };
    set(choice, ParamValue::Enum(DOUBLE.into()));
    set(value, ParamValue::Float(2.0));
    set(plus_enabled, ParamValue::Bool(true));
    set(times_enabled, ParamValue::Bool(true));

    let before = current();
    let cursor = runtime.read_model().current_cursor();
    let invalid = rejected(apply(&runtime, target), DiagnosticCode::Rejected);
    assert!(invalid.contains("value 12 is higher than max 10"), "{invalid}");
    assert_eq!(current(), before);
    assert_eq!(runtime.read_model().current_cursor(), cursor);

    let reorder = runtime
        .apply_ui_transaction(
            UiEditIntent::MoveNode {
                node: plus,
                new_parent: input,
                new_prev_sibling: Some(times),
            },
            None,
        )
        .unwrap();
    assert!(reorder.acknowledgement.success, "{:?}", reorder.acknowledgement);
    let selected = DOUBLE.parse().unwrap();
    let direct = runtime
        .invoke_extension_decision::<_, LevelOutput>(
            &level::key(),
            ChoiceRequest::Keyed(&selected),
            LevelInput { value: 2.0 },
        )
        .unwrap();
    assert_eq!(direct.output.value, 10.0);
    let absent = "studio.missing:transform".parse().unwrap();
    let unavailable = runtime
        .invoke_extension_decision::<_, LevelOutput>(
            &level::key(),
            ChoiceRequest::Keyed(&absent),
            LevelInput { value: 12.0 },
        )
        .err()
        .unwrap();
    assert_eq!(unavailable.code, DiagnosticCode::Unavailable);
    let reversed = apply(&runtime, target).unwrap();
    assert_eq!(reversed.decision.output.value, 10.0);
    assert_eq!(
        reversed.acknowledgement.history.undo_len,
        reorder.acknowledgement.history.undo_len + 1
    );
    assert_eq!(reversed.events.events.iter().filter(|event| matches!(&event.kind, UiEventKind::ParamChanged { param, new_value: ParamValue::Float(10.0), .. } if *param == value)).count(), 1);
    undo();

    let live = runtime.extension_registry();
    let mut conflicting = serde_json::to_value(modifiers).unwrap();
    conflicting["version"] = serde_json::json!("1.1.0");
    conflicting["contributes"][0]["before"] = serde_json::json!([{"implementation":"studio.arithmetic:times-two"}]);
    conflicting["contributes"][1]["before"] = serde_json::json!([{"implementation":"studio.arithmetic:plus-one"}]);
    let selection = make(serde_json::from_value(conflicting).unwrap(), source);
    let error = manager.apply(ExtensionChange::Update { selection }).unwrap_err();
    assert_eq!(error.code, DiagnosticCode::Cycle);
    assert_eq!(error.details.affected_choices.len(), 3);
    assert!(std::sync::Arc::ptr_eq(&live, &runtime.extension_registry()));
    assert_eq!(manager.status().active[&arithmetic.package].selection, arithmetic);
    assert_eq!(apply(&runtime, target).unwrap().decision.output.value, 10.0);
    undo();

    let mut valid: PackageManifest =
        serde_json::from_str(include_str!("fixtures/level_modifiers/manifest.json")).unwrap();
    valid.version = "1.2.0".parse().unwrap();
    let selection = make(valid, source);
    let waiting = manager.prepare(ExtensionChange::Update { selection }).unwrap();
    set(output_enabled, ParamValue::Bool(true));
    assert_eq!(
        manager.commit(waiting).unwrap_err().code,
        DiagnosticCode::RevisionConflict
    );
    assert!(std::sync::Arc::ptr_eq(&live, &runtime.extension_registry()));
    assert_eq!(apply(&runtime, target).unwrap().decision.output.value, 9.0);
    undo();
    set(output_enabled, ParamValue::Bool(false));
    set(plus_enabled, ParamValue::Bool(false));
    set(times_enabled, ParamValue::Bool(false));
    assert_eq!(apply(&runtime, target).unwrap().decision.output.value, 4.0);
    undo();

    set(plus_enabled, ParamValue::Bool(true));
    set(times_enabled, ParamValue::Bool(true));
    let path = directory.path().join("modifier-order.json");
    let saved = runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into_owned(),
            ui_state: None,
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<BehaviorNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec {
                current_path: Some(saved.path),
                ..Default::default()
            },
            reason: "reload authored modifier order".into(),
            recover: false,
        })
        .unwrap();
    assert_eq!(apply(&runtime, target).unwrap().decision.output.value, 10.0);
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    manager
        .apply(ExtensionChange::Disable {
            package: arithmetic.package.clone(),
        })
        .unwrap();
    let cursor = runtime.read_model().current_cursor();
    rejected(apply(&runtime, target), DiagnosticCode::Unavailable);
    assert_eq!(runtime.read_model().current_cursor(), cursor);
    manager
        .apply(ExtensionChange::Enable { selection: arithmetic })
        .unwrap();
    assert_eq!(apply(&runtime, target).unwrap().decision.output.value, 10.0);
}

#[test]
fn level_command_receipt_and_headless_reopen_use_the_production_runtime() {
    let directory = tempfile::tempdir().unwrap();
    let engine = create_new_project_engine::<BehaviorNode>().unwrap();
    let shutdown = UiServerShutdown::default();
    let config = UiServerConfig {
        bind_addr: "127.0.0.1:0".into(),
        shutdown: Some(shutdown.clone()),
        extension_profile: Some(directory.path().join("extensions")),
        ..Default::default()
    };
    struct StopServer(UiServerShutdown);
    impl Drop for StopServer {
        fn drop(&mut self) {
            self.0.request();
        }
    }
    let _stop = StopServer(shutdown.clone());
    let (send, receive) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        run_with_ui_server_config_and_ready(engine, config, |runtime| {
            send.send(runtime).map_err(std::io::Error::other)
        })
    });
    let runtime = receive.recv_timeout(Duration::from_secs(10)).unwrap();
    let (target, value, choice) = runtime
        .capture_app(|engine| {
            let (id, value) = engine
                .nodes
                .iter()
                .find_map(|(id, node)| match node {
                    BehaviorNode::Level(level) => Some((id, level.value_id())),
                    _ => None,
                })
                .unwrap();
            (uuid(engine, id), value, level::choice_id(engine))
        })
        .unwrap();
    let initial_history = runtime.capture_app(|engine| engine.ui_history_state()).unwrap();
    let identity = apply(&runtime, target).unwrap();
    assert_eq!(identity.decision.implementation.to_string(), IDENTITY);
    assert_eq!(identity.decision.output.value, 3.0);
    assert_eq!(identity.acknowledgement.history, initial_history);
    assert!(identity.events.events.is_empty());

    let archive = PackageArtifact::pack(
        serde_json::from_str(include_str!(
            "../../golden_extensions/tests/fixtures/level-package/manifest.json"
        ))
        .unwrap(),
        [(
            "behavior.js".parse().unwrap(),
            include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js").to_vec(),
        )]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    assert_eq!(archive.digest().to_string(), PACKAGE_DIGEST);
    let manager = runtime.extensions();
    let selection = manager.stage(archive.archive_bytes().to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    assert_eq!(
        runtime
            .extension_registry()
            .decision::<LevelInput, LevelOutput>(&level::key())
            .unwrap()
            .available_candidates()
            .into_iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [IDENTITY, DOUBLE],
    );
    let default = apply(&runtime, target).unwrap();
    assert_eq!(default.decision.status, ChoiceStatus::Default);
    assert_eq!(default.decision.output.value, 3.0);
    assert_eq!(default.acknowledgement.history, initial_history);

    let selected = runtime
        .apply_ui_transaction(
            UiEditIntent::SetParam {
                node: choice,
                value: ParamValue::Enum(DOUBLE.into()),
                behaviour: ParameterEventBehaviour::Append,
            },
            None,
        )
        .unwrap();
    assert!(selected.acknowledgement.success);
    assert_eq!(selected.acknowledgement.history.undo_len, initial_history.undo_len + 1);
    let doubled = apply(&runtime, target).unwrap();
    assert_eq!(doubled.decision.implementation.to_string(), DOUBLE);
    assert_eq!(doubled.decision.output.value, 6.0);
    assert_eq!(doubled.acknowledgement.history.undo_len, initial_history.undo_len + 2);
    assert_eq!(
        doubled
            .events
            .events
            .iter()
            .filter(|event| matches!(&event.kind,
                UiEventKind::ParamChanged { param, new_value: ParamValue::Float(6.0), .. } if *param == value
            ))
            .count(),
        1
    );

    let cursor = runtime.read_model().current_cursor();
    let history = doubled.acknowledgement.history;
    let invalid = rejected(apply(&runtime, target), DiagnosticCode::Rejected);
    assert!(invalid.contains("value 12 is higher than max 10"), "{invalid}");
    let bad_suffix = runtime.apply_extension_decision(command(target), observe, |engine, node, _: &LevelOutput| {
        let target = uuid(engine, level_param(engine, node)?);
        Ok(vec![
            ExtensionParameterWrite {
                target,
                value: ParamValue::Float(7.0),
            },
            ExtensionParameterWrite {
                target,
                value: ParamValue::Float(8.0),
            },
        ])
    });
    assert!(rejected(bad_suffix, DiagnosticCode::Rejected).contains("fixture app policy rejects 8"));
    assert_eq!(runtime.read_model().current_cursor(), cursor);
    assert_eq!(
        runtime
            .capture_app(move |engine| (level::value(engine, value), engine.ui_history_state()))
            .unwrap(),
        (ParamValue::Float(6.0), history)
    );
    let undo = runtime.apply_ui_transaction(UiEditIntent::Undo, None).unwrap();
    assert!(undo.acknowledgement.success);
    assert_eq!(
        undo.acknowledgement.history,
        golden_core::ui_sync::UiHistoryState {
            can_redo: true,
            redo_len: 1,
            ..selected.acknowledgement.history
        }
    );
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(3.0)
    );

    let path = directory.path().join("level.json");
    let save = runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    assert_eq!(
        save.document_revision,
        undo.acknowledgement.history.current_history_state_id
    );
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<BehaviorNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec {
                current_path: Some(save.path),
                ..Default::default()
            },
            reason: "reopen Level fixture".into(),
            recover: false,
        })
        .unwrap();
    // The production transport is live, with no UI clients connected.
    let headless = apply(&runtime, target).unwrap();
    assert_eq!(headless.decision.requested.unwrap().to_string(), DOUBLE);
    assert_eq!(headless.decision.output.value, 6.0);
    assert_eq!(headless.acknowledgement.history.undo_len, 1);
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert_eq!(
        runtime
            .capture_app(move |engine| {
                let node = engine.node_id_by_uuid(target).unwrap();
                observe(engine, node).unwrap().1.value
            })
            .unwrap(),
        3.0
    );

    shutdown.request();
    worker.join().unwrap().unwrap();
}
