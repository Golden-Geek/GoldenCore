use std::{any::Any, sync::Arc, time::Duration};

use golden_application::RuntimeValues;
use golden_engine::{
    app::{
        ProjectLifecycle, configure_loaded_engine, create_new_project_engine, from_sparse_project_json,
        prepare_engine_for_runtime, to_sparse_project_json_pretty,
    },
    application::{ProductionRuntime, apply_project_intent, service_script_app_operations},
    define_node_enum,
    edit::Edit,
    engine::Engine,
    events::{CustomEvent, EventKind},
    node::{EventSubscription, Folder, Node, NodeData, NodeId, NodeUuid},
    parameter::{NodeReference, ParamValue, Parameter, ParameterChangeCheck, ParameterEventBehaviour},
    presets::{
        PRESET_COMMAND_RESULT_TOPIC, PRESET_COMMAND_TYPE, PRESET_MANAGER_TYPE, PRESET_TYPE, ParameterPresetProvider,
        PresetCapture, PresetContext, PresetDeclaration, PresetPreparation, PresetPreview, PresetProvider,
    },
    process_ctx::ProcessCtx,
    script::{ScriptNode, ScriptNodeConfig, ScriptSource},
    ui_sync::{UiAck, UiEditIntent, UiProjectFileSpec},
};
use golden_protocol::{PRESET_OPERATION_NAMESPACE, UiPresetPreviewQuery, UiPresetPreviewRequest};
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

struct AggregatePreviewProvider(NodeId);

impl PresetProvider for AggregatePreviewProvider {
    fn declare(&self, context: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        let mut declaration = ParameterPresetProvider.declare(context.for_source(self.0).unwrap())?;
        declaration.explicit_parameter = false;
        Ok(declaration)
    }

    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        ParameterPresetProvider.capture(context.for_source(self.0).unwrap())
    }

    fn prepare(&self, _: PresetContext<'_>, _: &PresetCapture) -> Result<Option<PresetPreparation>, String> {
        panic!("hover must not enter recall preflight")
    }

    fn preview(&self, _: PresetContext<'_>, capture: &PresetCapture) -> PresetPreview {
        PresetPreview {
            value: Some(capture.value.value().clone()),
            summary: Some("Aggregate destination".into()),
        }
    }
}

#[test]
fn preset_hover_reads_inherited_and_aggregate_destinations_without_recall() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let folder = Folder::new("Lights");
    let source = folder.node_data().meta.uuid;
    let source_type = folder.get_type().to_owned();
    engine.add_node(folder.into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let folder_id = engine.node_id_by_uuid(source).unwrap();
    let level = Parameter::new("Level", ParamValue::Float(0.75), ParameterChangeCheck::ValueChange);
    let target = level.node_data().meta.uuid;
    engine.add_node(level.into(), Some(folder_id));
    engine.apply_edits().unwrap();
    let level_id = engine.node_id_by_uuid(target).unwrap();
    engine.register_preset_provider(source_type, Arc::new(AggregatePreviewProvider(level_id)));
    let added = edit(
        &mut engine,
        json!({"kind":"addMember","source":source,"destination":{"kind":"newGroup","label":"Show"}}),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let member: NodeUuid = serde_json::from_value(added["membership"]["member"].clone()).unwrap();
    let group_id = engine.node_id_by_uuid(group).unwrap();
    let presets = by_label(&engine, group_id, "Presets");
    let mut create = |parent, label: &str| {
        let ack = apply_project_intent(
            &mut engine,
            UiEditIntent::CreateUserItem {
                parent,
                node_type: PRESET_TYPE.into(),
                label: Some(label.into()),
                initial_params: vec![],
            },
        );
        assert!(ack.success, "{ack:?}");
        let id = by_label(&engine, parent, label);
        (id, engine.nodes.get(id).unwrap().node_data().meta.uuid)
    };
    let (parent, scene) = create(presets, "Scene");
    let (_, variation) = create(parent, "Variation");
    edit(
        &mut engine,
        json!({"kind":"capture","preset":scene,"mode":{"kind":"includeAll"}}),
    );
    let rows = query(
        &mut engine,
        json!({
            "kind":"matrixSlots","preset":variation,"member":member,"offset":0,"limit":1
        }),
    );
    assert_eq!(rows["total"], 1);
    assert_eq!(rows["rows"][0]["target"]["node"], json!(target));
    let direct = edit(
        &mut engine,
        json!({
            "kind":"addMember","source":target,"destination":{"kind":"existingGroup","group":group}
        }),
    );
    let direct_id = &direct["membership"]["member"];
    edit(
        &mut engine,
        json!({"kind":"capture","preset":variation,"mode":{"kind":"includeAll"}}),
    );
    let conflict = query(
        &mut engine,
        json!({
            "kind":"matrixCells","group":group,"presets":[variation],
            "rows":[{"member":member,"target":{"node":target,"aspect":null}},{"member":direct_id,"target":null}]
        }),
    );
    assert_eq!(conflict["columns"][0][0]["conflict"]["member"], *direct_id);
    assert_eq!(conflict["columns"][0][0]["destinations"], 0);
    assert_eq!(conflict["columns"][0][1]["destinations"], 1);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    set(&mut engine, level_id, ParamValue::Float(0.25));

    let runtime = ProductionRuntime::new(engine, UiProjectFileSpec::default()).unwrap();
    let project_generation = runtime.read_model().current_project_generation().get();
    let history = runtime.history_state().unwrap();
    let preview = |query| {
        runtime
            .preset_preview(UiPresetPreviewRequest {
                project_generation,
                query,
            })
            .unwrap()
            .rows
    };
    let rows = preview(UiPresetPreviewQuery::Targets {
        preset: variation,
        nodes: vec![target, target, source],
    });
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].value, Some(ParamValue::Float(0.75)));
    assert_eq!(rows[0].origin.preset, scene);
    assert_eq!(rows[0].origin.member, member);
    assert_eq!(rows[0].origin_label, "Scene");
    assert_eq!(rows[0].provider_label, "Lights");
    assert_eq!(rows[0].summary.as_deref(), Some("Aggregate destination"));
    for source in [source, target] {
        let related = preview(UiPresetPreviewQuery::Presets {
            aspect: None,
            source,
            presets: vec![scene, variation],
        });
        assert_eq!(related.len(), 2);
        assert_eq!(related[0].preset, scene);
        assert_eq!(related[1].preset, variation);
        assert_eq!(related[1].target.node, target);
        assert_eq!(related[1].origin.preset, scene);
    }
    assert!(
        runtime
            .preset_preview(UiPresetPreviewRequest {
                project_generation: project_generation + 1,
                query: UiPresetPreviewQuery::Targets {
                    preset: variation,
                    nodes: vec![target]
                },
            })
            .is_err()
    );
    assert_eq!(runtime.read_value(&level_id).unwrap(), Some(ParamValue::Float(0.25)));
    assert_eq!(runtime.history_state().unwrap(), history);
}

