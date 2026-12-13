use golden_engine as golden_core;
use golden_engine::{
    app::ProjectLifecycle,
    define_node_enum,
    edit::Edit,
    engine::Engine,
    node::{Folder, Node, NodeId},
    parameter::{ParamValue, ParameterEventBehaviour},
    process_ctx::ProcessCtx,
};

#[golden_engine::node("history_feedback_test")]
#[children(
    strength: f64 = 1.0;
    active: bool = false (read_only = true, transient_value = true);
)]
struct HistoryFeedbackNode {}

#[golden_engine::node("history_feedback_test", from_struct)]
impl Node for HistoryFeedbackNode {
    fn on_param_change(&mut self, ctx: &mut ProcessCtx, node: NodeId, _: ParamValue) {
        if node == self.strength.id() {
            let active = self.strength.get() > 0.0;
            ctx.set_param_feedback_from(self.id(), self.active.id(), active.then_some(ParamValue::Bool(true)));
        }
    }
}

define_node_enum!(
    enum FeedbackNode {
        HistoryFeedback(HistoryFeedbackNode),
    }
);
impl ProjectLifecycle for FeedbackNode {}

#[test]
fn history_parameter_callbacks_republish_runtime_feedback_after_commit() {
    let mut engine = Engine::<FeedbackNode>::new(Folder::new("root").into());
    engine.add_node(HistoryFeedbackNode::new().into(), None);
    engine.settle_edit_notifications(8).unwrap();
    let owner = engine.nodes.get(engine.root).unwrap().node_data().first_child.unwrap();
    let FeedbackNode::HistoryFeedback(node) = engine.nodes.get(owner).unwrap() else {
        panic!()
    };
    let (strength, active) = (node.strength.id(), node.active.id());
    engine.edits.push(Edit::SetParam {
        node: strength,
        value: ParamValue::Float(0.0),
        behaviour: ParameterEventBehaviour::Append,
    });
    engine.settle_edit_notifications(8).unwrap();
    assert_eq!(live(&engine, active), ParamValue::Bool(false));

    assert!(engine.undo().unwrap());
    engine.settle_edit_notifications(8).unwrap();
    assert_eq!(live(&engine, active), ParamValue::Bool(true));
    assert!(engine.redo().unwrap());
    engine.settle_edit_notifications(8).unwrap();
    assert_eq!(live(&engine, active), ParamValue::Bool(false));
}

fn live(engine: &Engine<FeedbackNode>, id: NodeId) -> ParamValue {
    engine.nodes.get(id).unwrap().engine_param_snapshot().unwrap().value
}
