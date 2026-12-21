use golden_core::{
    app::{ProjectLifecycle, from_sparse_project_json, to_sparse_project_json_pretty},
    application::apply_project_intent,
    engine::Engine,
    node::{DeclId, Folder, Node, NodeId, NodeReference},
    parameter::ParamValue,
    ui_sync::{UiCreateUserItemInitialParam, UiEditIntent},
};
use golden_timeline::nodes::*;

#[path = "support/retiming.rs"]
mod retiming;

golden_core::define_node_enum!(
    enum TestNode {
        Sequence(SequenceNode),
        Group(GroupNode),
        Video(VideoLayerNode),
        Audio(AudioLayerNode),
        CurveLayer(CurveLayerNode),
        Triggers(TriggerLayerNode),
        TimedTrigger(TimedTriggerNode),
        Block(BlockNode),
        Clips(ClipLayerNode),
        Clip(ClipNode),
        CueManager(CueManagerNode),
        Cue(CueNode),
    }
);
impl ProjectLifecycle for TestNode {}

fn child(engine: &Engine<TestNode>, parent: NodeId, key: &str) -> NodeId {
    engine
        .nodes
        .iter()
        .find(|(_, child)| child.node_data().parent == Some(parent) && child.node_data().meta.decl_id.0 == key)
        .unwrap()
        .0
}

fn set(engine: &mut Engine<TestNode>, parent: NodeId, key: &str, value: ParamValue) {
    let node = child(engine, parent, key);
    let response = apply_project_intent(
        engine,
        UiEditIntent::SetParam {
            node,
            value,
            behaviour: golden_core::parameter::ParameterEventBehaviour::Append,
        },
    );
    assert!(response.success, "{response:?}");
    engine.run_tick(std::time::Duration::from_millis(20)).unwrap();
}

#[test]
fn transport_parameters_chase_cues_without_an_editor() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let sequence = SequenceNode::new();
    let uuid = sequence.node_data().meta.uuid;
    engine.add_node(sequence.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
    set(&mut engine, root, "fps", ParamValue::Int(1000));
    let cues = child(&engine, root, "cues");
    let cue = create(&mut engine, cues, "cue", &[("time_ms", 19.0)]);
    set(&mut engine, cue, "action", ParamValue::Enum("Pause".into()));
    set(&mut engine, root, "next_cue", ParamValue::Trigger());
    let position = |engine: &Engine<TestNode>| match engine.nodes.get(root).unwrap() {
        TestNode::Sequence(node) => node.position_ns(),
        _ => unreachable!(),
    };
    assert_eq!(position(&engine), 19_000_000);
    set(&mut engine, root, "stop", ParamValue::Trigger());
    assert_eq!(position(&engine), 0);
    set(&mut engine, root, "position_ms", ParamValue::Float(18.));
    set(&mut engine, root, "stop", ParamValue::Trigger());
    let displayed_position = engine
        .nodes
        .iter()
        .find(|(_, child)| child.node_data().parent == Some(root) && child.node_data().meta.decl_id.0 == "position_ms")
        .unwrap()
        .1
        .engine_param_snapshot()
        .unwrap()
        .value;
    assert_eq!(displayed_position, ParamValue::Float(0.0));
    set(&mut engine, root, "position_ms", ParamValue::Float(18.));
    set(&mut engine, root, "play", ParamValue::Trigger());
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while position(&engine) != 19_000_000 && std::time::Instant::now() < limit {
        engine.run_tick(std::time::Duration::from_millis(20)).unwrap();
    }
    assert_eq!(position(&engine), 19_000_000);
    set(&mut engine, root, "stop", ParamValue::Trigger());
    let saved = to_sparse_project_json_pretty(&engine).unwrap();
    let loaded = from_sparse_project_json::<TestNode>(&saved).unwrap();
    let TestNode::Sequence(node) = loaded.nodes.get(loaded.node_id_by_uuid(uuid).unwrap()).unwrap() else {
        panic!()
    };
    assert_eq!(node.position_ns(), 0);
}