#[test]
fn matrix_cells_edit_sparse_state_and_recall_only_the_selected_slot() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let target = parameter(&mut engine, "Level", ParamValue::Float(0.75));
    let other = parameter(&mut engine, "Other", ParamValue::Float(0.5));
    let added = edit(
        &mut engine,
        json!({
            "kind":"addMember","source":target,"destination":{"kind":"newGroup","label":"Show"}
        }),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let member = &added["membership"]["member"];
    edit(
        &mut engine,
        json!({
            "kind":"addMember","source":other,"destination":{"kind":"existingGroup","group":group}
        }),
    );
    let group_id = engine.node_id_by_uuid(group).unwrap();
    let folder = by_label(&engine, group_id, "Presets");
    let mut create = |parent, label: &str| {
        let ack = apply_project_intent(
            &mut engine,
            UiEditIntent::CreateUserItem {
                parent,
                node_type: PRESET_TYPE.into(),
                label: Some(label.into()),
                initial_params: vec![],
            },
        );
        assert!(ack.success, "{ack:?}");
        let id = by_label(&engine, parent, label);
        (id, engine.nodes.get(id).unwrap().node_data().meta.uuid)
    };
    let (parent, base) = create(folder, "Base");
    let (_, preset) = create(parent, "Variation");
    edit(
        &mut engine,
        json!({"kind":"capture","preset":base,"mode":{"kind":"includeAll"}}),
    );

    let request =
        json!({"kind":"matrixCells","group":group,"presets":[base,preset],"rows":[{"member":member,"target":null}]});
    let slot = json!({"member":member,"target":{"node":target,"aspect":null}});
    let read = |engine: &mut Engine<AuthoringNode>| query(engine, request.clone())["columns"][1][0].clone();
    let change = |engine: &mut Engine<AuthoringNode>, change| {
        edit(
            engine,
            json!({"kind":"setCell","preset":preset,"slot":slot,"change":change}),
        )
    };
    let target_id = engine.node_id_by_uuid(target).unwrap();
    let other_id = engine.node_id_by_uuid(other).unwrap();
    set(&mut engine, target_id, ParamValue::Float(0.1));
    set(&mut engine, other_id, ParamValue::Float(0.2));
    let original = read(&mut engine);
    assert_eq!(original["origin"]["preset"], json!(base));
    assert_eq!(original["local"], false);
    let history = engine.undo_len();
    change(&mut engine, json!({"kind":"pin"}));
    assert_eq!(engine.undo_len(), history + 1);
    assert_eq!(read(&mut engine)["state"], "pinned");
    change(&mut engine, json!({"kind":"value","value":{"Float":0.6}}));
    assert_eq!(read(&mut engine)["value"], json!({"Float":0.6}));
    assert_eq!(read(&mut engine)["state"], "pinned");
    assert_eq!(value(&engine, target), ParamValue::Float(0.1));
    let history = engine.ui_history_state();
    assert!(
        !operation(
            &mut engine,
            "edit",
            json!({
                "kind":"setCell","preset":preset,"slot":slot,"change":{"kind":"value","value":{"Int":3}}
            })
        )
        .success
    );
    assert!(
        !operation(
            &mut engine,
            "inspect",
            json!({
                "kind":"matrixCells","group":group,"presets":vec![preset;13],"rows":[]
            })
        )
        .success
    );
    assert_eq!(engine.ui_history_state(), history);
    change(&mut engine, json!({"kind":"exclude"}));
    assert_eq!(read(&mut engine)["state"], "excluded");
    assert_eq!(read(&mut engine)["destinations"], 0);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(read(&mut engine)["state"], "pinned");
    change(&mut engine, json!({"kind":"inherit"}));
    assert_eq!(read(&mut engine), original);

    let recalled = edit(
        &mut engine,
        json!({
            "kind":"recall","preset":preset,"mode":"immediate","scope":{"kind":"slot","slot":slot}
        }),
    );
    assert_eq!(recalled["parameters"], 1);
    assert_eq!(value(&engine, target), ParamValue::Float(0.75));
    assert_eq!(value(&engine, other), ParamValue::Float(0.2));
}

