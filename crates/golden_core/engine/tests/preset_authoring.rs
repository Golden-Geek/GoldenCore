use std::{any::Any, time::Duration};

use golden_engine::{
    app::{
        ProjectLifecycle, configure_loaded_engine, create_new_project_engine, from_sparse_project_json,
        prepare_engine_for_runtime, to_sparse_project_json_pretty,
    },
    application::{apply_project_intent, service_script_app_operations},
    define_node_enum,
    edit::Edit,
    engine::Engine,
    events::{CustomEvent, EventKind},
    node::{EventSubscription, Folder, Node, NodeData, NodeId, NodeUuid},
    parameter::{NodeReference, ParamValue, Parameter, ParameterChangeCheck, ParameterEventBehaviour},
    presets::{PRESET_COMMAND_RESULT_TOPIC, PRESET_COMMAND_TYPE, PRESET_MANAGER_TYPE, PRESET_TYPE},
    process_ctx::ProcessCtx,
    script::{ScriptNode, ScriptNodeConfig, ScriptSource},
    ui_sync::{UiAck, UiEditIntent},
};
use golden_protocol::PRESET_OPERATION_NAMESPACE;
use serde_json::{Value, json};

define_node_enum!(
    enum AuthoringNode {
        CommandWitness(CommandWitness),
    }
);

struct CommandWitness {
    data: NodeData,
    replies: Vec<Value>,
}

impl Node for CommandWitness {
    fn node_data(&self) -> &NodeData {
        &self.data
    }
    fn node_data_mut(&mut self) -> &mut NodeData {
        &mut self.data
    }
    fn get_type(&self) -> &str {
        "command_witness"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn on_custom_event(&mut self, _: &mut ProcessCtx, event: CustomEvent) {
        if event.topic == PRESET_COMMAND_RESULT_TOPIC {
            self.replies.push(event.payload["args"][0].clone());
        }
    }
}

impl ProjectLifecycle for AuthoringNode {
    fn presets_enabled() -> bool {
        true
    }
}

fn operation(engine: &mut Engine<AuthoringNode>, name: &str, payload: Value) -> UiAck {
    apply_project_intent(
        engine,
        UiEditIntent::InvokeAppOperation {
            namespace: PRESET_OPERATION_NAMESPACE.into(),
            operation: name.into(),
            payload,
        },
    )
}

fn result(ack: UiAck) -> Value {
    assert!(ack.success, "{ack:?}");
    ack.result.unwrap().value
}

fn edit(engine: &mut Engine<AuthoringNode>, payload: Value) -> Value {
    result(operation(engine, "edit", payload))
}

fn query(engine: &mut Engine<AuthoringNode>, payload: Value) -> Value {
    result(operation(engine, "inspect", payload))
}

fn by_label(engine: &Engine<AuthoringNode>, parent: NodeId, label: &str) -> NodeId {
    let mut next = engine.nodes.get(parent).unwrap().node_data().first_child;
    while let Some(id) = next {
        let data = engine.nodes.get(id).unwrap().node_data();
        if data.meta.label == label {
            return id;
        }
        next = data.next_sibling;
    }
    panic!("missing child {label}");
}

fn parameter(engine: &mut Engine<AuthoringNode>, label: &str, value: ParamValue) -> NodeUuid {
    let parameter = Parameter::new(label, value, ParameterChangeCheck::ValueChange);
    let identity = parameter.node_data().meta.uuid;
    engine.add_node(parameter.into(), Some(engine.root));
    engine.apply_edits().unwrap();
    identity
}

fn value(engine: &Engine<AuthoringNode>, identity: NodeUuid) -> ParamValue {
    let id = engine.node_id_by_uuid(identity).unwrap();
    engine.nodes.get(id).unwrap().engine_param_snapshot().unwrap().value
}

fn set(engine: &mut Engine<AuthoringNode>, node: NodeId, value: ParamValue) {
    let ack = apply_project_intent(
        engine,
        UiEditIntent::SetParam {
            node,
            value,
            behaviour: ParameterEventBehaviour::Append,
        },
    );
    assert!(ack.success, "{ack:?}");
}

#[test]
fn preset_authoring_is_available_through_the_project_intent_path() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let manager = by_label(&engine, engine.root, "Preset Manager");
    assert_eq!(engine.nodes.get(manager).unwrap().get_type(), PRESET_MANAGER_TYPE);
    assert_eq!(engine.undo_len(), 0);