fn create(engine: &mut Engine<TestNode>, parent: NodeId, kind: &str, values: &[(&str, f64)]) -> NodeId {
    let response = apply_project_intent(
        engine,
        UiEditIntent::CreateUserItem {
            parent,
            node_type: format!("golden.timeline.{kind}"),
            label: None,
            initial_params: values
                .iter()
                .map(|(name, value)| UiCreateUserItemInitialParam {
                    decl_id: DeclId((*name).into()),
                    value: ParamValue::Float(*value),
                })
                .collect(),
        },
    );
    assert!(response.success, "{response:?}");
    response.created_node.unwrap().node_id
}

#[test]
fn cue_jump_targets_are_local_to_the_manager_and_survive_reopen() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let sequence = SequenceNode::new();
    let uuid = sequence.node_data().meta.uuid;
    let other = SequenceNode::new();
    let other_uuid = other.node_data().meta.uuid;
    engine.add_node(sequence.into(), None);
    engine.add_node(other.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
    let other_root = engine.node_id_by_uuid(other_uuid).unwrap();
    let cues = child(&engine, root, "cues");
    let other_cues = child(&engine, other_root, "cues");
    let jump = create(&mut engine, cues, "cue", &[("time_ms", 100.0)]);
    let local = create(&mut engine, cues, "cue", &[("time_ms", 200.0)]);
    let foreign = create(&mut engine, other_cues, "cue", &[("time_ms", 200.0)]);
    let jump_uuid = engine.nodes.get(jump).unwrap().node_data().meta.uuid;
    let local = engine.nodes.get(local).unwrap().node_data().meta.uuid;
    let foreign = engine.nodes.get(foreign).unwrap().node_data().meta.uuid;
    set(&mut engine, jump, "action", ParamValue::Enum("Jump".into()));
    assert!(
        !apply_project_intent(
            &mut engine,
            UiEditIntent::CreateUserItem {
                parent: root,
                node_type: "golden.timeline.cue".into(),
                label: None,
                initial_params: Vec::new(),
            }
        )
        .success
    );
    let target = child(&engine, jump, "target");
    assert!(
        !apply_project_intent(
            &mut engine,
            UiEditIntent::SetParam {
                node: target,
                value: ParamValue::Reference(NodeReference::new(foreign)),
                behaviour: golden_core::parameter::ParameterEventBehaviour::Append,
            }
        )
        .success
    );
    set(
        &mut engine,
        jump,
        "target",
        ParamValue::Reference(NodeReference::new(local)),
    );
    let saved = to_sparse_project_json_pretty(&engine).unwrap();
    let loaded = from_sparse_project_json::<TestNode>(&saved).unwrap();
    let jump = loaded.node_id_by_uuid(jump_uuid).unwrap();
    let root = loaded.node_id_by_uuid(uuid).unwrap();
    assert_eq!(
        loaded.nodes.get(jump).unwrap().node_data().parent,
        Some(child(&loaded, root, "cues"))
    );
    let TestNode::Cue(cue) = loaded.nodes.get(jump).unwrap() else {
        panic!()
    };
    assert_eq!(cue.cue().action, golden_timeline::CueAction::Jump(local.0));
}

#[test]
fn nested_layer_and_initialized_block_survive_undo_redo_and_reopen() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let sequence = SequenceNode::new();
    let uuid = sequence.node_data().meta.uuid;
    engine.add_node(sequence.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
    set(&mut engine, root, "fps", ParamValue::Int(1000));
    let group = create(&mut engine, root, "group", &[]);
    let video = create(&mut engine, group, "video", &[]);
    let triggers = create(&mut engine, group, "triggers", &[]);
    let flag = create(
        &mut engine,
        triggers,
        "trigger",
        &[("time_ms", 321.0), ("flag_y", 0.75)],
    );
    let flag_id = engine.nodes.get(flag).unwrap().node_data().meta.uuid;
    let cues = child(&engine, root, "cues");
    let cue = create(&mut engine, cues, "cue", &[("time_ms", 501.0)]);
    let TestNode::Cue(cue_node) = engine.nodes.get(cue).unwrap() else {
        panic!()
    };
    assert_eq!(cue_node.cue().time, 501_000_000);
    let before = to_sparse_project_json_pretty(&engine).unwrap();
    let block = create(
        &mut engine,
        video,
        "block",
        &[("start_ms", 126.0), ("length_ms", 250.0), ("offset_ms", 99.0)],
    );
    let block_id = engine.nodes.get(block).unwrap().node_data().meta.uuid;
    let saved = to_sparse_project_json_pretty(&engine).unwrap();
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(before, to_sparse_project_json_pretty(&engine).unwrap());
    assert!(apply_project_intent(&mut engine, UiEditIntent::Redo).success);
    assert_eq!(saved, to_sparse_project_json_pretty(&engine).unwrap());
    let reopened = from_sparse_project_json::<TestNode>(&saved).unwrap();
    let flag = reopened.node_id_by_uuid(flag_id).unwrap();
    let saved_flag = reopened
        .nodes
        .iter()
        .find(|(_, node)| node.node_data().parent == Some(flag) && node.node_data().meta.decl_id.0 == "flag_y")
        .unwrap()
        .1
        .engine_param_snapshot()
        .unwrap();
    assert_eq!(saved_flag.value, ParamValue::Float(0.75));
    let TestNode::Block(node) = reopened.nodes.get(reopened.node_id_by_uuid(block_id).unwrap()).unwrap() else {
        panic!()
    };
    let block = node.block();
    assert_eq!(
        (block.start, block.length, block.source_offset),
        (126_000_000, 250_000_000, 99_000_000)
    );
}