#[test]
fn preset_authoring_is_available_through_the_project_intent_path() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let manager = by_label(&engine, engine.root, "Presets");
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
        json!({"kind":"forSource","eligible":true,"lastLoaded":null,"memberships":[{"group":group,"member":member}]})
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

    let level_id = engine.node_id_by_uuid(level).unwrap();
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
    assert_eq!(query(&mut engine, json!({"kind":"activeLoads"}))["loads"], json!([]));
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
    assert_eq!(
        engine
            .nodes
            .iter()
            .filter(|(_, node)| node.get_type() == PRESET_MANAGER_TYPE)
            .count(),
        1
    );
    let node_count = engine.nodes.len();
    let manager = by_label(&engine, engine.root, "Presets");
    let manager_uuid = engine.nodes.get(manager).unwrap().node_data().meta.uuid;
    let json = to_sparse_project_json_pretty(&engine).unwrap();
    let mut engine = from_sparse_project_json::<AuthoringNode>(&json).unwrap();
    configure_loaded_engine(&mut engine).unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    assert_eq!(engine.nodes.len(), node_count);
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
    let manager = by_label(&engine, engine.root, "Presets");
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

#[test]
fn nested_members_save_and_remove_atomically_and_track_whole_preset_loads() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let source = parameter(&mut engine, "Opacity", ParamValue::Float(0.75));
    let unused = parameter(&mut engine, "Scale", ParamValue::Float(1.0));
    let added = edit(
        &mut engine,
        json!({
            "kind":"addMember","source":unused,"destination":{"kind":"newGroup","label":"Show"}
        }),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let group_id = engine.node_id_by_uuid(group).unwrap();
    let members_id = by_label(&engine, group_id, "Members");
    let presets_id = by_label(&engine, group_id, "Presets");
    let mut create = |parent, node_type: &str, label: &str| {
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
        let id = by_label(&engine, parent, label);
        (id, engine.nodes.get(id).unwrap().node_data().meta.uuid)
    };
    let (folder, _) = create(members_id, "folder", "Lighting");
    let (parent, parent_uuid) = create(presets_id, PRESET_TYPE, "Scene");
    let (child, child_uuid) = create(parent, PRESET_TYPE, "Variant");

    let save = |add| json!({"kind":"saveSource","preset":parent_uuid,"source":source,"add_to_group":add});
    assert!(!operation(&mut engine, "edit", save(false)).success);
    assert_eq!(
        query(&mut engine, json!({"kind":"forSource","source":source}))["memberships"],
        json!([])
    );
    assert_eq!(edit(&mut engine, save(true))["written"], 1);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(
        query(&mut engine, json!({"kind":"forSource","source":source}))["memberships"],
        json!([])
    );
    assert!(apply_project_intent(&mut engine, UiEditIntent::Redo).success);

    let membership = query(&mut engine, json!({"kind":"forSource","source":source}));
    let member: NodeUuid = serde_json::from_value(membership["memberships"][0]["member"].clone()).unwrap();
    let member_id = engine.node_id_by_uuid(member).unwrap();
    engine.edits.push(Edit::MoveNode {
        node: member_id,
        new_parent: folder,
        new_prev_sibling: None,
    });
    engine.apply_edits().unwrap();
    let folder_first = engine.nodes.get(folder).unwrap().node_data().prev_sibling.is_none();
    assert_eq!(
        engine.preset_members_page(group_id, None, 2).unwrap()[usize::from(!folder_first)].member,
        member
    );
    let participation = |engine: &mut Engine<AuthoringNode>| {
        query(
            engine,
            json!({
                "kind":"participation","member":member,"presets":[parent_uuid,child_uuid]
            }),
        )["presets"]
            .clone()
    };
    assert_eq!(participation(&mut engine), json!([parent_uuid, child_uuid]));
    assert_eq!(engine.resolve_preset(child).unwrap().page(None, usize::MAX).count(), 1);
    edit(
        &mut engine,
        json!({"kind":"excludeMember","preset":child_uuid,"member":member,"excluded":true}),
    );
    assert_eq!(participation(&mut engine), json!([parent_uuid]));
    assert_eq!(engine.resolve_preset(child).unwrap().page(None, usize::MAX).count(), 0);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(participation(&mut engine), json!([parent_uuid, child_uuid]));

    edit(
        &mut engine,
        json!({"kind":"recall","preset":parent_uuid,"mode":"immediate","scope":{"kind":"all"}}),
    );
    edit(
        &mut engine,
        json!({"kind":"recall","preset":child_uuid,"mode":"immediate","scope":{"kind":"member","member":member}}),
    );
    assert_eq!(
        query(&mut engine, json!({"kind":"forSource","source":source}))["lastLoaded"],
        json!(parent_uuid)
    );
    assert!(apply_project_intent(&mut engine, UiEditIntent::RemoveNodes { nodes: vec![folder] }).success);
    assert!(engine.resolve_preset(parent).unwrap().page(None, 1).next().is_none());
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(engine.resolve_preset(parent).unwrap().page(None, usize::MAX).count(), 1);
    let reference = by_label(&engine, member_id, "Source");
    let source_node = engine.node_id_by_uuid(source).unwrap();
    let warned = |engine: &Engine<AuthoringNode>| {
        engine
            .nodes
            .get(reference)
            .unwrap()
            .node_data()
            .meta
            .presentation
            .warning(Some("missing-reference"))
            .is_some()
    };
    assert!(
        apply_project_intent(
            &mut engine,
            UiEditIntent::RemoveNodes {
                nodes: vec![source_node]
            }
        )
        .success
    );
    assert!(warned(&engine));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert!(!warned(&engine));

    assert!(
        engine
            .nodes
            .get(group_id)
            .unwrap()
            .node_data()
            .meta
            .user_permissions
            .can_edit_color
    );
    assert!(
        engine
            .nodes
            .get(child)
            .unwrap()
            .node_data()
            .meta
            .user_permissions
            .can_edit_color
    );
    let transition = by_label(&engine, group_id, "Transition");
    let duration = by_label(&engine, transition, "Duration");
    set(&mut engine, duration, ParamValue::Float(4.0));
    edit(
        &mut engine,
        json!({"kind":"saveSource","preset":child_uuid,"source":unused,"add_to_group":false}),
    );
    let unused_id = engine.node_id_by_uuid(unused).unwrap();
    set(&mut engine, unused_id, ParamValue::Float(0.0));
    set(&mut engine, source_node, ParamValue::Float(0.0));
    edit(
        &mut engine,
        json!({"kind":"recall","preset":child_uuid,"mode":"timed","scope":{"kind":"all"}}),
    );
    engine.run_tick(Duration::from_secs(1)).unwrap();
    let active = query(&mut engine, json!({"kind":"activeLoads"}));
    let loads = active["loads"].as_array().unwrap();
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0]["preset"], json!(child_uuid));
    assert_eq!(loads[0]["elapsedFraction"], 0.25);
    assert_eq!(value(&engine, unused), ParamValue::Float(0.15625));
    assert_eq!(value(&engine, source), ParamValue::Float(0.1171875));
    edit(
        &mut engine,
        json!({"kind":"recall","preset":parent_uuid,"mode":"immediate","scope":{"kind":"all"}}),
    );
    assert_eq!(query(&mut engine, json!({"kind":"activeLoads"})), active);
    assert_eq!(value(&engine, unused), ParamValue::Float(0.15625));
    assert_eq!(value(&engine, source), ParamValue::Float(0.75));
    assert_eq!(
        query(&mut engine, json!({"kind":"forSource","source":unused}))["lastLoaded"],
        json!(parent_uuid)
    );
    engine.run_tick(Duration::from_secs(1)).unwrap();
    let remaining = query(&mut engine, json!({"kind":"activeLoads"}));
    assert_eq!(remaining["loads"][0]["generation"], loads[0]["generation"]);
    assert_eq!(remaining["loads"][0]["elapsedFraction"], 0.5);
    assert_eq!(value(&engine, unused), ParamValue::Float(0.5));
    engine.run_tick(Duration::from_secs(2)).unwrap();
    assert_eq!(value(&engine, unused), ParamValue::Float(1.0));
    assert_eq!(value(&engine, source), ParamValue::Float(0.75));
    assert_eq!(query(&mut engine, json!({"kind":"activeLoads"}))["loads"], json!([]));
}

