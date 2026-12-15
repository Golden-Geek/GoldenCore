#[path = "fixtures/extension_catalog.rs"]
#[allow(dead_code)]
mod fixture;

use std::collections::BTreeMap;

use fixture::CatalogNode;
use golden_core::{
    app::{create_new_project_engine, load_sparse_project_file},
    application::{ProductionRuntime, ProjectReplacement, ProjectSaveRequest},
    extensions::{ArchiveLimits, DiagnosticCode, ExtensionChange, PackageArtifact, PackageStore},
    node::{Node, NodeId, NodeReference, NodeUuid},
    parameter::{ParamValue, ParameterEventBehaviour},
    ui_sync::{UiEditIntent, UiNodeDataDto, UiNodeDto, UiProjectFileSpec},
};
use serde_json::json;

const TYPE: &str = "blueprint::extensions::authored::fixture.authored:level";

fn artifact(version: &str, schema: u32) -> PackageArtifact {
    let manifest = serde_json::from_value(json!({
        "format": "golden.package/1", "sdkAbi": 1, "id": "fixture.authored",
        "name": "Authored fixture", "version": version,
        "authoredTypes": [{
            "id": "fixture.authored:level", "schema": schema, "label": "Level",
            "fields": [
                {"id": "value", "label": "Value", "definition": {"kind": "parameter", "default": {"Int": 3}}},
                {"id": "choice", "label": "Choice", "definition": {"kind": "parameter",
                    "default": {"Enum": "default"}, "constraints": {"enum_domain": "Open"}}},
                {"id": "group", "label": "Settings", "definition": {"kind": "folder", "fields": [
                    {"id": "target", "label": "Target", "definition": {"kind": "parameter",
                     "default": ParamValue::Reference(NodeReference::empty())}}
                ]}},
                {"id": "taps", "label": "Taps", "definition": {"kind": "collection", "minRows": 1, "maxRows": 3,
                    "fields": [{"id": "amount", "label": "Amount", "definition": {"kind":"parameter","default":{"Float": 0.5}}}]}}
            ]
        }]
    })).unwrap();
    PackageArtifact::pack(manifest, BTreeMap::new(), ArchiveLimits::default()).unwrap()
}

fn create(parent: NodeId, node_type: &str, label: &str) -> UiEditIntent {
    UiEditIntent::CreateUserItem {
        parent,
        node_type: node_type.into(),
        label: Some(label.into()),
        initial_params: Vec::new(),
    }
}

fn edit(runtime: &ProductionRuntime<CatalogNode>, intent: UiEditIntent) {
    let acknowledgement = runtime.apply_ui_transaction(intent, None).unwrap().acknowledgement;
    assert!(acknowledgement.success, "{acknowledgement:?}");
}

fn set(runtime: &ProductionRuntime<CatalogNode>, node: NodeId, value: ParamValue) {
    edit(
        runtime,
        UiEditIntent::SetParam {
            node,
            value,
            behaviour: ParameterEventBehaviour::Coalesce,
        },
    );
}

fn named(runtime: &ProductionRuntime<CatalogNode>, label: &str) -> UiNodeDto {
    runtime
        .read_model()
        .current_snapshot()
        .nodes
        .iter()
        .find(|node| node.meta.label == label)
        .unwrap_or_else(|| panic!("missing node {label}"))
        .clone()
}

fn child(runtime: &ProductionRuntime<CatalogNode>, parent: NodeId, decl: &str) -> UiNodeDto {
    let snapshot = runtime.read_model().current_snapshot();
    let owner = snapshot.nodes.iter().find(|node| node.node_id == parent).unwrap();
    snapshot
        .nodes
        .iter()
        .find(|node| owner.children.contains(&node.node_id) && node.decl_id.0.as_str() == decl)
        .unwrap_or_else(|| {
            panic!(
                "missing {decl} under {}. Children: {:?}",
                owner.meta.label,
                owner
                    .children
                    .iter()
                    .filter_map(|id| snapshot.nodes.iter().find(|node| node.node_id == *id))
                    .map(|node| (&node.meta.label, &node.decl_id))
                    .collect::<Vec<_>>()
            )
        })
        .clone()
}

fn value(node: UiNodeDto) -> ParamValue {
    match node.data {
        UiNodeDataDto::Parameter { param } => param.value.clone(),
        _ => panic!("{} is not a parameter", node.meta.label),
    }
}

