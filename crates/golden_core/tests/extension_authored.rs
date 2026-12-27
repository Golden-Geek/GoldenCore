#[path = "fixtures/extension_catalog.rs"]
#[allow(dead_code)]
mod fixture;
#[path = "extension_authored/structural.rs"]
mod structural;

use std::collections::BTreeMap;

use fixture::CatalogNode;
use golden_core::{
    app::{create_new_project_engine, load_sparse_project_file},
    application::{ProductionRuntime, ProjectReplacement, ProjectSaveRequest, UiClientLease},
    extensions::{
        AUTHORED_ITEM_KIND, ArchiveLimits, AuthoredDefinition, DiagnosticCode, ExtensionChange, ExtensionViewRequest,
        ExtensionViewportGestureRequest, PackageArtifact, PackageManifest, PackageStore, PermissionKind,
        PermissionScope, WireCounter,
    },
    node::{DeclId, Folder, Node, NodeId, NodeReference, NodeUuid, UserNodeRole},
    parameter::{ParamValue, ParameterConstraints, ParameterEventBehaviour, RangeConstraint},
    ui_sync::{
        UiCreateUserItemInitialParam, UiDuplicateNodeSpec, UiEditIntent, UiNodeDataDto, UiNodeDto, UiProjectFileSpec,
    },
};
use serde_json::json;