#[test]
fn preset_load_mode_defaults_and_discrete_validation_follow_the_source_type() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let manager = engine
        .nodes
        .iter()
        .find(|(_, node)| node.get_type() == PRESET_MANAGER_TYPE)
        .unwrap()
        .0;
    let group = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent: manager,
            node_type: golden_engine::presets::PRESET_GROUP_TYPE.into(),
            label: Some("Load Modes".into()),
            initial_params: vec![],
        },
    )
    .created_node
    .unwrap();
    let presets = by_label(&engine, group.node_id, "Presets");
    let preset = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent: presets,
            node_type: PRESET_TYPE.into(),
            label: Some("Scene".into()),
            initial_params: vec![],
        },
    )
    .created_node
    .unwrap();
    for (label, authored, expected) in [
        ("Gain", ParamValue::Float(0.5), "interpolate"),
        ("Armed", ParamValue::Bool(true), "start"),
        ("Quality", ParamValue::Enum("High".into()), "start"),
        ("Title", ParamValue::Str("Ready".into()), "start"),
    ] {
        let source = parameter(&mut engine, label, authored);
        let added = edit(
            &mut engine,
            json!({
                "kind":"addMember","source":source,
                "destination":{"kind":"existingGroup","group":group.uuid}
            }),
        );
        let member: NodeUuid = serde_json::from_value(added["membership"]["member"].clone()).unwrap();
        let member_id = engine.node_id_by_uuid(member).unwrap();
        let mode = by_label(&engine, member_id, "Load Mode");
        let node = engine.nodes.get(mode).unwrap().engine_param_snapshot().unwrap();
        assert_eq!(node.value, ParamValue::Enum(expected.into()), "{label}");
        assert!(!node.constraints.enum_options.contains_variant("automatic"));
        let setting = |preset, mode| {
            json!({
                "kind":"setMemberOption","preset":preset,"member":member,
                "option":{"kind":"recallMode"},"value":{"Enum":mode}
            })
        };
        assert!(!operation(&mut engine, "edit", setting(None, "automatic")).success);
        assert_eq!(
            operation(&mut engine, "edit", setting(Some(preset.uuid), "interpolate")).success,
            expected == "interpolate"
        );
        let duration = by_label(&engine, by_label(&engine, group.node_id, "Transition"), "Duration");
        set(&mut engine, duration, ParamValue::Float(2.0));
        edit(
            &mut engine,
            json!({"kind":"saveSource","preset":preset.uuid,"source":source,"add_to_group":false}),
        );
        let plan = engine
            .prepare_preset_recall(
                preset.node_id,
                golden_engine::presets::PresetRecallMode::Timed,
                golden_engine::presets::PresetRecallScope::All,
            )
            .unwrap();
        let target = engine.node_id_by_uuid(source).unwrap();
        let timing = if expected == "start" {
            golden_engine::presets::PresetRecallTiming::Start
        } else {
            golden_engine::presets::PresetRecallTiming::Interpolate
        };
        assert_eq!(
            plan.parameters
                .iter()
                .find(|parameter| parameter.node == target)
                .unwrap()
                .timing,
            timing,
            "{label}"
        );
        if expected == "start" {
            edit(&mut engine, setting(Some(preset.uuid), "end"));
            let overrides = by_label(&engine, preset.node_id, "Members");
            let stored_mode = by_label(&engine, by_label(&engine, overrides, label), "Load Mode");
            let rejected = apply_project_intent(
                &mut engine,
                UiEditIntent::SetParam {
                    node: stored_mode,
                    value: ParamValue::Enum("interpolate".into()),
                    behaviour: ParameterEventBehaviour::Append,
                },
            );
            assert!(!rejected.success, "{label}");
        }
    }
}