    let level = parameter(&mut engine, "Level", ParamValue::Float(1.0));
    let trigger = parameter(&mut engine, "Ignite", ParamValue::Trigger());
    let before = engine.undo_len();
    let added = edit(
        &mut engine,
        json!({"kind":"addMember","source":level,"destination":{"kind":"newGroup","label":"Show"}}),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let member: NodeUuid = serde_json::from_value(added["membership"]["member"].clone()).unwrap();
    assert_eq!(engine.undo_len(), before + 1);
    let history = engine.ui_history_state();
    let rejected = operation(
        &mut engine,
        "edit",
        json!({"kind":"addMember","source":trigger,"destination":{"kind":"newGroup","label":"Invalid"}}),
    );
    assert!(!rejected.success);
    assert_eq!(rejected.history, history);
    assert_eq!(
        query(&mut engine, json!({"kind":"forSource","source":level})),
        json!({"kind":"forSource","eligible":true,"memberships":[{"group":group,"member":member}]})
    );
    assert_eq!(
        edit(
            &mut engine,
            json!({"kind":"addMember","source":level,"destination":{"kind":"existingGroup","group":group}})
        ),
        added
    );
    assert_eq!(engine.ui_history_state(), history);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert!(engine.node_id_by_uuid(group).is_none());
    assert!(engine.node_id_by_uuid(member).is_none());
    assert!(apply_project_intent(&mut engine, UiEditIntent::Redo).success);
    let group_id = engine.node_id_by_uuid(group).unwrap();
    let parent = by_label(&engine, group_id, "Presets");
    let ack = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent,
            node_type: PRESET_TYPE.into(),
            label: Some("Scene".into()),
            initial_params: vec![],
        },
    );
    assert!(ack.success, "{ack:?}");
    let preset = engine
        .nodes
        .get(by_label(&engine, parent, "Scene"))
        .unwrap()
        .node_data()
        .meta
        .uuid;
    let history = engine.ui_history_state();
    let empty = query(
        &mut engine,
        json!({"kind":"preset","preset":preset,"after":null,"limit":1}),
    );
    assert_eq!(empty["localCount"], 0);
    assert_eq!(
        query(
            &mut engine,
            json!({"kind":"slots","preset":preset,"member":member,"offset":0,"limit":10})
        )["rows"][0]["target"]["node"],
        json!(level)
    );
    assert_eq!(engine.ui_history_state(), history);
    assert!(
        !operation(
            &mut engine,
            "edit",
            json!({"kind":"capture","preset":preset,"mode":{"kind":"update"}})
        )
        .success
    );
    let captured = edit(
        &mut engine,
        json!({"kind":"capture","preset":preset,"mode":{"kind":"manualSelection","members":[],"slots":[{"member":member,"target":{"node":level,"aspect":null}}]}}),
    );
    assert_eq!(captured["written"], 1);
    let inspected = query(
        &mut engine,
        json!({"kind":"preset","preset":preset,"after":null,"limit":1}),
    );
    assert_eq!(inspected["rows"][0]["value"], json!(ParamValue::Float(1.0)));
    assert_eq!(inspected["rows"][0]["origin"]["member"], json!(member));
    assert_eq!(inspected["localCount"], 1);
    assert!(inspected["next"].is_null());

    let transition = by_label(&engine, group_id, "Transition");
    let duration = by_label(&engine, transition, "Duration");
    let level_id = engine.node_id_by_uuid(level).unwrap();
    set(&mut engine, duration, ParamValue::Float(1.0));
    set(&mut engine, level_id, ParamValue::Float(0.0));
    let recalled = edit(
        &mut engine,
        json!({"kind":"recall","preset":preset,"mode":"timed","scope":{"kind":"member","member":member}}),
    );
    assert_eq!(recalled["parameters"], 1);
    assert_eq!(value(&engine, level), ParamValue::Float(0.0));
    engine.run_tick(Duration::from_millis(500)).unwrap();
    let progress = query(&mut engine, json!({"kind":"progress","preset":preset}));
    assert_eq!(progress["elapsedFraction"], 0.5);
    assert_eq!(value(&engine, level), ParamValue::Float(0.5));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(value(&engine, level), ParamValue::Float(0.0));
    assert!(query(&mut engine, json!({"kind":"progress","preset":preset}))["elapsedFraction"].is_null());

    let other = parameter(&mut engine, "Other", ParamValue::Float(8.0));
    edit(
        &mut engine,
        json!({"kind":"addMember","source":other,"destination":{"kind":"existingGroup","group":group}}),
    );
    edit(
        &mut engine,
        json!({"kind":"capture","preset":preset,"mode":{"kind":"includeAll"}}),
    );
    let other_id = engine.node_id_by_uuid(other).unwrap();
    set(&mut engine, other_id, ParamValue::Float(9.0));
    set(&mut engine, level_id, ParamValue::Float(0.25));
    let updated = edit(
        &mut engine,
        json!({"kind":"capture","preset":preset,"mode":{"kind":"updateMember","member":member}}),
    );
    assert_eq!(updated["written"], 1);
    assert_eq!(updated["localCount"], 2);
    let inspected = query(
        &mut engine,
        json!({"kind":"preset","preset":preset,"after":null,"limit":2}),
    );
    let rows = inspected["rows"].as_array().unwrap();
    for (id, expected) in [(level, 0.25), (other, 8.0)] {
        let row = rows.iter().find(|row| row["target"]["node"] == json!(id)).unwrap();
        assert_eq!(row["value"], json!(ParamValue::Float(expected)));
    }
}