const TYPE: &str = "blueprint::extensions::authored::fixture.authored:level";
const ROW: &str = "golden.extension.row";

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
                    "fields": [
                        {"id": "amount", "label": "Amount", "definition": {"kind":"parameter","default":{"Float": 0.5}}},
                        {"id": "points", "label": "Points", "definition": {"kind": "collection", "maxRows": 2, "fields": [
                            {"id": "active", "label": "Active", "definition": {"kind": "parameter", "default": {"Bool": true}}}
                        ]}}
                    ]}},
                {"id": "spares", "label": "Spares", "definition": {"kind": "collection", "maxRows": 3,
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
fn installed_packages_complete_compatible_settings_when_reopening_a_project() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    let packages = [
        ("fixture.monitor", "Monitor", false),
        ("fixture.canvas", "Canvas", true),
    ];
    let package = |id: &str, label: &str, nested: bool, upgrade: bool| {
        let mut fields = vec![json!({
            "id": "level", "label": "Level", "definition": {"kind": "parameter", "default": {"Int": 3}}
        })];
        if upgrade {
            fields.push(json!({
                "id": "input", "label": "Input", "required": false, "compatibleAddition": true,
                "definition": {"kind": "parameter", "default": ParamValue::Reference(NodeReference::empty())}
            }));
        }
        fields.push(json!({
            "id": "monitor", "label": "Monitoring", "required": false, "compatibleAddition": true,
            "definition": {"kind": "parameter", "default": {"Bool": false}}
        }));
        if upgrade {
            fields.push(json!({
                "id": "quality", "label": "Quality", "required": false, "compatibleAddition": true,
                "definition": {"kind": "folder", "fields": [{
                    "id": "samples", "label": "Samples", "definition": {"kind": "parameter", "default": {"Int": 4}}
                }]}
            }));
        }
        if nested {
            fields = vec![json!({
                "id": "surface", "label": "Surface", "definition": {"kind": "folder", "fields": fields}
            })];
        }
        let manifest = serde_json::from_value(json!({
            "format": "golden.package/1", "sdkAbi": 1, "id": id, "name": label,
            "version": if upgrade { "1.1.0" } else { "1.0.0" },
            "authoredTypes": [{"id": format!("{id}:settings"), "schema": 1, "label": label, "fields": fields}]
        }))
        .unwrap();
        PackageArtifact::pack(manifest, BTreeMap::new(), ArchiveLimits::default()).unwrap()
    };
    let parent = |label, nested| {
        let authored = named(&runtime, label);
        if nested {
            child(&runtime, authored.node_id, "surface")
        } else {
            authored
        }
    };
    let mut identities = Vec::new();
    for (id, label, nested) in packages {
        let old = package(id, label, nested, false);
        let selection = manager.stage(old.archive_bytes().to_vec()).unwrap();
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
        edit(
            &runtime,
            create(root, &format!("blueprint::extensions::authored::{id}:settings"), label),
        );
        let folder = parent(label, nested);
        let level = child(&runtime, folder.node_id, "level");
        let monitor = child(&runtime, folder.node_id, "monitor");
        set(&runtime, level.node_id, ParamValue::Int(17));
        set(&runtime, monitor.node_id, ParamValue::Bool(true));
        identities.push([folder.uuid, level.uuid, monitor.uuid]);
    }

    let reload = |path| {
        runtime
            .replace_project(ProjectReplacement {
                engine: load_sparse_project_file::<CatalogNode, _>(path).unwrap(),
                project_file: UiProjectFileSpec::default(),
                reason: "reopen settings".into(),
                recover: false,
            })
            .unwrap();
    };
    let save = |path: &std::path::Path| {
        runtime
            .save_project(ProjectSaveRequest {
                path: path.to_string_lossy().into(),
                ui_state: None,
            })
            .unwrap();
    };
    let original = directory.path().join("original.json");
    save(&original);
    for (id, label, nested) in packages {
        let update = package(id, label, nested, true);
        let selection = manager.stage(update.archive_bytes().to_vec()).unwrap();
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
    }
    reload(&original);
    let inspect = || {
        packages
            .into_iter()
            .zip(&identities)
            .map(|((_, label, nested), &[folder_id, level_id, monitor_id])| {
                let folder = parent(label, nested);
                let level = child(&runtime, folder.node_id, "level");
                let monitor = child(&runtime, folder.node_id, "monitor");
                let input = child(&runtime, folder.node_id, "input");
                let quality = child(&runtime, folder.node_id, "quality");
                let samples = child(&runtime, quality.node_id, "samples");
                assert_eq!(
                    folder.children,
                    [level.node_id, monitor.node_id, input.node_id, quality.node_id]
                );
                assert!(!quality.meta.can_be_disabled);
                assert_eq!(
                    [folder.uuid, level.uuid, monitor.uuid],
                    [folder_id, level_id, monitor_id]
                );
                assert_eq!(value(level), ParamValue::Int(17));
                assert_eq!(value(monitor), ParamValue::Bool(true));
                let added = [input.uuid, quality.uuid, samples.uuid];
                assert_eq!(value(input), ParamValue::Reference(NodeReference::empty()));
                assert_eq!(value(samples), ParamValue::Int(4));
                let node_id = named(&runtime, label).node_id;
                runtime
                    .capture_app(move |engine| {
                        engine.authored_extension_lease(node_id).unwrap();
                        assert!(engine.prepare_authored_settings_additions(node_id).unwrap().is_empty());
                    })
                    .unwrap();
                added
            })
            .collect::<Vec<_>>()
    };
    let added = inspect();
    let upgraded = directory.path().join("upgraded.json");
    save(&upgraded);
    reload(&upgraded);
    assert_eq!(inspect(), added);
}

#[test]
fn ordinary_folder_authored_item_admission_survives_reload() {
    let mut folder = Folder::new("Package Items");
    let legacy = folder.project_encode_data().unwrap();
    assert!(!folder.user_container_accepts_item("folder", AUTHORED_ITEM_KIND));
    folder.allow_authored_items();
    let saved = folder.project_encode_data().unwrap();
    let mut restored = Folder::new("Project Root");
    restored.project_decode_data(&saved).unwrap();
    assert!(restored.user_container_accepts_item("folder", AUTHORED_ITEM_KIND));
    restored.project_decode_data(&legacy).unwrap();
    assert!(!restored.user_container_accepts_item("folder", AUTHORED_ITEM_KIND));
    let mut closed = Folder::new_schema_owned("Fixed Fields");
    closed.allow_authored_items();
    assert!(!closed.user_container_accepts_item("folder", AUTHORED_ITEM_KIND));
}

#[test]
fn authored_curve_rows_use_native_editable_keys() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let mut definition = serde_json::to_value(artifact("1.0.0", 1).manifest()).unwrap();
    let fields = definition["authoredTypes"][0]["fields"][3]["definition"]["fields"]
        .as_array_mut()
        .unwrap();
    fields.push(
        json!({"id":"response","label":"Response","definition":{"kind":"curve","canBeDisabled":true,"enabled":false}}),
    );
    let package = PackageArtifact::pack(
        serde_json::from_value::<PackageManifest>(definition).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(root, TYPE, "Instrument"));
    let curve = named(&runtime, "Response");
    assert_eq!(curve.node_type, "animation_curve");
    assert!(curve.meta.can_be_disabled && !curve.meta.enabled);
    let keys = runtime
        .read_model()
        .current_snapshot()
        .nodes
        .iter()
        .filter(|n| curve.children.contains(&n.node_id) && n.node_type == "animation_curve_key")
        .map(|n| n.node_id)
        .collect::<Vec<_>>();
    assert_eq!(keys.len(), 2);
    let sample = || child(&runtime, keys[0], "value");
    set(&runtime, sample().node_id, ParamValue::Float(0.35));
    assert_eq!(value(sample()), ParamValue::Float(0.35));
}

#[test]
fn starter_rows_allow_empty_collections_and_opt_in_to_enablement() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let mut definition = serde_json::to_value(artifact("1.0.0", 1).manifest()).unwrap();
    let taps = &mut definition["authoredTypes"][0]["fields"][3]["definition"];
    taps["minRows"] = json!(0);
    taps["initialRows"] = json!(1);
    taps["rowCanBeDisabled"] = json!(true);
    let package = PackageArtifact::pack(
        serde_json::from_value::<PackageManifest>(definition).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(root, TYPE, "Fixture Level"));
    let owner = named(&runtime, "Fixture Level");
    let taps = || child(&runtime, owner.node_id, "taps");
    assert!(!taps().meta.can_be_disabled);
    assert_eq!(taps().children.len(), 1);
    let initial = named(&runtime, "Row 1");
    assert!(initial.meta.can_be_disabled && initial.meta.enabled);
    edit(&runtime, UiEditIntent::RemoveNode { node: initial.node_id });
    assert!(taps().children.is_empty());
    edit(&runtime, create(taps().node_id, ROW, "Replacement"));
    let replacement = named(&runtime, "Replacement");
    assert!(replacement.meta.can_be_disabled && replacement.meta.enabled);
    let spares = child(&runtime, owner.node_id, "spares");
    edit(&runtime, create(spares.node_id, ROW, "Ordinary"));
    assert!(!named(&runtime, "Ordinary").meta.can_be_disabled);
    assert!(availability(&runtime, owner.uuid).is_ok());
}