fn read_fps(engine: &Engine<TestNode>, parent: NodeId) -> i32 {
    let node = engine.nodes.get(child(engine, parent, "fps")).unwrap();
    let ParamValue::Int(fps) = node.engine_param_snapshot().unwrap().value else {
        panic!("expected integer FPS")
    };
    fps
}

fn read_float(engine: &Engine<TestNode>, parent: NodeId, key: &str) -> f64 {
    let value = engine
        .nodes
        .get(child(engine, parent, key))
        .unwrap()
        .engine_param_snapshot()
        .unwrap()
        .value;
    let ParamValue::Float(value) = value else {
        panic!("expected a float")
    };
    value
}

#[test]
fn scrubbing_holds_the_transport_and_restores_its_playback_state() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let sequence = SequenceNode::new();
    let uuid = sequence.node_data().meta.uuid;
    engine.add_node(sequence.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
    let position = |engine: &Engine<TestNode>| read_float(engine, root, "position_ms");
    let playing = |engine: &Engine<TestNode>| {
        engine
            .nodes
            .get(child(engine, root, "playing"))
            .unwrap()
            .engine_param_snapshot()
            .unwrap()
            .value
            == ParamValue::Bool(true)
    };
    let seek = |engine: &mut Engine<TestNode>, key, ms| set(engine, root, key, ParamValue::Float(ms));
    let action = |engine: &mut Engine<TestNode>, key| set(engine, root, key, ParamValue::Trigger());

    action(&mut engine, "play");
    assert!(playing(&engine));
    seek(&mut engine, "preview_position_ms", 4000.);
    assert!(!playing(&engine));
    action(&mut engine, "play");
    assert!(!playing(&engine), "play must wait for the scrub to end");
    std::thread::sleep(std::time::Duration::from_millis(45));
    engine.run_tick(std::time::Duration::from_millis(45)).unwrap();
    assert_eq!(position(&engine), 4000.);
    seek(&mut engine, "preview_position_ms", 5000.);
    seek(&mut engine, "position_ms", 6000.);
    assert!(playing(&engine));
    assert!((6000. ..6500.).contains(&position(&engine)));

    seek(&mut engine, "preview_position_ms", 10000.);
    action(&mut engine, "cancel_preview");
    assert!(playing(&engine));
    assert!((6000. ..10000.).contains(&position(&engine)));
    seek(&mut engine, "preview_position_ms", 30000.);
    seek(&mut engine, "position_ms", 30000.);
    engine.run_tick(std::time::Duration::from_millis(20)).unwrap();
    assert_eq!(position(&engine), 30000.);
    assert!(!playing(&engine));

    seek(&mut engine, "preview_position_ms", 9000.);
    seek(&mut engine, "position_ms", 9000.);
    assert_eq!(position(&engine), 9000.);
    assert!(!playing(&engine));
}

fn pulses(engine: &Engine<TestNode>, source: NodeId, targets: &[NodeId]) -> Vec<NodeId> {
    engine
        .ui_event_log()
        .iter()
        .filter_map(|e| match &e.kind {
            golden_core::events::EventKind::ParamChanged {
                param,
                source: Some(owner),
                new_value: ParamValue::Trigger(),
                ..
            } if *owner == source && targets.contains(param) => Some(*param),
            _ => None,
        })
        .collect()
}