#[test]
fn legacy_projects_get_one_manager_and_scripts_use_the_same_query() {
    let mut engine = Engine::<AuthoringNode>::new(Folder::new("Root").into());
    configure_loaded_engine(&mut engine).unwrap();
    configure_loaded_engine(&mut engine).unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    assert_eq!(engine.nodes.len(), 2);
    let manager = by_label(&engine, engine.root, "Preset Manager");
    let manager_uuid = engine.nodes.get(manager).unwrap().node_data().meta.uuid;
    let json = to_sparse_project_json_pretty(&engine).unwrap();
    let mut engine = from_sparse_project_json::<AuthoringNode>(&json).unwrap();
    configure_loaded_engine(&mut engine).unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    assert_eq!(engine.nodes.len(), 2);
    assert!(engine.node_id_by_uuid(manager_uuid).is_some());
    let level = parameter(&mut engine, "Level", ParamValue::Float(1.0));
    let source = format!(
        "function init() {{ gc.invokeAppOperation('eligibility', 'golden.presets', 'inspect', {{ kind: 'forSource', source: '{}' }}); }}\nfunction onAppOperationResult(reply) {{ gc.emit('preset-query-reply', reply); }}",
        level.0
    );
    let mut script = ScriptNode::new(
        "Caller",
        ScriptNodeConfig {
            source: ScriptSource::Inline { text: source },
        },
    );
    script.budgets.max_wall_time_us_per_load = 1_000_000;
    script.budgets.max_wall_time_us_per_callback = 1_000_000;
    engine.add_node(script.into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let history = engine.ui_history_state();
    service_script_app_operations(&mut engine).unwrap();
    let reply = engine
        .ui_event_log()
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::Custom(event) if event.topic == "preset-query-reply" => Some(&event.payload),
            _ => None,
        })
        .unwrap();
    assert_eq!(reply["status"], "applied");
    assert_eq!(reply["value"]["eligible"], true);
    assert_eq!(engine.ui_history_state(), history);
}