#[test]
fn authored_shape_survives_ordinary_editing_and_reopen_without_the_definition() {
    let directory = tempfile::tempdir().unwrap();
    let mut engine = create_new_project_engine::<CatalogNode>().unwrap();
    let mut container: CatalogNode = fixture::Root::new().into();
    container.node_data_mut().meta.label = "Second catalog".into();
    engine.add_node(container, Some(engine.root));
    engine.apply_edits().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path().join("extensions"), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let original = manager.stage(artifact("1.0.0", 1).archive_bytes().to_vec()).unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: original.clone(),
        })
        .unwrap();
    let project_root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(project_root, TYPE, "Fixture Level"));
    let authored = named(&runtime, "Fixture Level");
    let authored_id = authored.node_id;
    let identity = runtime
        .capture_app(move |engine| engine.authored_extension_type(authored_id).cloned())
        .unwrap()
        .unwrap();
    assert_eq!(identity.schema.get(), 1);
    let destination = named(&runtime, "Second catalog");
    edit(
        &runtime,
        UiEditIntent::MoveNode {
            node: authored_id,
            new_parent: destination.node_id,
            new_prev_sibling: None,
        },
    );
    assert!(named(&runtime, "Second catalog").children.contains(&authored_id));
    let level = child(&runtime, authored_id, "value");
    let choice = child(&runtime, authored_id, "choice");
    let group = child(&runtime, authored_id, "group");
    let reference = child(&runtime, group.node_id, "target");
    let collection = child(&runtime, authored_id, "taps");
    assert_eq!(group.node_type, "folder");
    assert!(!group.meta.can_be_disabled);
    assert_eq!(collection.node_type, "folder");
    assert_eq!(collection.children.len(), 1);
    assert!(!collection.meta.can_be_disabled);
    set(&runtime, level.node_id, ParamValue::Int(7));
    set(
        &runtime,
        choice.node_id,
        ParamValue::Enum("studio.levels:retired".into()),
    );
    set(
        &runtime,
        reference.node_id,
        ParamValue::Reference(NodeReference::new(level.uuid)),
    );
    edit(
        &runtime,
        UiEditIntent::DuplicateNode {
            source: authored_id,
            new_parent: project_root,
            new_prev_sibling: None,
            initial_params: Vec::new(),
        },
    );
    let snapshot = runtime.read_model().current_snapshot();
    let duplicate = snapshot
        .nodes
        .iter()
        .find(|node| node.uuid != authored.uuid && node.user_item_kind == authored.user_item_kind)
        .unwrap();
    let duplicate_level = child(&runtime, duplicate.node_id, "value");
    let duplicate_reference = child(&runtime, child(&runtime, duplicate.node_id, "group").node_id, "target");
    assert_ne!(duplicate_level.uuid, level.uuid);
    assert_eq!(value(duplicate_level.clone()), ParamValue::Int(7));
    let ParamValue::Reference(target) = value(duplicate_reference) else {
        panic!("expected reference")
    };
    assert_eq!(target.uuid, duplicate_level.uuid);
    edit(
        &runtime,
        UiEditIntent::RemoveNode {
            node: duplicate.node_id,
        },
    );
    edit(&runtime, UiEditIntent::Undo);
    assert!(
        runtime
            .read_model()
            .current_snapshot()
            .nodes
            .iter()
            .any(|node| node.uuid == duplicate.uuid)
    );
    edit(&runtime, UiEditIntent::Redo);
    assert!(
        !runtime
            .read_model()
            .current_snapshot()
            .nodes
            .iter()
            .any(|node| node.uuid == duplicate.uuid)
    );

    let wrong = manager.stage(artifact("2.0.0", 2).archive_bytes().to_vec()).unwrap();
    assert_eq!(
        manager
            .apply(ExtensionChange::Enable {
                selection: wrong.clone()
            })
            .unwrap_err()
            .code,
        DiagnosticCode::Deferred
    );
    assert_eq!(availability(&runtime, authored.uuid), Ok(()));
    let path = directory.path().join("authored.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    manager
        .apply(ExtensionChange::Disable {
            package: original.package.clone(),
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<CatalogNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec {
                current_path: Some(path.to_string_lossy().into()),
                ..Default::default()
            },
            reason: "reopen authored object without its definition".into(),
            recover: false,
        })
        .unwrap();
    let reopened = named(&runtime, "Fixture Level");
    assert_eq!(reopened.uuid, authored.uuid);
    assert_eq!(
        value(child(&runtime, reopened.node_id, "choice")),
        ParamValue::Enum("studio.levels:retired".into())
    );
    let reopened_reference = child(&runtime, child(&runtime, reopened.node_id, "group").node_id, "target");
    let ParamValue::Reference(target) = value(reopened_reference) else {
        panic!("expected reference")
    };
    assert_eq!(target.uuid, level.uuid);
    assert_eq!(availability(&runtime, reopened.uuid), Err(DiagnosticCode::Unavailable));

    manager.apply(ExtensionChange::Enable { selection: wrong }).unwrap();
    assert_eq!(availability(&runtime, reopened.uuid), Err(DiagnosticCode::Unavailable));
    manager.apply(ExtensionChange::Enable { selection: original }).unwrap();
    assert_eq!(availability(&runtime, reopened.uuid), Ok(()));
}

fn availability(runtime: &ProductionRuntime<CatalogNode>, uuid: NodeUuid) -> Result<(), DiagnosticCode> {
    runtime
        .capture_app(move |engine| {
            let root = engine.node_id_by_uuid(uuid).unwrap();
            engine
                .authored_extension_lease(root)
                .map(|_| ())
                .map_err(|error| error.code)
        })
        .unwrap()
}