#[test]
fn nested_curves_and_trigger_outputs_follow_drag_commit_cancel_and_playback() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let seq = SequenceNode::new();
    let uuid = seq.node_data().meta.uuid;
    engine.add_node(seq.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
    set(&mut engine, root, "fps", ParamValue::Int(1000));
    let group = create(&mut engine, root, "group", &[]);
    let inner = create(&mut engine, group, "group", &[]);
    let curve = create(&mut engine, inner, "curve", &[]);
    let layer = create(&mut engine, inner, "triggers", &[]);
    let first = create(&mut engine, layer, "trigger", &[("time_ms", 100.0)]);
    let second = create(&mut engine, layer, "trigger", &[("time_ms", 300.0)]);
    let hits = [child(&engine, first, "fired"), child(&engine, second, "fired")];
    let park = |engine: &mut Engine<TestNode>, key: &str, t: f64| set(engine, root, key, ParamValue::Float(t));
    park(&mut engine, "position_ms", 1000.0);
    assert_eq!(read_float(&engine, curve, "value"), 1.0);
    assert!(pulses(&engine, root, &hits).is_empty());
    park(&mut engine, "position_ms", 0.0);
    set(&mut engine, curve, "seek_policy", ParamValue::Enum("OnCommit".into()));
    set(&mut engine, layer, "seek_policy", ParamValue::Enum("OnCommit".into()));
    park(&mut engine, "preview_position_ms", 500.0);
    assert_eq!(read_float(&engine, root, "position_ms"), 500.0);
    assert_eq!(read_float(&engine, curve, "value"), 0.0);
    assert!(pulses(&engine, root, &hits).is_empty());
    set(&mut engine, root, "cancel_preview", ParamValue::Trigger());
    assert_eq!(read_float(&engine, root, "position_ms"), 0.0);
    park(&mut engine, "preview_position_ms", 500.0);
    park(&mut engine, "position_ms", 500.0);
    assert!((read_float(&engine, curve, "value") - 0.5).abs() < 0.0001);
    assert_eq!(pulses(&engine, root, &hits), hits);
    engine.clear_ui_event_log();
    set(&mut engine, layer, "seek_policy", ParamValue::Enum("Live".into()));
    set(&mut engine, curve, "seek_policy", ParamValue::Enum("Live".into()));
    park(&mut engine, "preview_position_ms", 0.0);
    assert_eq!(read_float(&engine, curve, "value"), 0.0);
    assert_eq!(pulses(&engine, root, &hits), [hits[1], hits[0]]);
    park(&mut engine, "position_ms", 0.0);
    assert_eq!(pulses(&engine, root, &hits).len(), 2);
    // A deeply nested marker edit invalidates the previously compiled schedule.
    set(&mut engine, first, "time_ms", ParamValue::Float(5.0));
    set(&mut engine, layer, "seek_policy", ParamValue::Enum("OnPlayback".into()));
    let cues = child(&engine, root, "cues");
    let pause = create(&mut engine, cues, "cue", &[("time_ms", 8.0)]);
    set(&mut engine, pause, "action", ParamValue::Enum("Pause".into()));
    engine.clear_ui_event_log();
    set(&mut engine, root, "play", ParamValue::Trigger());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while read_float(&engine, root, "position_ms") != 8.0 && std::time::Instant::now() < deadline {
        engine.run_tick(std::time::Duration::from_millis(20)).unwrap();
    }
    assert_eq!(read_float(&engine, root, "position_ms"), 8.0);
    assert_eq!(pulses(&engine, root, &hits), [hits[0]]);
}