#[test]
fn standard_preset_parameters_and_triggers_share_history_and_saved_state() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let source = parameter(&mut engine, "Opacity", ParamValue::Float(0.75));
    let live = engine.node_id_by_uuid(source).unwrap();
    let added = edit(
        &mut engine,
        json!({
            "kind":"addMember","source":source,"destination":{"kind":"newGroup","label":"Show"}
        }),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let group_id = engine.node_id_by_uuid(group).unwrap();
    let presets = by_label(&engine, group_id, "Presets");
    let ack = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent: presets,
            node_type: PRESET_TYPE.into(),
            label: Some("Scene".into()),
            initial_params: vec![],
        },
    );
    let preset = ack.created_node.expect("created preset");
    edit(
        &mut engine,
        json!({"kind":"capture","preset":preset.uuid,"mode":{"kind":"includeAll"}}),
    );
    let members = by_label(&engine, preset.node_id, "Members");
    let editor = by_label(&engine, by_label(&engine, members, "Opacity"), "Opacity");
    let direct = by_label(&engine, preset.node_id, "Direct Load");
    let read = |engine: &mut Engine<AuthoringNode>| {
        query(
            engine,
            json!({"kind":"preset","preset":preset.uuid, "after":null,"limit":1}),
        )["rows"][0]["value"]
            .clone()
    };
    let before = engine.undo_len();
    set(&mut engine, editor, ParamValue::Float(0.25));
    assert_eq!(engine.undo_len(), before + 1);
    assert_eq!(value(&engine, source), ParamValue::Float(0.75));
    assert_eq!(read(&mut engine), json!(ParamValue::Float(0.25)));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(read(&mut engine), json!(ParamValue::Float(0.75)));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Redo).success);
    set(&mut engine, live, ParamValue::Float(0.5));
    let before = engine.undo_len();
    set(&mut engine, direct, ParamValue::Trigger());
    assert_eq!(engine.undo_len(), before + 1);
    assert_eq!(value(&engine, source), ParamValue::Float(0.25));
    assert_eq!(
        query(&mut engine, json!({"kind":"forSource","source":source}))["lastLoaded"],
        json!(preset.uuid)
    );
}