#[test]
fn nested_initializers_and_clear_commit_as_single_ordered_edits() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let mut definition = serde_json::to_value(artifact("1.0.0", 1).manifest()).unwrap();
    let taps = &mut definition["authoredTypes"][0]["fields"][3]["definition"];
    taps["minRows"] = json!(0);
    taps["maxRows"] = json!(2);
    taps["rowCanBeDisabled"] = json!(true);
    taps["fields"][1]["definition"]["rowCanBeDisabled"] = json!(true);
    taps["fields"][1]["definition"]["minRows"] = json!(1);
    taps["fields"][1]["definition"]["fields"][0]["definition"] = json!({
        "kind": "parameter", "default": {"Float": 0.5},
        "constraints": {"range": {"kind": "uniform", "min": 0, "max": 1}, "policy": "Reject"}
    });
    let package = PackageArtifact::pack(
        serde_json::from_value::<PackageManifest>(definition).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(root, TYPE, "Drawing"));
    let drawing = || named(&runtime, "Drawing");
    let collection = || child(&runtime, drawing().node_id, "taps");
    let lookup = |id| {
        runtime
            .read_model()
            .current_snapshot()
            .nodes
            .iter()
            .find(|node| node.node_id == id)
            .unwrap()
            .clone()
    };
    let inspect = || {
        collection()
            .children
            .into_iter()
            .map(|id| {
                let row = lookup(id);
                assert!(row.meta.can_be_disabled && row.meta.enabled);
                let points = child(&runtime, id, "points")
                    .children
                    .into_iter()
                    .map(|point| {
                        assert!(lookup(point).meta.can_be_disabled);
                        value(child(&runtime, point, "active"))
                    })
                    .collect::<Vec<_>>();
                assert_eq!(row.user_role, UserNodeRole::ItemRoot);
                assert_eq!(value(child(&runtime, id, "amount")), ParamValue::Float(0.75));
                (row.uuid, points)
            })
            .collect::<Vec<_>>()
    };
    let send = |operation: &str, samples: Vec<ParamValue>| {
        runtime
            .apply_ui_transaction(
                UiEditIntent::InvokeAppOperation {
                    namespace: "catalog.authored-rows".into(),
                    operation: operation.into(),
                    payload: json!({"parent": collection().node_id, "samples": samples}),
                },
                None,
            )
            .unwrap()
            .acknowledgement
    };
    let history = || runtime.read_model().current_snapshot().history.undo_len;
    let before = history();
    for rejected in [
        vec![],
        vec![ParamValue::Float(0.5); 3],
        vec![ParamValue::Float(0.25), ParamValue::Float(2.0)],
        vec![ParamValue::Float(0.25), ParamValue::Int(1)],
    ] {
        assert!(!send("append", rejected).success);
        assert!(inspect().is_empty());
        assert_eq!(history(), before);
    }

    let first = vec![ParamValue::Float(0.25), ParamValue::Float(0.9)];
    let second = vec![ParamValue::Float(0.6)];
    assert!(send("append", first.clone()).success);
    assert!(send("append", second.clone()).success);
    assert_eq!(history(), before + 2);
    let drawn = inspect();
    assert_eq!(drawn[0].1, first);
    assert_eq!(drawn[1].1, second);
    assert!(!send("append", vec![ParamValue::Float(0.1)]).success);
    assert_eq!(inspect(), drawn);
    assert_eq!(history(), before + 2);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(inspect(), drawn[..1]);
    edit(&runtime, UiEditIntent::Redo);
    assert_eq!(inspect(), drawn);
    assert!(send("clear", vec![]).success);
    assert!(inspect().is_empty());
    assert_eq!(history(), before + 3);
    assert!(send("clear", vec![]).success);
    assert_eq!(history(), before + 3);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(inspect(), drawn);

    let path = directory.path().join("drawing.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    manager
        .apply(ExtensionChange::Disable {
            package: selection.package,
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<CatalogNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "reopen drawing without its package".into(),
            recover: false,
        })
        .unwrap();
    assert_eq!(inspect(), drawn);
    assert!(!send("clear", vec![]).success);
    assert_eq!(inspect(), drawn);
}

