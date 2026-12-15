#[path = "fixtures/extension_level.rs"]
#[allow(dead_code)]
mod level;

use std::{sync::mpsc, thread, time::Duration};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine, load_sparse_project_file},
    application::{
        ApplicationError, ExtensionDecisionCommand, ExtensionDecisionReceipt, ExtensionParameterWrite,
        ProductionRuntime, ProjectReplacement, ProjectSaveRequest,
    },
    engine::Engine,
    extensions::{
        ArchiveLimits, ChoiceStatus, ContractResult, DiagnosticCode, ExecutionClass, ExtensionBuilder, ExtensionChange,
        PackageArtifact, QualifiedId,
    },
    node::{Node, NodeId, NodeUuid},
    parameter::{ParamValue, ParameterEventBehaviour},
    transport::{UiServerConfig, UiServerShutdown, run_with_ui_server_config_and_ready},
    ui_sync::{UiEditIntent, UiEventKind, UiProjectFileSpec},
};
use level::{IDENTITY, Level, LevelInput, LevelOutput};

const DOUBLE: &str = "studio.levels:double";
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
        level::register_level_decision(builder, ExecutionClass::Rust, false, false)
    }

    fn project_settings_tree() -> Option<golden_core::edit::NodeTree> {
        Some(level::settings_tree(false))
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