#[test]
fn node_enablement_is_an_editable_saved_slot() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let mut source = Folder::new("Lights");
    let meta = &mut source.node_data_mut().meta;
    meta.can_be_disabled = true;
    meta.enabled = false;
    let source_uuid = meta.uuid;
    engine.add_node(source.into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let added = edit(
        &mut engine,
        json!({"kind":"addMember","source":source_uuid,"destination":{"kind":"newGroup","label":"Show"}}),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let group_id = engine.node_id_by_uuid(group).unwrap();
    let presets = by_label(&engine, group_id, "Presets");
    let created = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent: presets,
            node_type: PRESET_TYPE.into(),
            label: Some("Scene".into()),
            initial_params: vec![],
        },
    );
    assert!(created.success, "{created:?}");
    let preset = created.created_node.unwrap();
    let slot = json!({
        "member":added["membership"]["member"],
        "target":{"node":source_uuid,"aspect":"node-enabled"}
    });
    let source_id = engine.node_id_by_uuid(source_uuid).unwrap();
    engine.add_node(
        Parameter::new("Intensity", ParamValue::Float(0.75), ParameterChangeCheck::ValueChange).into(),
        Some(source_id),
    );
    engine.apply_edits().unwrap();
    let capture = edit(
        &mut engine,
        json!({"kind":"saveSource","preset":preset.uuid,"source":source_uuid,"add_to_group":false,"aspect":"node-enabled"}),
    );
    assert_eq!(capture["localCount"], 1);
    let read = |engine: &mut Engine<AuthoringNode>| {
        query(
            engine,
            json!({"kind":"matrixCells","group":group,"presets":[preset.uuid],"rows":[slot]}),
        )["columns"][0][0]
            .clone()
    };
    let enabled = |engine: &Engine<AuthoringNode>| {
        let id = engine.node_id_by_uuid(source_uuid).unwrap();
        engine.nodes.get(id).unwrap().node_data().meta.enabled
    };
    assert_eq!(read(&mut engine)["value"], json!({"Bool":false}));
    assert_eq!(read(&mut engine)["editableValue"], json!({"Bool":false}));
    assert!(
        !operation(
            &mut engine,
            "edit",
            json!({"kind":"setCell","preset":preset.uuid,"slot":slot,"change":{"kind":"value","value":{"Int":1}}}),
        )
        .success
    );
    let members = by_label(&engine, preset.node_id, "Members");
    let editor = by_label(&engine, by_label(&engine, members, "Lights"), "Enabled");
    set(&mut engine, editor, ParamValue::Bool(true));
    assert_eq!(read(&mut engine)["value"], json!({"Bool":true}));
    assert!(!enabled(&engine));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(read(&mut engine)["value"], json!({"Bool":false}));
    edit(
        &mut engine,
        json!({"kind":"setCell","preset":preset.uuid,"slot":slot,"change":{"kind":"value","value":{"Bool":true}}}),
    );

    let saved = to_sparse_project_json_pretty(&engine).unwrap();
    let mut engine = from_sparse_project_json::<AuthoringNode>(&saved).unwrap();
    configure_loaded_engine(&mut engine).unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    assert!(!enabled(&engine));
    assert_eq!(read(&mut engine)["value"], json!({"Bool":true}));
    edit(
        &mut engine,
        json!({"kind":"recall","preset":preset.uuid,"mode":"immediate","scope":{"kind":"slot","slot":slot}}),
    );
    assert!(enabled(&engine));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert!(!enabled(&engine));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Redo).success);
    assert!(enabled(&engine));

    let mut parameter = Parameter::new("Opacity", ParamValue::Float(0.5), ParameterChangeCheck::ValueChange);
    parameter.node_data_mut().meta.can_be_disabled = true;
    let uuid = parameter.node_data().meta.uuid;
    engine.add_node(parameter.into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let id = engine.node_id_by_uuid(uuid).unwrap();
    edit(
        &mut engine,
        json!({"kind":"saveSource","preset":preset.uuid,"source":uuid,"add_to_group":true}),
    );
    let saved = edit(
        &mut engine,
        json!({"kind":"saveSource","preset":preset.uuid,"source":uuid,"add_to_group":false,"aspect":"node-enabled"}),
    );
    assert_eq!(saved["localCount"], 3);
    let memberships = query(&mut engine, json!({"kind":"forSource","source":uuid}));
    let parameter_slot = json!({
        "member":memberships["memberships"][0]["member"],"target":{"node":uuid,"aspect":"node-enabled"}
    });
    edit(
        &mut engine,
        json!({
            "kind":"setCell","preset":preset.uuid,"slot":parameter_slot,"change":{"kind":"value","value":{"Bool":false}}
        }),
    );
    set(&mut engine, id, ParamValue::Float(0.25));
    edit(
        &mut engine,
        json!({"kind":"recall","preset":preset.uuid,"mode":"immediate","scope":{"kind":"all"}}),
    );
    assert_eq!(value(&engine, uuid), ParamValue::Float(0.5));
    assert!(!engine.nodes.get(id).unwrap().node_data().meta.enabled);

    let mut child = Folder::new("Spot");
    child.node_data_mut().meta.can_be_disabled = true;
    let child_uuid = child.node_data().meta.uuid;
    let parent = engine.node_id_by_uuid(source_uuid).unwrap();
    engine.add_node(child.into(), Some(parent));
    engine.apply_edits().unwrap();
    let child = engine.node_id_by_uuid(child_uuid).unwrap();
    let set_enabled = |engine: &mut Engine<AuthoringNode>, enabled: bool| {
        engine.edits.push(Edit::PatchMeta {
            node: child,
            patch: golden_engine::node::NodeMetaPatch {
                enabled: Some(enabled),
                ..Default::default()
            },
        });
        engine.apply_edits().unwrap();
    };
    edit(
        &mut engine,
        json!({"kind":"saveSource","preset":preset.uuid,"source":source_uuid,"add_to_group":false}),
    );
    set_enabled(&mut engine, false);
    edit(
        &mut engine,
        json!({"kind":"saveSource","preset":preset.uuid,"source":child_uuid,"add_to_group":true,"aspect":"node-enabled"}),
    );
    set_enabled(&mut engine, true);
    edit(
        &mut engine,
        json!({"kind":"recall","preset":preset.uuid,"mode":"immediate","scope":{"kind":"all"}}),
    );
    assert!(!engine.nodes.get(child).unwrap().node_data().meta.enabled);
}