#[test]
fn viewport_gesture_is_bound_to_the_physical_connection_and_current_grants() {
    use ExtensionViewportGestureRequest::{Action, Begin, End, Update};
    use PermissionKind::{Command, ProjectRead, ProjectWrite};
    use golden_core::extensions::{ExtensionViewportActionInput, ExtensionViewportSample};

    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let mut definition = serde_json::to_value(artifact("1.0.0", 1).manifest()).unwrap();
    let fields = definition["authoredTypes"][0]["fields"].as_array_mut().unwrap();
    fields.push(json!({
        "id": "recording", "label": "Recording", "definition": {"kind": "folder", "fields": [
            {"id": "gain", "label": "Gain", "definition": {"kind": "parameter", "default": {"Float": 0.6}}},
            {"id": "takes", "label": "Takes", "definition": {"kind": "collection", "maxRows": 1, "fields": [
                {"id": "level", "label": "Level", "definition": {"kind": "parameter", "default": {"Float": 0.0}}},
                {"id": "knots", "label": "Knots", "definition": {"kind": "collection", "minRows": 1, "maxRows": 2, "fields": [
                    {"id": "xy", "label": "Position", "definition": {"kind": "parameter", "default": {"Vec2": [0.0, 0.0]}}},
                    {"id": "weight", "label": "Weight", "definition": {"kind": "parameter", "default": {"Float": 0.5},
                     "constraints": {"policy": "Reject", "range": {"kind": "uniform", "min": 0.0, "max": 0.95}}}}
                ]}}
            ]}}
        ]}
    }));
    definition["permissions"] = json!([
        {"kind": "projectRead", "scope": "meter", "required": true},
        {"kind": "command", "scope": "meter", "required": false},
        {"kind": "projectWrite", "scope": "meter", "required": false}
    ]);
    definition["views"] = json!([{
        "id": "meter", "label": "Meter", "target": "fixture.authored:level", "module": "ui/meter.js",
        "surface": "viewport", "fields": ["value"],
        "edits": [{"tool": "scale", "field": "value", "axis": "y", "min": 0, "max": 10}],
        "actions": [
            {"kind": "stroke", "id": "brush", "maxSamples": 2},
            {"kind": "command", "id": "clear", "label": "Clear"},
            {"kind": "stroke", "id": "record", "maxSamples": 2, "append": {
                "collection": ["recording", "takes"], "label": "Take",
                "copy": {"level": ["recording", "gain"]},
                "samples": {"collection": "knots", "fields": {"xy": "position", "weight": "pressure"}}
            }},
            {"kind": "command", "id": "erase-takes", "label": "Erase takes", "clear": ["recording", "takes"]}
        ]
    }]);
    let package = PackageArtifact::pack(
        serde_json::from_value::<PackageManifest>(definition).unwrap(),
        BTreeMap::from([("ui/meter.js".parse().unwrap(), b"export default () => null;".to_vec())]),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
    let scope = |kind| PermissionScope {
        kind,
        scope: "meter".parse().unwrap(),
    };
    manager
        .approve_activation(
            &selection,
            manager.status().epoch,
            &[scope(ProjectRead), scope(Command), scope(ProjectWrite)].into(),
        )
        .unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(root, TYPE, "Fixture Level"));
    let item = named(&runtime, "Fixture Level");
    let project_generation = runtime.current_project_generation().get();
    let registry = runtime.extension_registry();
    let descriptor = registry.extension_views().next().unwrap();
    let mut view = ExtensionViewRequest {
        id: descriptor.id,
        target: item.uuid.0,
        target_node: WireCounter::new(item.node_id.0),
        attachment: None,
        generation: descriptor.generation,
        project_generation: WireCounter::new(project_generation),
        include_source: true,
    };
    view.attachment = Some(runtime.read_extension_view(view.clone()).unwrap().attachment);
    view.include_source = false;
    assert_eq!(
        runtime
            .capture_extension_view_command(view.clone(), |_, target| target)
            .unwrap(),
        item.node_id
    );
    let mut stale_command = view.clone();
    stale_command.attachment = Some(WireCounter::new(view.attachment.unwrap().get() + 1));
    assert!(
        runtime
            .capture_extension_view_command(stale_command, |_, _| unreachable!())
            .is_err()
    );
    let first = UiClientLease::new(Some("workbench"));
    let replacement = UiClientLease::new(Some("workbench"));
    let send = |client, request: ExtensionViewportGestureRequest| {
        let intent = UiEditIntent::InvokeAppOperation {
            namespace: "golden.extension-viewport".into(),
            operation: "gesture".into(),
            payload: serde_json::to_value(request).unwrap(),
        };
        runtime
            .submit_ui_client_transaction_batch(vec![intent], client, Some(project_generation), true)
            .unwrap()
            .wait()
            .unwrap()
            .transactions
            .pop()
            .unwrap()
            .acknowledgement
    };
    let begin = |gesture| Begin {
        gesture,
        view: view.clone(),
        tool: "scale".parse().unwrap(),
    };
    let authored_value = || value(child(&runtime, item.node_id, "value"));
    let original_undo = runtime.read_model().current_snapshot().history.undo_len;
    let stroke = |view, pressure: Vec<f64>| Action {
        view,
        action: "brush".parse().unwrap(),
        input: ExtensionViewportActionInput::Stroke {
            samples: pressure
                .into_iter()
                .map(|pressure| ExtensionViewportSample {
                    x: 0.1,
                    y: 0.2,
                    pressure,
                })
                .collect(),
        },
    };
    let clear = || Action {
        view: view.clone(),
        action: "clear".parse().unwrap(),
        input: ExtensionViewportActionInput::Command,
    };
    let mut stale = view.clone();
    stale.attachment = Some(WireCounter::new(0));
    assert_eq!(
        send(&first, stroke(stale, vec![0.9])).error_code.as_deref(),
        Some("stale_target")
    );
    for bad in [vec![0.4, 1.01], vec![0.4, 0.1, 0.4]] {
        let rejected = send(&first, stroke(view.clone(), bad));
        assert_eq!(rejected.error_code.as_deref(), Some("invalid_payload"));
        assert_eq!(rejected.history.undo_len, original_undo);
    }
    let drawn = send(&first, stroke(view.clone(), vec![0.4, 0.9]));
    assert!(drawn.success);
    assert_eq!(drawn.history.undo_len, original_undo + 1);
    assert_eq!(authored_value(), ParamValue::Int(9));
    let cleared = send(&first, clear());
    assert!(cleared.success);
    assert_eq!(cleared.history.undo_len, original_undo + 2);
    assert_eq!(authored_value(), ParamValue::Int(0));
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(authored_value(), ParamValue::Int(9));
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(authored_value(), ParamValue::Int(3));
    let recording = child(&runtime, item.node_id, "recording");
    let takes = || child(&runtime, recording.node_id, "takes");
    let record = |pressure| {
        let Action { view, input, .. } = stroke(view.clone(), pressure) else {
            unreachable!()
        };
        send(
            &first,
            Action {
                view,
                action: "record".parse().unwrap(),
                input,
            },
        )
    };
    let invalid = record(vec![0.4, 0.99]);
    assert_eq!(invalid.error_code.as_deref(), Some("rejected"));
    assert!(takes().children.is_empty());
    assert_eq!(invalid.history.undo_len, original_undo);
    let recorded = record(vec![0.4, 0.9]);
    assert!(recorded.success, "{recorded:?}");
    assert_eq!(recorded.history.undo_len, original_undo + 1);
    let take = takes().children[0];
    assert_eq!(value(child(&runtime, take, "level")), ParamValue::Float(0.6));
    let knots = child(&runtime, take, "knots").children;
    assert_eq!(knots.len(), 2);
    assert_eq!(value(child(&runtime, knots[0], "xy")), ParamValue::Vec2(0.1, 0.2));
    assert_eq!(value(child(&runtime, knots[1], "weight")), ParamValue::Float(0.9));
    let full = record(vec![0.5]);
    assert!(!full.success);
    assert_eq!(full.history.undo_len, recorded.history.undo_len);
    let erased = send(
        &first,
        Action {
            view: view.clone(),
            action: "erase-takes".parse().unwrap(),
            input: ExtensionViewportActionInput::Command,
        },
    );
    assert!(erased.success, "{erased:?}");
    assert_eq!(erased.history.undo_len, recorded.history.undo_len + 1);
    assert!(takes().children.is_empty());
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(takes().children, [take]);
    edit(&runtime, UiEditIntent::Undo);
    assert!(takes().children.is_empty());
    let gesture = "0c218c03-c8b4-4d95-9199-b5e807d0aa9c".parse().unwrap();
    assert!(send(&first, begin(gesture)).success);
    assert_eq!(send(&first, clear()).error_code.as_deref(), Some("deferred"));
    assert_eq!(
        send(
            &replacement,
            Update {
                gesture,
                x: 0.1,
                y: 0.9
            }
        )
        .error_code
        .as_deref(),
        Some("stale_target")
    );
    assert_eq!(
        send(&replacement, End { gesture }).error_code.as_deref(),
        Some("stale_target")
    );
    assert!(
        send(
            &first,
            Update {
                gesture,
                x: 0.2,
                y: 0.76
            }
        )
        .success
    );
    assert_eq!(authored_value(), ParamValue::Int(8));

    first.close();
    let next = "ebc3a721-313e-472e-a08c-578d061ee6b2".parse().unwrap();
    let takeover = send(&replacement, begin(next));
    assert!(takeover.success, "{takeover:?}");
    assert_eq!(takeover.history.undo_len, original_undo + 1);
    assert_eq!(
        send(&replacement, End { gesture }).error_code.as_deref(),
        Some("stale_target")
    );
    assert!(
        send(
            &replacement,
            Update {
                gesture: next,
                x: 0.9,
                y: 0.2
            }
        )
        .success
    );
    manager.revoke_grant(&selection, &scope(ProjectWrite)).unwrap();
    let updated = runtime.extension_registry().extension_views().next().unwrap();
    let current_view = ExtensionViewRequest {
        generation: updated.generation,
        ..view.clone()
    };
    assert!(matches!(
        runtime.capture_extension_view_command(current_view.clone(), |_, _| unreachable!()),
        Err(golden_core::application::ApplicationError::Extension(error))
            if error.code == golden_core::extensions::DiagnosticCode::PermissionDenied
    ));
    assert_eq!(
        send(&replacement, stroke(current_view, vec![0.9]))
            .error_code
            .as_deref(),
        Some("permission_denied")
    );
    assert!(updated.actions.is_empty());
    assert_eq!(
        send(
            &replacement,
            Update {
                gesture: next,
                x: 0.1,
                y: 0.9
            }
        )
        .error_code
        .as_deref(),
        Some("stale_target")
    );
    let snapshot = runtime.read_model().current_snapshot();
    assert!(!snapshot.history.active_edit_session);
    assert_eq!(snapshot.history.undo_len, original_undo + 2);
    assert_eq!(authored_value(), ParamValue::Int(2));
    assert!(
        runtime
            .extension_registry()
            .extension_views()
            .next()
            .unwrap()
            .editable_tools
            .is_empty()
    );
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(authored_value(), ParamValue::Int(8));
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(authored_value(), ParamValue::Int(3));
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
    let mut conflicting = artifact("1.0.1", 1).manifest().clone();
    let AuthoredDefinition::Parameter { default, .. } = &mut conflicting.authored_types[0].fields[0].definition else {
        panic!("expected numeric field");
    };
    *default = ParamValue::Int(9);
    let conflict = PackageArtifact::pack(conflicting, BTreeMap::new(), ArchiveLimits::default()).unwrap();
    let conflict = manager.stage(conflict.archive_bytes().to_vec()).unwrap();
    assert_eq!(
        manager
            .apply(ExtensionChange::Enable { selection: conflict })
            .unwrap_err()
            .code,
        DiagnosticCode::Conflict,
    );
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
    assert_eq!(
        unavailable_warning(&runtime, "Fixture Level").as_deref(),
        Some("extension definition is unavailable")
    );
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
    assert_eq!(
        unavailable_warning(&runtime, "Fixture Level").as_deref(),
        Some("extension definition is unavailable")
    );

    manager.apply(ExtensionChange::Enable { selection: wrong }).unwrap();
    assert_eq!(availability(&runtime, reopened.uuid), Err(DiagnosticCode::Unavailable));
    assert_eq!(
        unavailable_warning(&runtime, "Fixture Level").as_deref(),
        Some("the active definition has a different authored schema")
    );
    manager.apply(ExtensionChange::Enable { selection: original }).unwrap();
    assert_eq!(availability(&runtime, reopened.uuid), Ok(()));
    assert_eq!(unavailable_warning(&runtime, "Fixture Level"), None);
}

