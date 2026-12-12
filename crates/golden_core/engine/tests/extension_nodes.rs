use std::{path::PathBuf, sync::Arc};

use golden_engine::{
    app::{ProjectLifecycle, from_sparse_project_json, to_sparse_project_json_pretty},
    application::apply_project_intent,
    define_node_enum,
    edit::NodeTree,
    engine::Engine,
    extensions::{ExtensionNode, ExtensionNodeAvailability},
    node::{Folder, Node, NodeData, NodeId, NodeReference, UserContainerRules, UserCreatableItem},
    parameter::{ParamValue, Parameter},
    ui_sync::UiEditIntent,
};
use golden_extensions::{ExtensionDiscovery, ExtensionPackage, ExtensionStore, HostCapabilities};

struct TestManager {
    data: NodeData,
    catalog: Arc<ExtensionDiscovery>,
}

impl TestManager {
    fn new(catalog: Arc<ExtensionDiscovery>) -> Self {
        Self {
            data: NodeData::new("Extension Tools".into()),
            catalog,
        }
    }
}

impl Node for TestManager {
    fn node_data(&self) -> &NodeData {
        &self.data
    }
    fn node_data_mut(&mut self) -> &mut NodeData {
        &mut self.data
    }
    fn get_type(&self) -> &str {
        "fixture.extension_manager"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[ExtensionNode::NODE_TYPE]))
    }

    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        ExtensionNode::catalog_items(&self.catalog)
    }

    fn create_user_item_tree(&self, id: &str) -> Option<NodeTree> {
        ExtensionNode::create_catalog_item(&self.catalog, id)
    }

    fn project_create(node_type: &str) -> Option<Self> {
        (node_type == "fixture.extension_manager").then(|| Self::new(Arc::default()))
    }
}

define_node_enum!(
    enum TestNode {
        TestManager,
        ExtensionNode,
    }
);
impl ProjectLifecycle for TestNode {}

fn param(engine: &Engine<TestNode>, node: NodeId) -> &Parameter {
    engine.nodes.get(node).unwrap().as_any().downcast_ref().unwrap()
}

fn set(engine: &mut Engine<TestNode>, node: NodeId, value: ParamValue) -> bool {
    apply_project_intent(
        engine,
        UiEditIntent::SetParam {
            node,
            value,
            behaviour: Default::default(),
        },
    )
    .success
}

#[test]
fn installed_node_uses_catalog_history_and_lossless_offline_project_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let store = ExtensionStore::new(temp.path().join("installed"));
    let developer = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/extension-counter");
    let archive = temp.path().join("counter.golden-extension");
    ExtensionPackage::from_directory(&developer)
        .unwrap()
        .write_archive(&archive)
        .unwrap();
    let capabilities = HostCapabilities {
        apis: [("golden.extensions".into(), 1)].into(),
        ..Default::default()
    };
    let installed = store.install(&archive, &capabilities).unwrap();
    let catalog = Arc::new(store.discover(&capabilities, &[]).unwrap());

    let mut engine = Engine::<TestNode>::new(Folder::new("Root").into());
    let tools = TestManager::new(Arc::clone(&catalog));
    let manager_uuid = tools.data.meta.uuid;
    let reference = Parameter::new(
        "Pinned Counter",
        ParamValue::Reference(NodeReference::empty()),
        Default::default(),
    );
    let reference_uuid = reference.node_data().meta.uuid;
    engine.add_node(tools.into(), None);
    engine.add_node(reference.into(), None);
    engine.apply_edits().unwrap();
    let manager = engine.node_id_by_uuid(manager_uuid).unwrap();
    let reference = engine.node_id_by_uuid(reference_uuid).unwrap();
    let items = engine.catalog_creatable_items(manager);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "Counter");
    let ack = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent: manager,
            node_type: items[0].node_type.clone(),
            label: None,
            initial_params: Vec::new(),
        },
    );
    assert!(ack.success, "{ack:?}");
    let counter = ack.created_node.unwrap();
    let tree = engine.process_tree_snapshot();
    let folder = tree.find_child_by_decl_id(counter.node_id, "settings").unwrap();
    let count = tree.find_child_by_decl_id(folder, "settings/count").unwrap();
    let count_uuid = param(&engine, count).node_data().meta.uuid;
    assert!(!engine.nodes.get(folder).unwrap().node_data().meta.can_be_disabled);
    assert_eq!(param(&engine, count).value, ParamValue::Int(1));
    assert!(!set(&mut engine, count, ParamValue::Str("invalid".into())));

    let client_edit_id = "fixture-edit";
    assert!(
        apply_project_intent(
            &mut engine,
            UiEditIntent::BeginEdit {
                client_edit_id: client_edit_id.into(),
                label: Some("Change counter".into()),
            }
        )
        .success
    );
    assert!(set(&mut engine, count, ParamValue::Int(11)));
    assert_eq!(param(&engine, count).value, ParamValue::Int(10));
    assert!(set(&mut engine, count, ParamValue::Int(9)));
    assert!(
        apply_project_intent(
            &mut engine,
            UiEditIntent::EndEdit {
                client_edit_id: client_edit_id.into()
            }
        )
        .success
    );
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert_eq!(param(&engine, count).value, ParamValue::Int(1));
    assert!(apply_project_intent(&mut engine, UiEditIntent::Redo).success);
    assert_eq!(param(&engine, count).value, ParamValue::Int(9));
    assert!(set(
        &mut engine,
        reference,
        ParamValue::Reference(NodeReference::new(counter.uuid))
    ));

    let saved = to_sparse_project_json_pretty(&engine).unwrap();
    let offline = ExtensionStore::new(temp.path().join("missing"))
        .discover(&capabilities, &[])
        .unwrap();
    let reopened = from_sparse_project_json::<TestNode>(&saved).unwrap();
    let counter_node = reopened
        .nodes
        .get(reopened.node_id_by_uuid(counter.uuid).unwrap())
        .unwrap();
    let identity = counter_node
        .as_any()
        .downcast_ref::<ExtensionNode>()
        .unwrap()
        .identity()
        .unwrap();
    assert_eq!(identity.id, "golden.fixture:counter");
    assert_eq!(
        identity.availability(&offline),
        ExtensionNodeAvailability::MissingPackage
    );
    let restored_count = reopened.node_id_by_uuid(count_uuid).unwrap();
    assert_eq!(param(&reopened, restored_count).value, ParamValue::Int(9));
    let restored_reference = reopened.node_id_by_uuid(reference_uuid).unwrap();
    let ParamValue::Reference(link) = &param(&reopened, restored_reference).value else {
        panic!("expected reference")
    };
    assert_eq!(link.uuid(), counter.uuid);
    assert_eq!(
        identity.availability(&store.discover(&capabilities, &[]).unwrap()),
        ExtensionNodeAvailability::Available
    );
    assert_eq!(saved, to_sparse_project_json_pretty(&reopened).unwrap());

    let path = installed.join("extension.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["nodes"][0]["schemaVersion"] = 2.into();
    std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let incompatible = store.discover(&capabilities, &[]).unwrap();
    assert_eq!(
        identity.availability(&incompatible),
        ExtensionNodeAvailability::IncompatibleSchema { installed: 2 }
    );
}