#[test]
fn preset_navigation_triggers_follow_tree_order_and_siblings() {
    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let manager = by_label(&engine, engine.root, "Presets");
    let source = parameter(&mut engine, "Opacity", ParamValue::Float(1.0));
    let create = |engine: &mut Engine<AuthoringNode>, parent, node_type: &str, label: &str| {
        let ack = apply_project_intent(
            engine,
            UiEditIntent::CreateUserItem {
                parent,
                node_type: node_type.into(),
                label: Some(label.into()),
                initial_params: vec![],
            },
        );
        assert!(ack.success, "{ack:?}");
        ack.created_node.unwrap()
    };
    let group = create(&mut engine, manager, "preset_group", "First group").node_id;
    create(&mut engine, manager, "preset_group", "Empty group");
    let other_group = create(&mut engine, manager, "preset_group", "Second group").node_id;
    let folder = by_label(&engine, group, "Presets");
    let other_folder = by_label(&engine, other_group, "Presets");
    let a = create(&mut engine, folder, PRESET_TYPE, "A");
    let a1 = create(&mut engine, a.node_id, PRESET_TYPE, "A.1");
    let a11 = create(&mut engine, a1.node_id, PRESET_TYPE, "A.1.1");
    let a2 = create(&mut engine, a.node_id, PRESET_TYPE, "A.2");
    let b = create(&mut engine, folder, PRESET_TYPE, "B");
    let c = create(&mut engine, other_folder, PRESET_TYPE, "C");
    let group_uuid = engine.nodes.get(group).unwrap().node_data().meta.uuid;
    edit(
        &mut engine,
        json!({"kind":"addMember","source":source,"destination":{"kind":"existingGroup","group":group_uuid}}),
    );
    edit(
        &mut engine,
        json!({"kind":"capture","preset":b.uuid,"mode":{"kind":"includeAll"}}),
    );
    let live = engine.node_id_by_uuid(source).unwrap();
    set(&mut engine, live, ParamValue::Float(0.0));
    let duration = by_label(&engine, by_label(&engine, group, "Transition"), "Duration");
    set(&mut engine, duration, ParamValue::Float(4.0));

    let previous = by_label(&engine, manager, "Previous Preset");
    let next = by_label(&engine, manager, "Next Preset");
    let previous_sibling = by_label(&engine, manager, "Previous Preset on Same Level");
    let next_sibling = by_label(&engine, manager, "Next Preset on Same Level");
    let last = |engine: &mut Engine<AuthoringNode>| {
        query(engine, json!({"kind":"forSource","source":source}))["lastLoaded"].clone()
    };
    set(&mut engine, next, ParamValue::Trigger());
    assert_eq!(last(&mut engine), Value::Null);
    let load_a = by_label(&engine, a.node_id, "Direct Load");
    set(&mut engine, load_a, ParamValue::Trigger());

    for (trigger, expected) in [
        (previous, a.uuid),
        (next, a1.uuid),
        (next, a11.uuid),
        (next_sibling, a11.uuid),
        (next, a2.uuid),
        (previous_sibling, a1.uuid),
        (next_sibling, a2.uuid),
        (next, b.uuid),
    ] {
        set(&mut engine, trigger, ParamValue::Trigger());
        assert_eq!(last(&mut engine), json!(expected));
    }
    assert!(engine.preset_recall_progress(b.uuid).is_some());
    let history = engine.ui_history_state();
    set(&mut engine, next_sibling, ParamValue::Trigger());
    assert_eq!(last(&mut engine), json!(b.uuid));
    assert_eq!(engine.ui_history_state(), history);

    for (trigger, expected) in [
        (next, c.uuid),
        (next, c.uuid),
        (previous, b.uuid),
        (previous, a2.uuid),
        (previous, a11.uuid),
        (previous, a1.uuid),
        (previous, a.uuid),
        (next_sibling, b.uuid),
        (previous_sibling, a.uuid),
    ] {
        set(&mut engine, trigger, ParamValue::Trigger());
        assert_eq!(last(&mut engine), json!(expected));
    }
}

