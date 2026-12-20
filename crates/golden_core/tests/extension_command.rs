#[path = "fixtures/extension_behavior_app.rs"]
mod fixture;

use std::{sync::mpsc, thread, time::Duration};

use fixture::{BehaviorNode, DOUBLE, apply, command, level, level_param, observe, uuid};
use golden_core::{
    app::{PROJECT_SETTINGS_DECL_ID, create_new_project_engine, load_sparse_project_file, prepare_engine_for_runtime},
    application::{
        ApplicationError, ExtensionDecisionReceipt, ExtensionParameterWrite, ProductionRuntime, ProjectReplacement,
        ProjectSaveRequest, UiClientLease,
    },
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, DiagnosticCode, ExtensionChange, PackageArtifact, PackageManifest,
        PackageStore,
    },
    node::{Node, NodeUuid},
    parameter::{ParamValue, ParameterEventBehaviour},
    transport::{UiServerConfig, UiServerShutdown, run_with_ui_server_config_and_ready},
    ui_sync::{UiEditIntent, UiEventKind, UiProjectFileSpec, UiSubscriptionScope},
};
use level::{IDENTITY, LevelInput, LevelOutput};
use serde_json::{Value, json};

const PACKAGE_DIGEST: &str = "48029c1b3d276c2d9037e081d4364d0d5985c7c28a7b61a4dfbcc503dabc4210";