fn unavailable_warning(runtime: &ProductionRuntime<CatalogNode>, label: &str) -> Option<String> {
    named(runtime, label)
        .meta
        .presentation
        .warnings
        .into_iter()
        .find(|warning| warning.id == "golden.extension.unavailable")
        .and_then(|warning| warning.detail)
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

#[test]
fn ordinary_row_edits_enforce_bounds_and_scope_and_survive_absence() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path().join("extensions"), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(artifact("1.0.0", 1).archive_bytes().to_vec()).unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let project_root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(project_root, TYPE, "Fixture Level"));
    let owner = named(&runtime, "Fixture Level");
    let taps = || child(&runtime, owner.node_id, "taps");
    let collection = taps();
    let spare = child(&runtime, owner.node_id, "spares");
    assert!(
        collection
            .creatable_user_items
            .iter()
            .any(|entry| entry.node_type == ROW)
    );
    let initial = named(&runtime, "Row 1");
    assert_eq!(initial.user_role, UserNodeRole::ItemRoot);
    assert!(!initial.meta.can_be_disabled);
    reject_without_edit(&runtime, UiEditIntent::RemoveNode { node: initial.node_id });

    edit(
        &runtime,
        UiEditIntent::CreateUserItem {
            parent: collection.node_id,
            node_type: ROW.into(),
            label: Some("Accent".into()),
            initial_params: vec![UiCreateUserItemInitialParam {
                decl_id: DeclId("amount".into()),
                value: ParamValue::Float(0.75),
            }],
        },
    );
    let row = named(&runtime, "Accent");
    let amount = child(&runtime, row.node_id, "amount");
    assert_eq!(value(amount.clone()), ParamValue::Float(0.75));
    let points = child(&runtime, row.node_id, "points");
    edit(&runtime, create(points.node_id, ROW, "Emphasis"));
    let emphasis = named(&runtime, "Emphasis");
    assert_eq!(
        value(child(&runtime, emphasis.node_id, "active")),
        ParamValue::Bool(true)
    );
    reject_without_edit(
        &runtime,
        UiEditIntent::SetParamConstraints {
            node: amount.node_id,
            constraints: ParameterConstraints {
                range: Some(RangeConstraint::Uniform {
                    min: Some(0.0),
                    max: Some(1.0),
                }),
                ..Default::default()
            },
        },
    );
    let duplicate = |source, new_parent| UiEditIntent::DuplicateNode {
        source,
        new_parent,
        new_prev_sibling: None,
        initial_params: Vec::new(),
    };
    reject_without_edit(&runtime, duplicate(row.node_id, spare.node_id));
    reject_without_edit(
        &runtime,
        UiEditIntent::MoveNode {
            node: row.node_id,
            new_parent: spare.node_id,
            new_prev_sibling: None,
        },
    );
    reject_without_edit(
        &runtime,
        UiEditIntent::DuplicateNodes {
            nodes: [initial.node_id, row.node_id]
                .into_iter()
                .map(|source| UiDuplicateNodeSpec {
                    source,
                    new_parent: collection.node_id,
                    new_prev_sibling: None,
                    initial_params: Vec::new(),
                })
                .collect(),
            created_items: Vec::new(),
            dependent_items: Vec::new(),
        },
    );
    edit(&runtime, duplicate(row.node_id, collection.node_id));
    assert_eq!(taps().children.len(), 3);
    reject_without_edit(&runtime, create(collection.node_id, ROW, "Too many"));
    reject_without_edit(&runtime, duplicate(row.node_id, collection.node_id));
    reject_without_edit(&runtime, UiEditIntent::RemoveNodes { nodes: taps().children });
    reject_without_edit(&runtime, UiEditIntent::RemoveNode { node: amount.node_id });
    edit(
        &runtime,
        UiEditIntent::MoveNode {
            node: row.node_id,
            new_parent: collection.node_id,
            new_prev_sibling: None,
        },
    );
    assert_eq!(taps().children[0], row.node_id);
    edit(&runtime, UiEditIntent::RemoveNode { node: row.node_id });
    assert_eq!(taps().children.len(), 2);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(taps().children[0], row.node_id);
    assert_eq!(value(child(&runtime, row.node_id, "amount")), ParamValue::Float(0.75));
    edit(&runtime, UiEditIntent::Redo);
    assert_eq!(taps().children.len(), 2);
    edit(&runtime, UiEditIntent::Undo);

    let path = directory.path().join("rows.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    manager
        .apply(ExtensionChange::Disable {
            package: selection.package.clone(),
        })
        .unwrap();
    assert!(!taps().creatable_user_items.iter().any(|item| item.node_type == ROW));
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<CatalogNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "reopen bounded authored rows".into(),
            recover: false,
        })
        .unwrap();
    let reopened = named(&runtime, "Fixture Level");
    let reopened_taps = || child(&runtime, reopened.node_id, "taps");
    let rebound_row = named(&runtime, "Accent");
    assert_eq!(rebound_row.uuid, row.uuid);
    assert_eq!(reopened_taps().children[0], rebound_row.node_id);
    assert_eq!(
        value(child(&runtime, rebound_row.node_id, "amount")),
        ParamValue::Float(0.75)
    );
    reject_without_edit(&runtime, create(reopened_taps().node_id, ROW, "Unavailable"));
    edit(
        &runtime,
        UiEditIntent::RemoveNode {
            node: rebound_row.node_id,
        },
    );
    edit(&runtime, UiEditIntent::Undo);
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    assert_eq!(availability(&runtime, reopened.uuid), Ok(()));
    assert!(
        reopened_taps()
            .creatable_user_items
            .iter()
            .any(|item| item.node_type == ROW)
    );
}

