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
    let TestNode::Block(node) = reopened.nodes.get(reopened.node_id_by_uuid(block_id).unwrap()).unwrap() else {
        panic!()
    };
    let block = node.block();
    assert_eq!(
        (block.start, block.length, block.source_offset),
        (125_500_000, 250_000_000, 99_000_000)
    );
}