fn stage_level(
    runtime: &ProductionRuntime<BehaviorNode>,
    version: &str,
    behavior: &[u8],
) -> golden_core::extensions::PackageSelection {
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
    runtime.extensions().stage(archive.archive_bytes().to_vec()).unwrap()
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

fn automation_apply(target: NodeUuid) -> UiEditIntent {
    UiEditIntent::InvokeAppOperation {
        namespace: "golden.extension-command".into(),
        operation: "invoke".into(),
        payload: serde_json::json!({ "id": "fixture.core:apply-level", "target": target }),
    }
}

#[test]
fn replay_preserves_each_command_and_history_transition_between_coalesced_edits() {
    let profile = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(profile.path());
    let selection = stage_level(
        &runtime,
        "1.0.0",
        include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js"),
    );
    runtime
        .extensions()
        .apply(ExtensionChange::Enable { selection })
        .unwrap();
    let (target, value, choice) = runtime
        .capture_app(|engine| {
            engine
                .nodes
                .iter()
                .find_map(|(id, node)| match node {
                    BehaviorNode::Level(level) => Some((uuid(engine, id), level.value_id(), level::choice_id(engine))),
                    _ => None,
                })
                .unwrap()
        })
        .unwrap();
    let edit = |intent| {
        let ack = runtime.apply_ui_transaction(intent, None).unwrap().acknowledgement;
        assert!(ack.success, "{ack:?}");
    };
    let set = |node, value| UiEditIntent::SetParam {
        node,
        value,
        behaviour: ParameterEventBehaviour::Coalesce,
    };
    edit(set(choice, ParamValue::Enum(DOUBLE.into())));
    let model = runtime.read_model();
    let start = model.current_snapshot().at;
    let replay = |cursor| {
        model
            .replay(Some(cursor), UiSubscriptionScope::WholeGraph)
            .events
            .into_iter()
            .filter_map(|event| match event.kind {
                UiEventKind::ParamChanged {
                    param,
                    old_value: ParamValue::Float(old),
                    new_value: ParamValue::Float(new),
                } if param == value => Some((old, new)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut expected = Vec::new();
    for (intent, transition) in [
        (set(value, ParamValue::Float(2.0)), (3.0, 2.0)),
        (automation_apply(target), (2.0, 4.0)),
        (UiEditIntent::Undo, (4.0, 2.0)),
        (UiEditIntent::Redo, (2.0, 4.0)),
        (UiEditIntent::Undo, (4.0, 2.0)),
        (UiEditIntent::Redo, (2.0, 4.0)),
        (set(value, ParamValue::Float(5.0)), (4.0, 5.0)),
    ] {
        let cursor = model.current_snapshot().at;
        edit(intent);
        assert_eq!(replay(cursor), [transition]);
        expected.push(transition);
        assert_eq!(replay(start), expected);
    }
}

#[test]
fn registered_level_command_checks_its_identity_and_target() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(directory.path());
    let registry = runtime.extension_registry();
    let command = registry.item_commands().next().unwrap();
    assert_eq!(command.id.to_string(), "fixture.core:apply-level");
    assert_eq!(command.contract, level::key());
    assert_eq!(command.target_node_type, "level");
    let target = runtime
        .capture_app(|engine| uuid(engine, level::choice_id(engine)))
        .unwrap();
    let before = runtime.history_state().unwrap();
    let rejected = runtime
        .apply_ui_transaction(automation_apply(target), None)
        .unwrap()
        .acknowledgement;
    assert!(!rejected.success);
    assert!(rejected.error_message.unwrap().contains("requires a level item"));
    let unknown = UiEditIntent::InvokeAppOperation {
        namespace: "golden.extension-command".into(),
        operation: "invoke".into(),
        payload: json!({"id": "studio.missing:command", "target": target}),
    };
    let rejected = runtime.apply_ui_transaction(unknown, None).unwrap().acknowledgement;
    assert!(!rejected.success);
    assert!(rejected.error_message.unwrap().contains("unavailable"));
    assert_eq!(runtime.history_state().unwrap(), before);
}

#[test]
fn project_provider_selector_preserves_the_requested_choice_and_ordinary_history() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(directory.path());
    let manager = runtime.extensions();
    let target = runtime
        .capture_app(|engine| {
            engine
                .nodes
                .iter()
                .find_map(|(id, node)| matches!(node, BehaviorNode::Level(_)).then(|| uuid(engine, id)))
                .unwrap()
        })
        .unwrap();
    let selection = stage_level(
        &runtime,
        "1.0.0",
        include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js"),
    );
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let before = manager.registry_report().unwrap();
    let choose =
        |report: &golden_core::extensions::ExtensionRegistryReport, requested: Option<&str>, expected: Option<&str>| {
            let intent: UiEditIntent = serde_json::from_value(json!({
                "kind": "setExtensionProjectChoice",
                "contract": level::key(),
                "project_generation": report.project_generation,
                "registry_epoch": report.status.epoch,
                "requested": requested,
                "expected": expected
            }))
            .unwrap();
            runtime.apply_ui_transaction(intent, None).unwrap().acknowledgement
        };
    assert_eq!(before.project_choices[0].choice.status, ChoiceStatus::Default);
    assert_eq!(
        before.project_choices[0].choice.effective.as_ref().unwrap().to_string(),
        IDENTITY
    );
    assert!(
        before.project_choices[0]
            .candidates
            .iter()
            .any(|key| key.to_string() == DOUBLE)
    );
    let before_history = runtime.history_state().unwrap();
    assert!(!choose(&before, Some("studio.missing:provider"), None).success);
    assert_eq!(runtime.history_state().unwrap(), before_history);
    assert!(choose(&before, Some(DOUBLE), None).success);
    assert!(!choose(&before, Some(IDENTITY), None).success);
    assert_eq!(apply(&runtime, target).unwrap().decision.output.value, 6.0);
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert_eq!(
        manager.registry_report().unwrap().project_choices[0].choice.status,
        ChoiceStatus::Default
    );
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Redo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    let selected = manager.registry_report().unwrap();
    assert_eq!(selected.project_choices[0].choice.status, ChoiceStatus::Selected);
    let authored = runtime.history_state().unwrap();
    manager
        .apply(ExtensionChange::Disable {
            package: selection.package,
        })
        .unwrap();
    assert_eq!(runtime.history_state().unwrap(), authored);
    let fallback = manager.registry_report().unwrap();
    let choice = &fallback.project_choices[0].choice;
    assert_eq!(choice.requested.as_ref().unwrap().to_string(), DOUBLE);
    assert_eq!(choice.effective.as_ref().unwrap().to_string(), IDENTITY);
    assert_eq!(choice.status, ChoiceStatus::Fallback);
    assert!(!choose(&selected, None, Some(DOUBLE)).success);
    assert!(!choose(&fallback, Some(DOUBLE), Some(DOUBLE)).success);
    assert_eq!(apply(&runtime, target).unwrap().decision.status, ChoiceStatus::Fallback);
    assert!(choose(&fallback, None, Some(DOUBLE)).success);
    assert_eq!(
        manager.registry_report().unwrap().project_choices[0].choice.status,
        ChoiceStatus::Default
    );
}

#[test]
fn project_script_receives_the_level_command_result_without_a_view() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(directory.path());
    let (target, driver) = runtime
        .capture_app(|engine| {
            let target = engine
                .nodes
                .iter()
                .find_map(|(id, node)| match node {
                    BehaviorNode::Level(_) => Some(uuid(engine, id)),
                    _ => None,
                })
                .unwrap();
            let driver = engine
                .nodes
                .iter()
                .find_map(|(id, node)| (node.node_data().meta.decl_id.0 == fixture::LEVEL_DRIVER).then_some(id))
                .unwrap();
            (target, driver)
        })
        .unwrap();
    let baseline = runtime.history_state().unwrap();
    let receipt = runtime
        .apply_ui_transaction(
            UiEditIntent::SendNodeEvent {
                node: driver,
                topic: "fixture-level-apply".into(),
                payload: json!({"callback":"applyLevel","args":["identity",target]}),
            },
            None,
        )
        .unwrap();
    assert!(receipt.acknowledgement.success);
    let find_reply = |events: &[golden_core::ui_sync::UiEventDto]| -> Option<Value> {
        events.iter().find_map(|event| match &event.kind {
            UiEventKind::Custom {
                topic, origin, payload, ..
            } if topic == fixture::LEVEL_REPLY && *origin == Some(driver) => Some((**payload).clone()),
            _ => None,
        })
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut reply = find_reply(&receipt.events.events);
    while reply.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "script never received the Level reply"
        );
        reply = find_reply(&runtime.run_tick(Duration::from_millis(10)).unwrap().events.events);
    }
    assert_eq!(
        reply.unwrap(),
        json!({
            "request_id":"identity", "status":"applied",
            "value":{"implementation":IDENTITY,"requested":null,"status":"default","output":{"value":3}}
        })
    );
    assert_eq!(runtime.history_state().unwrap(), baseline);
}

#[test]
fn ordinary_automation_intent_uses_the_off_actor_level_command() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(directory.path());
    let target = runtime
        .capture_app(|engine| {
            engine
                .nodes
                .iter()
                .find_map(|(id, node)| match node {
                    BehaviorNode::Level(_) => Some(uuid(engine, id)),
                    _ => None,
                })
                .unwrap()
        })
        .unwrap();
    let history = runtime.read_model().current_snapshot().history.clone();
    let receipt = runtime.apply_ui_transaction(automation_apply(target), None).unwrap();
    assert!(receipt.acknowledgement.success, "{:?}", receipt.acknowledgement);
    assert_eq!(
        receipt.acknowledgement.result.unwrap().value,
        serde_json::json!({
            "implementation": IDENTITY, "requested": null, "status": "default", "output": { "value": 3.0 }
        })
    );
    assert_eq!(receipt.acknowledgement.history, history);
    assert!(receipt.events.events.is_empty());

    let client = UiClientLease::new(Some("fixture-automation"));
    let generation = runtime.current_project_generation().get();
    let stale = runtime
        .submit_ui_client_transaction_batch(vec![automation_apply(target)], &client, Some(generation + 1), true)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        stale.transactions[0].acknowledgement.error_code.as_deref(),
        Some("stale_project")
    );
    client.close();
    let closed = runtime
        .submit_ui_client_transaction_batch(vec![automation_apply(target)], &client, Some(generation), true)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        closed.transactions[0].acknowledgement.error_code.as_deref(),
        Some("cancelled")
    );
    let before = runtime.read_model().current_cursor();
    assert!(
        runtime
            .apply_ui_transaction_batch(vec![UiEditIntent::Undo, automation_apply(target)], None, true)
            .is_err()
    );
    assert_eq!(runtime.read_model().current_cursor(), before);
}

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