fn reject_without_edit(runtime: &ProductionRuntime<CatalogNode>, intent: UiEditIntent) {
    let before = runtime.read_model().current_snapshot();
    let ack = runtime.apply_ui_transaction(intent, None).unwrap().acknowledgement;
    assert!(!ack.success, "unexpected success: {ack:?}");
    let after = runtime.read_model().current_snapshot();
    assert_eq!(after.history, before.history);
    assert_eq!(after.nodes, before.nodes);
}

#[test]
fn grouped_rows_use_one_collection_scope_through_history_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path().join("extensions"), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let mut definition = serde_json::to_value(artifact("1.0.0", 1).manifest()).unwrap();
    let taps = &mut definition["authoredTypes"][0]["fields"][3]["definition"];
    taps["minRows"] = json!(0);
    taps["folderDepth"] = json!(2);
    taps["initialRows"] = json!(1);
    taps["rowCanBeDisabled"] = json!(true);
    let package = PackageArtifact::pack(
        serde_json::from_value::<PackageManifest>(definition).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(root, TYPE, "Drawing"));
    let owner = || named(&runtime, "Drawing");
    let taps = || child(&runtime, owner().node_id, "taps");
    let group = |names: &[&str]| {
        runtime.apply_ui_transaction(UiEditIntent::InvokeAppOperation {
        namespace:"catalog.authored-rows".into(),operation:"group".into(),
        payload:json!({"parent":owner().node_id,"samples":names.iter().map(|n|ParamValue::Str(n.to_string())).collect::<Vec<_>>()}),
    },None).unwrap().acknowledgement
    };
    let original = taps().children;
    for invalid in [&["A/B/C"][..], &["A/ "], &["A", "A", "B", "C"]] {
        assert!(!group(invalid).success);
        assert_eq!(taps().children, original);
    }
    let ack = group(&["A/B", "C", "A/B"]);
    assert!(ack.success, "{ack:?}");
    assert!(availability(&runtime, owner().uuid).is_ok());
    let a = named(&runtime, "A");
    let b = named(&runtime, "B");
    let c = named(&runtime, "C");
    assert!(!a.meta.can_be_disabled && !b.meta.can_be_disabled);
    assert_eq!(taps().children, vec![a.node_id, c.node_id]);
    assert_eq!(a.children, vec![b.node_id]);
    assert_eq!(b.children.len(), 2);
    let rows = || {
        let id = taps().node_id;
        runtime
            .capture_app(move |engine| {
                engine
                    .authored_collection_rows(id)
                    .map(|row| row.node_data().meta.uuid)
                    .collect::<Vec<_>>()
            })
            .unwrap()
    };
    let first = rows();
    assert_eq!(first.len(), 3);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(taps().children, original);
    edit(&runtime, UiEditIntent::Redo);
    assert_eq!(rows(), first);
    let b = named(&runtime, "B");
    let c = named(&runtime, "C");
    let row = b.children[0];
    reject_without_edit(&runtime, create(b.node_id, ROW, "Over budget"));
    reject_without_edit(
        &runtime,
        UiEditIntent::DuplicateNode {
            source: row,
            new_parent: c.node_id,
            new_prev_sibling: None,
            initial_params: vec![],
        },
    );
    edit(
        &runtime,
        UiEditIntent::MoveNode {
            node: row,
            new_parent: c.node_id,
            new_prev_sibling: None,
        },
    );
    assert_eq!(rows(), vec![first[1], first[0], first[2]]);
    assert!(availability(&runtime, owner().uuid).is_ok());
    let path = directory.path().join("folders.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<CatalogNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "grouped collection".into(),
            recover: false,
        })
        .unwrap();
    assert!(availability(&runtime, owner().uuid).is_ok());
    assert_eq!(rows(), vec![first[1], first[0], first[2]]);
    let b = named(&runtime, "B");
    edit(&runtime, UiEditIntent::RemoveNode { node: b.children[0] });
    edit(&runtime, create(b.node_id, ROW, "New member"));
    assert!(availability(&runtime, owner().uuid).is_ok());
    assert_eq!(rows().len(), 3);
    assert!(group(&[]).success);
    assert!(taps().children.is_empty());
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(rows().len(), 3);
}

