use golden_core::{
    app::{ProjectLifecycle, from_sparse_project_json, to_sparse_project_json_pretty},
    application::apply_project_intent,
    engine::Engine,
    node::{DeclId, Folder, Node, NodeId},
    parameter::ParamValue,
    ui_sync::{UiCreateUserItemInitialParam, UiEditIntent},
};
use golden_timeline::nodes::*;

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
        Cue(CueNode),
    }
);
impl ProjectLifecycle for TestNode {}

fn set(engine: &mut Engine<TestNode>, parent: NodeId, key: &str, value: ParamValue) {
    let node = engine
        .nodes
        .iter()
        .find(|(_, child)| child.node_data().parent == Some(parent) && child.node_data().meta.decl_id.0 == key)
        .unwrap()
        .0;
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
    let cue = create(&mut engine, root, "cue", &[("time_ms", 19.0)]);
    set(&mut engine, cue, "action", ParamValue::Enum("Pause".into()));
    set(&mut engine, root, "next_cue", ParamValue::Trigger());
    let position = |engine: &Engine<TestNode>| match engine.nodes.get(root).unwrap() {
        TestNode::Sequence(node) => node.position_ns(),
        _ => unreachable!(),
    };
    assert_eq!(position(&engine), 19_000_000);
    set(&mut engine, root, "stop", ParamValue::Trigger());
    assert_eq!(position(&engine), 0);
    set(&mut engine, root, "position_ms", ParamValue::Float(18.9));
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
    set(&mut engine, root, "position_ms", ParamValue::Float(18.9));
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
fn nested_layer_and_initialized_block_survive_undo_redo_and_reopen() {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let sequence = SequenceNode::new();
    let uuid = sequence.node_data().meta.uuid;
    engine.add_node(sequence.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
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
    let cue = create(&mut engine, root, "cue", &[("time_ms", 500.5)]);
    let TestNode::Cue(cue_node) = engine.nodes.get(cue).unwrap() else {
        panic!()
    };
    assert_eq!(cue_node.cue().time, 500_500_000);
    let before = to_sparse_project_json_pretty(&engine).unwrap();
    let block = create(
        &mut engine,
        video,
        "block",
        &[("start_ms", 125.5), ("length_ms", 250.0), ("offset_ms", 99.0)],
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
        (125_500_000, 250_000_000, 99_000_000)
    );
}
