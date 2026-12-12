use std::{path::PathBuf, sync::Arc};

use golden_engine::{
    app::{ProjectLifecycle, from_sparse_project_json, to_sparse_project_json_pretty},
    application::apply_project_intent,
    define_node_enum,
    engine::Engine,
    extensions::{APPEND_RECORD_OPERATION, ExtensionNode, ExtensionNodeAvailability, RECORDS_NAMESPACE},
    node::{Folder, Node, NodeData, NodeId, NodeReference, NodeUuid, UserContainerRules},
    parameter::{ParamValue, Parameter},
    ui_sync::{UiAppendExtensionRecord, UiEditIntent, UiExtensionRecord},
};
use golden_extensions::{ExtensionPackage, ExtensionStore, HostCapabilities};

struct TestManager {
    data: NodeData,
}

impl TestManager {
    fn new() -> Self {
        Self {
            data: NodeData::new("Extension Tools".into()),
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

    fn project_create(node_type: &str) -> Option<Self> {
        (node_type == "fixture.extension_manager").then(Self::new)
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
    engine.set_extension_discovery(Some(catalog));
    let tools = TestManager::new();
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
    assert!(engine.catalog_creatable_items(engine.root).is_empty());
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

#[test]
fn extension_records_use_typed_children_and_commit_as_one_history_entry() {
    let scratch = tempfile::tempdir().unwrap();
    let developer = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/extension-counter");
    let store = ExtensionStore::new(scratch.path().join("installed"));
    let capabilities = HostCapabilities {
        apis: [("golden.extensions".into(), 1)].into(),
        ..Default::default()
    };
    let discovery = Arc::new(store.discover(&capabilities, &[developer]).unwrap());
    let mut engine = Engine::<TestNode>::new(TestManager::new().into());
    engine.set_extension_discovery(Some(discovery.clone()));
    let root = engine.root;
    let ack = apply_project_intent(
        &mut engine,
        UiEditIntent::CreateUserItem {
            parent: root,
            node_type: "extension:golden.fixture:counter".into(),
            label: None,
            initial_params: Vec::new(),
        },
    );
    let owner = ack.created_node.expect("Counter creation");
    let tree = engine.process_tree_snapshot();
    let history = tree.find_child_by_decl_id(owner.node_id, "history").unwrap();
    let batches = tree.find_child_by_decl_id(history, "history/batches").unwrap();
    assert!(tree.child_ids_slice(batches).is_empty());

    let point = ParamValue::Vec3(0.25, 0.5, 0.75);
    let valid = UiExtensionRecord {
        values: [("amount".into(), ParamValue::Int(7))].into(),
        collections: [(
            "samples".into(),
            vec![
                UiExtensionRecord {
                    values: [("point".into(), point.clone())].into(),
                    ..Default::default()
                },
                UiExtensionRecord::default(),
            ],
        )]
        .into(),
    };
    let append = |engine: &mut Engine<TestNode>, collection: &str, record: UiExtensionRecord| {
        apply_project_intent(
            engine,
            UiEditIntent::InvokeAppOperation {
                namespace: RECORDS_NAMESPACE.into(),
                operation: APPEND_RECORD_OPERATION.into(),
                payload: serde_json::to_value(UiAppendExtensionRecord {
                    target: owner.uuid,
                    collection: collection.into(),
                    record,
                })
                .unwrap(),
            },
        )
    };
    assert!(!append(&mut engine, "history", valid.clone()).success);
    let mut invalid = valid.clone();
    invalid.values.insert("amount".into(), ParamValue::Float(7.0));
    assert!(!append(&mut engine, "history/batches", invalid).success);
    let mut invalid_samples = valid.clone();
    invalid_samples.collections.get_mut("samples").unwrap()[1]
        .values
        .insert("missing".into(), point.clone());
    assert!(!append(&mut engine, "history/batches", invalid_samples).success);
    assert!(engine.process_tree_snapshot().child_ids_slice(batches).is_empty());
    let ack = append(&mut engine, "history/batches", valid.clone());
    assert!(ack.success, "{ack:?}");
    let row_uuid: NodeUuid = serde_json::from_value(ack.result.unwrap().value["uuid"].clone()).unwrap();
    let check_row = |engine: &Engine<TestNode>| {
        let row = engine.node_id_by_uuid(row_uuid).expect("record");
        let tree = engine.process_tree_snapshot();
        let amount = tree.find_child_by_decl_id(row, "amount").unwrap();
        let samples = tree.find_child_by_decl_id(row, "samples").unwrap();
        assert_eq!(param(engine, amount).value, ParamValue::Int(7));
        assert_eq!(param(engine, amount).default_value, ParamValue::Int(3));
        assert!(!engine.nodes.get(samples).unwrap().node_data().meta.can_be_disabled);
        let sample_values: Vec<_> = tree
            .child_ids_slice(samples)
            .iter()
            .map(|sample| {
                let field = tree.find_child_by_decl_id(*sample, "point").unwrap();
                param(engine, field).value.clone()
            })
            .collect();
        assert_eq!(sample_values, [point.clone(), ParamValue::Vec3(0.0, 0.0, 1.0)]);
    };
    check_row(&engine);
    assert!(apply_project_intent(&mut engine, UiEditIntent::Undo).success);
    assert!(engine.node_id_by_uuid(row_uuid).is_none());
    assert!(engine.process_tree_snapshot().child_ids_slice(batches).is_empty());
    assert!(apply_project_intent(&mut engine, UiEditIntent::Redo).success);
    check_row(&engine);

    assert!(append(&mut engine, "history/batches", valid.clone()).success);
    assert!(!append(&mut engine, "history/batches", valid.clone()).success);
    assert_eq!(engine.process_tree_snapshot().child_ids_slice(batches).len(), 2);

    let project = to_sparse_project_json_pretty(&engine).unwrap();
    let mut offline = from_sparse_project_json::<TestNode>(&project).unwrap();
    check_row(&offline);
    assert!(!append(&mut offline, "history/batches", valid).success);
    assert_eq!(project, to_sparse_project_json_pretty(&offline).unwrap());
}