#[test]
fn fps_edits_align_nested_timing_and_undo_in_one_step() {
    let seq = SequenceNode::new();
    let uuid = seq.node_data().meta.uuid;
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    engine.add_node(seq.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
    assert_eq!(read_fps(&engine, root), 60);
    let group = create(&mut engine, root, "group", &[]);
    let row = create(&mut engine, group, "video", &[]);
    let block = create(&mut engine, row, "block", &[("start_ms", 21.), ("length_ms", 1.)]);
    let triggers = create(&mut engine, group, "triggers", &[]);
    let marker = create(&mut engine, triggers, "trigger", &[("time_ms", 23.)]);
    let layer = create(&mut engine, group, "curve", &[]);
    let key = engine
        .nodes
        .iter()
        .find(|(_, n)| n.get_type() == "animation_curve_key")
        .unwrap()
        .0;
    set(&mut engine, key, "position", ParamValue::Float(0.048));
    set(&mut engine, root, "position_ms", ParamValue::Float(19.2));
    let frame = 1000. / 60.;
    assert_eq!(read_float(&engine, root, "position_ms"), frame);
    assert_eq!(read_float(&engine, block, "start_ms"), frame);
    assert_eq!(read_float(&engine, block, "length_ms"), frame);
    assert_eq!(read_float(&engine, marker, "time_ms"), frame);
    assert_eq!(read_float(&engine, key, "position"), 3. / 60.);
    set(&mut engine, root, "fps", ParamValue::Int(25));
    assert_eq!(read_float(&engine, block, "start_ms"), 0.);
    assert_eq!(read_float(&engine, block, "length_ms"), 40.);
    assert_eq!(read_float(&engine, key, "position"), 0.04);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(read_fps(&engine, root), 60);
    assert_eq!(read_float(&engine, key, "position"), 0.05);
    assert_eq!(read_float(&engine, marker, "time_ms"), frame);
    assert_eq!(read_float(&engine, block, "length_ms"), frame);
    assert!(engine.nodes.get(layer).is_some());
    set(&mut engine, root, "fps", ParamValue::Int(30));
    let fractional = create(&mut engine, row, "block", &[]);
    let value = read_float(&engine, fractional, "length_ms");
    assert!((value - 1000.).abs() < 1e-8, "default block length was {value}");
    let cues = child(&engine, root, "cues");
    let cue = create(&mut engine, cues, "cue", &[("time_ms", 1000.)]);
    assert!((read_float(&engine, cue, "time_ms") - 1000.).abs() < 1e-8);
    let json = to_sparse_project_json_pretty(&engine).unwrap();
    let restored = from_sparse_project_json::<TestNode>(&json).unwrap();
    let cue_id = restored
        .node_id_by_uuid(engine.nodes.get(cue).unwrap().node_data().meta.uuid)
        .unwrap();
    assert!((read_float(&restored, cue_id, "time_ms") - 1000.).abs() < 1e-8);
}

#[test]
fn legacy_fractional_fps_is_rounded_on_load() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let sequence = SequenceNode::new();
    let uuid = sequence.node_data().meta.uuid;
    engine.add_node(sequence.into(), None);
    engine.apply_edits().unwrap();
    let seq = engine.node_id_by_uuid(uuid).unwrap();
    set(&mut engine, seq, "fps", ParamValue::Int(25));
    let mut document: serde_json::Value =
        serde_json::from_str(&to_sparse_project_json_pretty(&engine).unwrap()).unwrap();
    let fields = document["root"]["children"][0]["children"].as_array_mut().unwrap();
    let rate = fields.iter_mut().find(|r| r["meta"]["decl_id"] == "fps").unwrap();
    rate["data"] = serde_json::json!({"value":{"Float":59.94}});
    let float_project = from_sparse_project_json::<TestNode>(&document.to_string()).unwrap();
    assert_eq!(
        read_fps(&float_project, float_project.node_id_by_uuid(uuid).unwrap()),
        60
    );
    let fields = document["root"]["children"][0]["children"].as_array_mut().unwrap();
    let rate = fields.iter_mut().find(|r| r["meta"]["decl_id"] == "fps").unwrap();
    rate["meta"]["decl_id"] = "frame_rate_numerator".into();
    rate["data"] = serde_json::json!({"value":{"Int":30000}});
    let mut denominator = rate.clone();
    denominator["uuid"] = uuid::Uuid::new_v4().to_string().into();
    denominator["meta"]["decl_id"] = "frame_rate_denominator".into();
    denominator["data"] = serde_json::json!({"value":{"Int":1001}});
    fields.push(denominator);
    let restored = from_sparse_project_json::<TestNode>(&document.to_string()).unwrap();
    assert_eq!(read_fps(&restored, restored.node_id_by_uuid(uuid).unwrap()), 30);
}
