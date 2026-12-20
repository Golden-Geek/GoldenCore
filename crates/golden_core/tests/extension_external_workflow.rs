#[path = "fixtures/extension_behavior_app.rs"]
#[allow(dead_code)]
mod fixture;

use std::{
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use fixture::{BehaviorNode, level};
use golden_core::{
    app::{create_new_project_engine, prepare_engine_for_runtime},
    application::{ProductionRuntime, ProjectReplacement},
    extensions::{
        ArchiveLimits, ChoiceRequest, ExtensionChange, PackageStore, PermissionKind, PermissionScope, SdkExport,
        describe_host,
    },
    node::{DeclId, NodeUuid},
    parameter::{ParamValue, ParameterEventBehaviour},
    ui_sync::{UiEditIntent, UiProjectFileSpec},
};
use serde_json::{Value, json};

fn evidence() -> PathBuf {
    std::env::var_os("GOLDEN_EXTERNAL_WORKFLOW")
        .expect("supply the external evidence directory")
        .into()
}

#[test]
#[ignore = "requires an external author workspace"]
fn export_level_sdk() {
    let host = describe_host::<BehaviorNode>().unwrap();
    SdkExport::host(&host)
        .unwrap()
        .write_to(&evidence().join("level-sdk"))
        .unwrap();
}

#[test]
#[ignore = "requires the externally authored cue archives"]
fn independently_packed_workflow() {
    let root = evidence();
    let traces = [exercise(&root, "profile-first"), exercise(&root, "profile-second")];
    assert_eq!(
        traces[0], traces[1],
        "same operations on fresh profiles must have the same normalized trace"
    );
    std::fs::write(root.join("workflow.json"), serde_json::to_vec_pretty(&traces).unwrap()).unwrap();
}

fn exercise(root: &std::path::Path, profile: &str) -> Vec<Value> {
    let mut engine = create_new_project_engine::<BehaviorNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    engine.set_ui_event_log_capacity(16);
    let runtime = ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(root.join(profile), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let consumer = manager.stage_file(&root.join("set-117.golden-extension")).unwrap();
    let publisher = manager.stage_file(&root.join("set-041.golden-extension")).unwrap();
    let enable = |selection| manager.apply(ExtensionChange::Enable { selection }).unwrap();
    enable(consumer.clone());
    assert!(
        !runtime
            .extension_registry()
            .item_commands()
            .any(|command| { command.id.to_string() == "studio.cue-controller:advance" })
    );
    manager
        .apply(ExtensionChange::Disable {
            package: consumer.package.clone(),
        })
        .unwrap();
    manager
        .approve_activation(
            &consumer,
            manager.status().epoch,
            &[
                PermissionScope {
                    kind: PermissionKind::Service,
                    scope: "cue-read".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::Service,
                    scope: "controller-read".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::ProjectRead,
                    scope: "levels".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::ProjectObserve,
                    scope: "levels".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::Command,
                    scope: "advance".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::ProjectRead,
                    scope: "advance".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::ProjectWrite,
                    scope: "advance".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::ProjectRead,
                    scope: "cue-state".parse().unwrap(),
                },
                PermissionScope {
                    kind: PermissionKind::ProjectObserve,
                    scope: "cue-state".parse().unwrap(),
                },
            ]
            .into(),
        )
        .unwrap();
    enable(consumer.clone());

    let (target_node, target, choice, value) = runtime
        .capture_app(|engine| {
            let target = engine
                .nodes
                .iter()
                .find_map(|(id, node)| matches!(node, BehaviorNode::Level(_)).then_some(id))
                .unwrap();
            (
                target,
                fixture::uuid(engine, target),
                level::choice_id(engine),
                fixture::level_param(engine, target).unwrap(),
            )
        })
        .unwrap();
    let ack = runtime
        .apply_ui_transaction(
            UiEditIntent::SetParam {
                node: choice,
                value: ParamValue::Enum(format!("{}:cue-level", consumer.package)),
                behaviour: ParameterEventBehaviour::Append,
            },
            None,
        )
        .unwrap()
        .acknowledgement;
    assert!(ack.success, "{ack:?}");

    let owner = || runtime.extension_registry().lease(&consumer.package).unwrap();
    let custom_point = "studio.cue-bank.accent@1".parse().unwrap();
    let state_service = "studio.cue-controller.state@1".parse().unwrap();
    let check = "check".parse().unwrap();
    let read_status = |name: &str| {
        let handle = runtime
            .resolve_published_service_method(&owner(), &state_service, &check)
            .unwrap()
            .unwrap();
        runtime
            .invoke_published_service_method(&handle, &serde_json::to_vec(name).unwrap())
            .unwrap()
    };
    let wait_status = |available| {
        let expected = json!({"observed": available, "found": available, "accent": if available { 3 } else { 0 }, "diagnostic": ""});
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let actual = read_status("opening");
            if actual == expected {
                return actual;
            }
            assert!(Instant::now() < deadline, "expected {expected}, got {actual}");
            thread::sleep(Duration::from_millis(10));
        }
    };

    let command = runtime
        .extension_registry()
        .item_commands()
        .find(|command| command.id.to_string() == "fixture.core:apply-level")
        .unwrap()
        .id
        .clone();
    let dispatch = || {
        runtime
            .apply_ui_transaction(
                UiEditIntent::InvokeAppOperation {
                    namespace: "golden.extension-command".into(),
                    operation: "invoke".into(),
                    payload: json!({"id": command, "target": target}),
                },
                None,
            )
            .unwrap()
            .acknowledgement
    };
    let observe = || {
        runtime
            .open_extension_observation(
                &owner(),
                "levels".parse().unwrap(),
                target,
                vec![DeclId("value".into())],
            )
            .unwrap()
    };
    let apply = |expected| {
        let (mut observation, snapshot) = observe();
        assert_eq!(snapshot.values[&DeclId("value".into())], ParamValue::Float(3.0));
        let before = runtime.read_model().current_snapshot().history.undo_len;
        let reply = dispatch();
        assert!(reply.success, "{reply:?}");
        assert_eq!(reply.history.undo_len, before + 1);
        let reply = reply.result.unwrap().value;
        assert_eq!(reply["implementation"], format!("{}:cue-level", consumer.package));
        assert_eq!(reply["output"], json!({"value": expected}));

        let event = |observation: &mut _| {
            let page = runtime.poll_extension_observation(observation).unwrap();
            assert!(!page.has_more);
            let [change] = page.changes.as_slice() else {
                panic!("expected one committed value event");
            };
            assert_eq!(change.field, DeclId("value".into()));
            json!([change.old_value, change.new_value])
        };
        let commit = event(&mut observation);
        assert_eq!(commit, json!([{"Float": 3.0}, {"Float": expected}]));
        let undo = runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement;
        assert!(undo.success, "{undo:?}");
        assert_eq!(undo.history.undo_len, before);
        let undone = event(&mut observation);
        assert_eq!(undone, json!([{"Float": expected}, {"Float": 3.0}]));
        json!({"command": command, "target": "Level.value", "decision": reply, "events": [commit, undone], "undoDelta": 1})
    };

    let mut trace = vec![wait_status(false)];
    let check_error = |name, expected| {
        let status = read_status(name);
        assert_eq!(status["diagnostic"], expected);
        json!({"guestCall": name, "status": status})
    };
    trace.push(check_error("missing", "unavailable"));
    assert!(
        runtime
            .resolve_published_decision(&owner(), &custom_point)
            .unwrap()
            .is_none()
    );
    trace.push(apply(4.0));

    enable(publisher.clone());
    trace.push(wait_status(true));
    trace.push(check_error("cycle", "cycle"));
    trace.push(check_error("unknown", "unavailable"));
    trace.push(check_error("invalid", "invalid_payload"));
    let exact = read_status("exact");
    assert_eq!(
        exact,
        json!({"observed": true, "found": true, "accent": 4, "diagnostic": ""})
    );
    trace.push(json!({"guestCall": "exact", "status": exact}));
    let handle = runtime
        .resolve_published_decision(&owner(), &custom_point)
        .unwrap()
        .unwrap();
    let selected = format!("{}:emphasis", consumer.package).parse().unwrap();
    let point_description = runtime.inspect_published_decision(&handle).unwrap();
    assert!(point_description.candidates.contains(&selected));
    let invoke = |choice| {
        runtime
            .invoke_published_decision(&handle, choice, br#"{"level":3}"#)
            .unwrap()
    };
    let default = invoke(ChoiceRequest::Selected(None));
    let override_ = invoke(ChoiceRequest::Keyed(&selected));
    assert_eq!(default.output, json!({"level": 3}));
    assert_eq!(override_.output, json!({"level": 6}));
    trace.push(json!({"point": custom_point, "default": default.output, "selected": override_.output}));
    trace.push(apply(7.0));

    let ack = runtime
        .apply_ui_transaction(
            UiEditIntent::SetParam {
                node: value,
                value: ParamValue::Float(4.0),
                behaviour: ParameterEventBehaviour::Append,
            },
            None,
        )
        .unwrap()
        .acknowledgement;
    assert!(ack.success, "{ack:?}");
    let (mut observation, _) = observe();
    let rejected = dispatch();
    assert!(!rejected.success, "{rejected:?}");
    assert!(
        rejected
            .error_message
            .as_deref()
            .unwrap()
            .contains("fixture app policy rejects 8")
    );
    assert_eq!(rejected.history, ack.history);
    assert!(
        runtime
            .poll_extension_observation(&mut observation)
            .unwrap()
            .changes
            .is_empty()
    );
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(4.0)
    );
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    trace.push(json!({"rejected": rejected.error_code, "value": 4, "events": 0, "undoDelta": 0}));

    let before = runtime.read_model().current_snapshot().history.clone();
    manager
        .apply(ExtensionChange::Disable {
            package: publisher.package.clone(),
        })
        .unwrap();
    assert_eq!(runtime.read_model().current_snapshot().history, before);
    assert!(runtime.inspect_published_decision(&handle).is_err());
    assert!(
        runtime
            .resolve_published_decision(&owner(), &custom_point)
            .unwrap()
            .is_none()
    );
    trace.push(wait_status(false));
    trace.push(check_error("missing", "unavailable"));
    trace.push(apply(4.0));

    enable(publisher);
    trace.push(wait_status(true));
    trace.push(apply(7.0));

    let observe_method = "observe".parse().unwrap();
    let guest_observation = |op, target: NodeUuid, field, scope| {
        let method = runtime
            .resolve_published_service_method(&owner(), &state_service, &observe_method)
            .unwrap()
            .unwrap();
        let input = serde_json::to_vec(&json!({"op": op, "target": target, "field": field, "scope": scope})).unwrap();
        runtime.invoke_published_service_method(&method, &input).unwrap()
    };
    let guest = |op| guest_observation(op, target, "value", "levels");
    let wrong_target = runtime
        .capture_app(move |engine| fixture::uuid(engine, choice))
        .unwrap();
    for (field, item) in [("private", target), ("value", wrong_target)] {
        assert_eq!(
            guest_observation("open", item, field, "levels")["diagnostic"],
            "permission_denied"
        );
    }
    let first = guest("open");
    assert_eq!(first, json!({"value": 3, "changes": [], "diagnostic": ""}));
    let set = |node, value| {
        let acknowledgement = runtime
            .apply_ui_transaction(
                UiEditIntent::SetParam {
                    node,
                    value,
                    behaviour: ParameterEventBehaviour::Append,
                },
                None,
            )
            .unwrap()
            .acknowledgement;
        assert!(acknowledgement.success, "{acknowledgement:?}");
    };
    let undo = || {
        let acknowledgement = runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement;
        assert!(acknowledgement.success, "{acknowledgement:?}");
    };
    set(choice, ParamValue::Enum(level::DOUBLE.into()));
    assert_eq!(guest("poll")["changes"], json!([]));
    undo();
    let reply = dispatch();
    assert!(reply.success, "{reply:?}");
    assert_eq!(guest("abandon")["diagnostic"], "");
    let committed = guest("poll");
    assert_eq!(committed["changes"], json!([{"field": "value", "from": 3, "to": 7}]));
    undo();
    let undone = guest("poll");
    assert_eq!(undone["changes"], json!([{"field": "value", "from": 7, "to": 3}]));
    assert_eq!(guest("concurrent")["diagnostic"], "busy");
    set(value, ParamValue::Float(4.0));
    assert_eq!(
        guest("poll")["changes"],
        json!([{"field": "value", "from": 3, "to": 4}])
    );
    let failed = dispatch();
    assert!(!failed.success, "{failed:?}");
    let rejected = guest("poll");
    assert_eq!(rejected["changes"], json!([]));
    undo();
    assert_eq!(
        guest("poll")["changes"],
        json!([{"field": "value", "from": 4, "to": 3}])
    );
    for edit in 0..24 {
        set(value, ParamValue::Float(if edit % 2 == 0 { 5.0 } else { 6.0 }));
    }
    let gap = guest("poll");
    assert_eq!(gap["diagnostic"], "revision_conflict");
    let resnapshot = guest("resnapshot");
    assert_eq!(resnapshot["value"], 6);
    set(value, ParamValue::Float(5.0));
    let recovered = guest("poll");
    assert_eq!(recovered["changes"], json!([{"field": "value", "from": 6, "to": 5}]));
    assert_eq!(guest("dispose")["diagnostic"], "");
    assert_eq!(guest("poll")["diagnostic"], "disposed");

    assert_eq!(guest("open")["value"], 5);
    let remove = runtime
        .apply_ui_transaction(UiEditIntent::RemoveNode { node: target_node }, None)
        .unwrap();
    assert!(remove.acknowledgement.success, "{:?}", remove.acknowledgement);
    undo();
    let detached = guest("resnapshot");
    assert_eq!(detached["diagnostic"], "stale_target");
    assert_eq!(guest("open")["value"], 5);
    runtime
        .replace_project(ProjectReplacement {
            engine: create_new_project_engine::<BehaviorNode>().unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "external workflow observation".into(),
            recover: false,
        })
        .unwrap();
    let replaced = guest("poll");
    assert_eq!(replaced["diagnostic"], "stale_project");
    let new_target = runtime
        .capture_app(|engine| {
            engine
                .nodes
                .iter()
                .find_map(|(id, node)| matches!(node, BehaviorNode::Level(_)).then(|| fixture::uuid(engine, id)))
                .unwrap()
        })
        .unwrap();
    assert_eq!(guest_observation("open", new_target, "value", "levels")["value"], 3);
    manager
        .revoke_grant(
            &consumer,
            &PermissionScope {
                kind: PermissionKind::ProjectObserve,
                scope: "levels".parse().unwrap(),
            },
        )
        .unwrap();
    let revoked = guest_observation("open", new_target, "value", "levels");
    assert_eq!(revoked["diagnostic"], "permission_denied");
    trace.push(json!({
        "guestObservation": "Level.value",
        "snapshot": first, "commit": committed, "undo": undone, "gap": gap,
        "resnapshot": resnapshot, "recovery": recovered, "detach": detached, "replacement": replaced,
        "rejected": rejected, "revoked": revoked,
    }));

    wait_status(true);
    let item_type = "studio.cue-controller:cue-state";
    let root_node = runtime.capture_app(|engine| engine.root).unwrap();
    let create = runtime
        .apply_ui_transaction(
            UiEditIntent::CreateUserItem {
                parent: root_node,
                node_type: format!("blueprint::extensions::authored::{item_type}"),
                label: None,
                initial_params: Vec::new(),
            },
            None,
        )
        .unwrap()
        .acknowledgement;
    assert!(create.success, "{create:?}");
    let authored = runtime
        .read_model()
        .current_snapshot()
        .nodes
        .iter()
        .find(|node| node.authored_type.as_deref() == Some(item_type))
        .unwrap()
        .uuid;
    let watch = |op| guest_observation(op, authored, "value", "cue-state");
    assert_eq!(watch("open")["value"], 3);
    let command_id = "studio.cue-controller:advance";
    let command = |target| {
        runtime
            .apply_ui_transaction(
                UiEditIntent::InvokeAppOperation {
                    namespace: "golden.extension-command".into(),
                    operation: "invoke".into(),
                    payload: json!({"id": command_id, "target": target}),
                },
                None,
            )
            .unwrap()
            .acknowledgement
    };
    let before = runtime.read_model().current_snapshot().history.undo_len;
    let wrong = command(new_target);
    assert!(!wrong.success, "{wrong:?}");
    let first = command(authored);
    assert!(first.success, "{first:?}");
    assert_eq!(first.history.undo_len, before + 1);
    let output = first.result.unwrap().value;
    assert_eq!(
        output["output"],
        json!({"value": {"Float": 7.0}, "witness": {"Float": 1.0}})
    );
    let committed = watch("poll");
    assert_eq!(committed["changes"], json!([{"field": "value", "from": 3, "to": 7}]));
    let failed = command(authored);
    assert!(!failed.success, "{failed:?}");
    assert_eq!(failed.history.undo_len, before + 1);
    let rejected = watch("poll");
    assert_eq!(rejected["changes"], json!([]));
    assert_eq!(watch("resnapshot")["value"], 7);
    undo();
    let undone = watch("poll");
    assert_eq!(undone["changes"], json!([{"field": "value", "from": 7, "to": 3}]));
    trace.push(
        json!({"packageCommand": command_id, "decision": output, "commit": committed, "undo": undone,
        "invalidTarget": wrong.error_code, "invalidWrite": failed.error_code, "rejected": rejected, "historyDelta": 1}),
    );
    trace
}