#[test]
fn preset_command_trigger_uses_the_shared_capture_update_inspect_and_recall_operations() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let manager = by_label(&engine, engine.root, "Preset Manager");
    let source = parameter(&mut engine, "Level", ParamValue::Float(0.75));
    let added = edit(
        &mut engine,
        json!({"kind":"addMember","source":source,"destination":{"kind":"newGroup","label":"Show"}}),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let member: NodeUuid = serde_json::from_value(added["membership"]["member"].clone()).unwrap();
    let group_id = engine.node_id_by_uuid(group).unwrap();
    let presets = by_label(&engine, group_id, "Presets");
    for (parent, node_type, label) in [
        (presets, PRESET_TYPE, "Scene"),
        (manager, PRESET_COMMAND_TYPE, "Command"),
    ] {
        let ack = apply_project_intent(
            &mut engine,
            UiEditIntent::CreateUserItem {
                parent,
                node_type: node_type.into(),
                label: Some(label.into()),
                initial_params: vec![],
            },
        );
        assert!(ack.success, "{ack:?}");
    }
    let scene = by_label(&engine, presets, "Scene");
    let preset = engine.nodes.get(scene).unwrap().node_data().meta.uuid;
    let command = by_label(&engine, manager, "Command");
    let preset_param = by_label(&engine, command, "Preset");
    let member_param = by_label(&engine, command, "Member");
    let operation = by_label(&engine, command, "Operation");
    let trigger = by_label(&engine, command, "Execute");
    let source_id = engine.node_id_by_uuid(source).unwrap();
    set(
        &mut engine,
        preset_param,
        ParamValue::Reference(NodeReference::new(preset)),
    );
    set(
        &mut engine,
        member_param,
        ParamValue::Reference(NodeReference::new(member)),
    );

    let witness = CommandWitness {
        data: NodeData::new("Command result witness".into()),
        replies: Vec::new(),
    };
    let witness_uuid = witness.data.meta.uuid;
    engine.add_node(witness.into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let witness = engine.node_id_by_uuid(witness_uuid).unwrap();
    engine.edits.push(Edit::AddEventListener {
        subscriber: witness,
        subscription: EventSubscription::node(command),
    });
    engine.apply_edits().unwrap();

    let execute = |engine: &mut Engine<AuthoringNode>, name: &str| {
        set(engine, operation, ParamValue::Enum(name.into()));
        let before = engine.undo_len();
        let received = |engine: &Engine<AuthoringNode>| {
            engine
                .nodes
                .get(witness)
                .unwrap()
                .as_any()
                .downcast_ref::<CommandWitness>()
                .unwrap()
                .replies
                .clone()
        };
        let replies_before = received(engine).len();
        set(engine, trigger, ParamValue::Trigger());
        let replies = received(engine);
        assert_eq!(
            replies.len(),
            replies_before + 1,
            "command emitted its committed result"
        );
        let committed = replies.last().unwrap();
        assert_eq!(committed["status"], "applied", "{committed}");
        (committed["value"].clone(), engine.undo_len() - before)
    };

    let (capture, edits) = execute(&mut engine, "captureMember");
    assert_eq!(capture["kind"], "captured");
    assert_eq!(capture["written"], 1);
    assert_eq!(edits, 1);
    set(&mut engine, source_id, ParamValue::Float(0.5));
    assert_eq!(execute(&mut engine, "update").0["written"], 1);
    let (inspect, edits) = execute(&mut engine, "inspect");
    assert_eq!(inspect["rows"][0]["value"], json!(ParamValue::Float(0.5)));
    assert_eq!(edits, 0);
    set(&mut engine, source_id, ParamValue::Float(0.0));
    let (recall, edits) = execute(&mut engine, "recallNow");
    assert_eq!(recall["kind"], "recalled");
    assert_eq!(recall["parameters"], 1);
    assert_eq!(edits, 1);
    assert_eq!(value(&engine, source), ParamValue::Float(0.5));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(value(&engine, source), ParamValue::Float(0.0));
}