#[test]
fn parented_rows_use_the_native_tree_through_history_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path().join("extensions"), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let mut definition = serde_json::to_value(artifact("1.0.0", 1).manifest()).unwrap();
    let taps = &mut definition["authoredTypes"][0]["fields"][3]["definition"];
    taps["minRows"] = json!(0);
    taps["maxRows"] = json!(4);
    taps["rowDepth"] = json!(2);
    taps["rowCanBeDisabled"] = json!(true);
    let package = PackageArtifact::pack(
        serde_json::from_value::<PackageManifest>(definition).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    edit(&runtime, create(root, TYPE, "Drawing"));
    let owner = || named(&runtime, "Drawing");
    let taps = || child(&runtime, owner().node_id, "taps");
    let row = |label| named(&runtime, label);
    edit(&runtime, create(taps().node_id, ROW, "Carrier"));
    edit(&runtime, create(row("Carrier").node_id, ROW, "Arm"));
    edit(&runtime, create(row("Arm").node_id, ROW, "Joint"));
    assert!(availability(&runtime, owner().uuid).is_ok());
    assert!(row("Carrier").children.contains(&row("Arm").node_id));
    assert!(row("Arm").children.contains(&row("Joint").node_id));
    reject_without_edit(&runtime, create(row("Joint").node_id, ROW, "Too deep"));
    reject_without_edit(
        &runtime,
        UiEditIntent::DuplicateNode {
            source: row("Carrier").node_id,
            new_parent: taps().node_id,
            new_prev_sibling: None,
            initial_params: vec![],
        },
    );
    edit(&runtime, create(taps().node_id, ROW, "Second root"));
    reject_without_edit(&runtime, create(taps().node_id, ROW, "Over capacity"));
    let move_row = |source, parent| UiEditIntent::MoveNode {
        node: source,
        new_parent: parent,
        new_prev_sibling: None,
    };
    reject_without_edit(&runtime, move_row(row("Carrier").node_id, row("Second root").node_id));
    reject_without_edit(&runtime, move_row(row("Carrier").node_id, row("Joint").node_id));
    let ids = [row("Arm").uuid, row("Joint").uuid];
    edit(&runtime, move_row(row("Arm").node_id, row("Second root").node_id));
    assert!(row("Second root").children.contains(&row("Arm").node_id));
    assert!(availability(&runtime, owner().uuid).is_ok());
    edit(&runtime, UiEditIntent::Undo);
    assert!(row("Carrier").children.contains(&row("Arm").node_id));
    edit(&runtime, UiEditIntent::Redo);
    assert!(row("Second root").children.contains(&row("Arm").node_id));
    let path = directory.path().join("parented-rows.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<CatalogNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "parented collection".into(),
            recover: false,
        })
        .unwrap();
    assert_eq!([row("Arm").uuid, row("Joint").uuid], ids);
    assert!(row("Second root").children.contains(&row("Arm").node_id));
    assert!(row("Arm").children.contains(&row("Joint").node_id));
    assert!(availability(&runtime, owner().uuid).is_ok());
    let collection = taps().node_id;
    let members = runtime
        .capture_app(move |engine| {
            engine
                .authored_collection_rows(collection)
                .map(|row| row.node_data().meta.uuid)
                .collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(
        members,
        vec![row("Carrier").uuid, row("Second root").uuid, ids[0], ids[1]]
    );
}