#[cfg(feature = "wasm-extensions")]
#[test]
fn wasm_proposals_follow_ordinary_command_schema_history_and_recovery() {
    let profile = tempfile::tempdir().unwrap();
    let runtime = start_fixture_runtime(profile.path());
    let manager = runtime.extensions();
    let stage = |version: &str, module: Vec<u8>| {
        let manifest = serde_json::from_value(json!({
            "format": "golden.package/1", "sdkAbi": 1, "id": "studio.levels",
            "name": "Wasm Levels", "version": version,
            "requires": [{"id":"fixture.level.transform","major":1,"minMinor":0}],
            "contributes": [{
                "id":"double", "contract":"fixture.level.transform", "major":1,
                "kind":"provide", "execution":"wasm", "wasm":"worker.wasm"
            }]
        }))
        .unwrap();
        let archive = PackageArtifact::pack(
            manifest,
            [("worker.wasm".parse().unwrap(), module)].into(),
            ArchiveLimits::default(),
        )
        .unwrap();
        manager.stage(archive.archive_bytes().to_vec()).unwrap()
    };
    let module = wat::parse_str(
        r#"(module
        (memory (export "memory") 1)
        (data (i32.const 128) "{\22value\22:6}")
        (data (i32.const 160) "{\22value\22:\22bad\22}")
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64)
            i32.const 9 i32.load8_u i32.const 51 i32.eq if unreachable end
            i32.const 9 i32.load8_u i32.const 52 i32.eq
            if (result i64) i64.const 687194767375 else i64.const 549755813899 end))"#,
    )
    .unwrap();
    let active = manager
        .apply(ExtensionChange::Enable {
            selection: stage("1.0.0", module),
        })
        .unwrap();
    let rejected = manager
        .apply(ExtensionChange::Update {
            selection: stage("1.1.0", b"invalid Wasm".to_vec()),
        })
        .unwrap_err();
    assert_eq!(rejected.code, DiagnosticCode::InvalidPackage);
    assert_eq!(rejected.declaration.as_deref(), Some("double"));
    let current = manager.registry_report().unwrap().status;
    assert_eq!(current.epoch, active.epoch);
    assert_eq!(current.active, active.active);
    let (target, choice, value_id) = runtime
        .capture_app(|engine| {
            let id = engine
                .nodes
                .iter()
                .find(|(_, node)| matches!(node, BehaviorNode::Level(_)))
                .unwrap()
                .0;
            (
                uuid(engine, id),
                level::choice_id(engine),
                level_param(engine, id).unwrap(),
            )
        })
        .unwrap();
    let set = |node, value| {
        assert!(
            runtime
                .apply_ui_transaction(
                    UiEditIntent::SetParam {
                        node,
                        value,
                        behaviour: ParameterEventBehaviour::Append
                    },
                    None
                )
                .unwrap()
                .acknowledgement
                .success
        );
    };
    let value = || {
        runtime
            .capture_app(move |engine| {
                observe(engine, engine.node_id_by_uuid(target).unwrap())
                    .unwrap()
                    .1
                    .value
            })
            .unwrap()
    };
    set(choice, ParamValue::Enum(DOUBLE.into()));
    let invoke = || {
        runtime
            .apply_ui_transaction(automation_apply(target), None)
            .unwrap()
            .acknowledgement
    };
    for (level, error) in [(3.0, "guest trapped"), (4.0, "declared type")] {
        set(value_id, ParamValue::Float(level));
        let before = runtime.history_state().unwrap();
        let receipt = invoke();
        assert!(!receipt.success);
        assert!(
            receipt
                .error_message
                .as_ref()
                .is_some_and(|message| message.contains(error)),
            "{:?}",
            receipt.error_message
        );
        assert_eq!(runtime.history_state().unwrap(), before);
        assert_eq!(value(), level);
    }

    set(value_id, ParamValue::Float(5.0));
    let receipt = invoke();
    assert!(receipt.success, "{:?}", receipt.error_message);
    assert_eq!(value(), 6.0);
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert_eq!(value(), 5.0);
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
    let stage = |version, behavior| stage_level(&runtime, version, behavior);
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