#[test]
fn legacy_preset_values_and_transition_flags_upgrade_to_normal_nodes() {
    use golden_engine::presets::{PresetEntry, PresetStateKey, PresetTarget, edit_states};

    let mut engine = create_new_project_engine::<AuthoringNode>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let source = parameter(&mut engine, "Opacity", ParamValue::Float(0.75));
    let added = edit(
        &mut engine,
        json!({
            "kind":"addMember","source":source,"destination":{"kind":"newGroup","label":"Legacy"}
        }),
    );
    let group: NodeUuid = serde_json::from_value(added["membership"]["group"].clone()).unwrap();
    let member: NodeUuid = serde_json::from_value(added["membership"]["member"].clone()).unwrap();
    let member_id = engine.node_id_by_uuid(member).unwrap();
    let mode = by_label(&engine, member_id, "Load Mode");
    let legacy_mode = engine
        .nodes
        .get_mut(mode)
        .unwrap()
        .as_any_mut()
        .downcast_mut::<Parameter>()
        .unwrap();
    legacy_mode.value = ParamValue::Enum("automatic".into());
    legacy_mode.constraints.enum_options = [("automatic", "Inherit"), ("interpolate", "Interpolate")]
        .into_iter()
        .map(|(id, label)| golden_engine::parameter::ParameterEnumOption {
            variant_id: id.into(),
            value: ParamValue::Str(id.into()),
            label: label.into(),
            tags: vec![],
            ordering: None,
        })
        .collect::<Vec<_>>()
        .into();
    let presets = by_label(&engine, engine.node_id_by_uuid(group).unwrap(), "Presets");
    let ack = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent: presets,
            node_type: PRESET_TYPE.into(),
            label: Some("Legacy Scene".into()),
            initial_params: vec![],
        },
    );
    let preset = ack.created_node.unwrap();
    let transition = by_label(&engine, preset.node_id, "Transition");
    let duration = by_label(&engine, transition, "Duration");
    set(&mut engine, duration, ParamValue::Float(2.0));
    for (name, declaration) in [
        ("Override Duration", "override_duration"),
        ("Override Curve", "override_curve"),
    ] {
        let mut flag = Parameter::new(name, ParamValue::Bool(true), ParameterChangeCheck::ValueChange);
        flag.node_data_mut().meta.decl_id = golden_engine::node::DeclId(declaration.into());
        engine.add_node(flag.into(), Some(transition));
    }
    engine.edits.push(edit_states(preset.node_id, move |states| {
        states.insert(
            PresetStateKey {
                member,
                target: PresetTarget {
                    node: source,
                    aspect: None,
                },
            },
            PresetEntry::local(ParamValue::Float(0.5)),
        )?;
        Ok(())
    }));
    engine.apply_edits().unwrap();
    let json = to_sparse_project_json_pretty(&engine).unwrap();
    let mut restored = from_sparse_project_json::<AuthoringNode>(&json).unwrap();
    configure_loaded_engine(&mut restored).unwrap();
    prepare_engine_for_runtime(&mut restored).unwrap();
    let preset = restored.node_id_by_uuid(preset.uuid).unwrap();
    let mode = by_label(&restored, restored.node_id_by_uuid(member).unwrap(), "Load Mode");
    let mode = restored.nodes.get(mode).unwrap().engine_param_snapshot().unwrap();
    assert_eq!(mode.value, ParamValue::Enum("interpolate".into()));
    assert!(!mode.constraints.enum_options.contains_variant("automatic"));
    let settings = restored.resolve_preset_transition(preset).unwrap();
    assert_eq!(settings.duration, Duration::from_secs(2));
    assert!(settings.curve.is_some());
    let members = by_label(&restored, preset, "Members");
    let editor = by_label(&restored, by_label(&restored, members, "Opacity"), "Opacity");
    assert_eq!(
        restored
            .nodes
            .get(editor)
            .unwrap()
            .engine_param_snapshot()
            .unwrap()
            .value,
        ParamValue::Float(0.5)
    );
    let saved = to_sparse_project_json_pretty(&restored).unwrap();
    assert!(!saved.contains("override_duration"));
    assert!(!saved.contains("override_curve"));
}
