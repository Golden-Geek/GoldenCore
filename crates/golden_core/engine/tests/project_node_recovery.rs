use golden_engine::{
    app::{
        ProjectLifecycle, load_sparse_project_file_skipping_unreadable_nodes, load_sparse_project_file_with_ui_state,
        to_sparse_project_json_pretty_with_ui_state,
    },
    define_node_enum,
    engine::{Engine, ProjectLoadRecoveryStage, ProjectPersistenceError},
    node::{Folder, NodeUuid},
};
use serde_json::json;
use uuid::Uuid;

define_node_enum!(
    enum RecoveryTestNode {}
);

impl ProjectLifecycle for RecoveryTestNode {}

#[test]
fn primary_load_can_report_an_unreadable_subtree_without_rewriting_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("partial.noisette");
    let engine = Engine::new(RecoveryTestNode::from(Folder::new("root")));
    let ui_state = json!({ "selected_node_ids": [2] });
    let mut document: serde_json::Value =
        serde_json::from_str(&to_sparse_project_json_pretty_with_ui_state(&engine, Some(ui_state.clone())).unwrap())
            .unwrap();
    let unreadable = NodeUuid(Uuid::new_v4());
    let descendant = NodeUuid(Uuid::new_v4());
    let sibling = NodeUuid(Uuid::new_v4());
    document["root"]["children"] = json!([
        {
            "type": "future_branch",
            "uuid": unreadable,
            "meta": { "label": "Future branch" },
            "children": [{ "type": "folder", "uuid": descendant }]
        },
        { "type": "folder", "uuid": sibling }
    ]);
    let source = document.to_string();
    std::fs::write(&path, &source).unwrap();

    assert!(matches!(
        load_sparse_project_file_with_ui_state::<RecoveryTestNode, _>(&path),
        Err(ProjectPersistenceError::Codec { node_type, .. }) if node_type == "future_branch"
    ));
    let (loaded, saved_ui_state, report) =
        load_sparse_project_file_skipping_unreadable_nodes::<RecoveryTestNode, _>(&path).unwrap();
    assert_eq!(saved_ui_state, Some(ui_state));
    assert!(loaded.node_id_by_uuid(sibling).is_some());
    assert!(loaded.node_id_by_uuid(unreadable).is_none());
    assert!(loaded.node_id_by_uuid(descendant).is_none());
    let [problem] = report.problems.as_slice() else {
        panic!("expected exactly one problem: {report:?}");
    };
    assert_eq!(problem.stage, ProjectLoadRecoveryStage::NodeDecode);
    assert!(problem.message.contains("Future branch"));
    assert!(problem.message.contains("future_branch"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

    document["root"]["type"] = json!("unknown_root");
    std::fs::write(&path, document.to_string()).unwrap();
    assert!(load_sparse_project_file_skipping_unreadable_nodes::<RecoveryTestNode, _>(&path).is_err());
}
