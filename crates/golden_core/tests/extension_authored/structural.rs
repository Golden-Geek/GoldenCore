use super::*;
use golden_core::{
    edit::Edit,
    extensions::{
        LocalId,
        structural::{AuthoredEditReview, Branch, Change, Path, PreparedEdit, RemovalConflict, Root, Scope},
    },
};
use serde_json::Value;
use std::collections::BTreeSet;

#[path = "structural/parameter_binding.rs"]
mod parameter_binding;

type Runtime = ProductionRuntime<CatalogNode>;

fn setup(initial: usize) -> (tempfile::TempDir, Runtime, NodeUuid) {
    setup_in(initial, false)
}

fn setup_in(initial: usize, nested: bool) -> (tempfile::TempDir, Runtime, NodeUuid) {
    setup_collection(initial, nested, "folderDepth")
}

fn setup_collection(initial: usize, nested: bool, hierarchy: &str) -> (tempfile::TempDir, Runtime, NodeUuid) {
    let directory = tempfile::tempdir().unwrap();
    let mut engine = create_new_project_engine::<CatalogNode>().unwrap();
    if nested {
        let mut container: CatalogNode = fixture::ReviewContainer::new().into();
        container.node_data_mut().meta.label = "Inner catalog".into();
        engine.add_node(container, Some(engine.root));
        engine.apply_edits().unwrap();
    }
    let runtime = ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path().join("extensions"), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let mut definition = serde_json::to_value(artifact("1.0.0", 1).manifest()).unwrap();
    let fields = definition["authoredTypes"][0]["fields"].as_array_mut().unwrap();
    fields[3]["definition"] = json!({"kind":"collection","minRows":0,"maxRows":67,"initialRows":initial,"rowCanBeDisabled":true,"fields":[
        {"id":"color","label":"Color","definition":{"kind":"parameter","default":ParamValue::Color(0.1,0.2,0.3,1.)}},
        {"id":"target","label":"Link","definition":{"kind":"parameter","default":ParamValue::Reference(NodeReference::empty()),"constraints":{"reference":{"allowed_node_types":["folder"]}}}},
        {"id":"points","label":"Points","definition":{"kind":"collection","maxRows":2,"fields":[
            {"id":"amount","label":"Amount","definition":{"kind":"parameter","default":{"Int":3}}}
        ]}}
    ]});
    fields[3]["definition"][hierarchy] = json!(2);
    fields.push(
        json!({"id":"tracks","label":"Tracks","definition":{"kind":"collection","maxRows":4,"initialRows":1,"fields":[
            {"id":"response","label":"Response","definition":{"kind":"curve","canBeDisabled":true,"enabled":true}}
        ]}}),
    );
    let package = PackageArtifact::pack(
        serde_json::from_value(definition).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(package.archive_bytes().to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    let root = if nested {
        named(&runtime, "Inner catalog").node_id
    } else {
        runtime.capture_app(|e| e.root).unwrap()
    };
    edit(&runtime, create(root, TYPE, "Palette"));
    let owner = named(&runtime, "Palette").uuid;
    (directory, runtime, owner)
}

fn id(s: &str) -> LocalId {
    s.parse().unwrap()
}
fn path(s: &str) -> Path {
    let mut parts = s.split('.');
    Path {
        handle: id(parts.next().unwrap()),
        fields: parts.map(id).collect(),
    }
}

fn add(handle: &str, parent: &str, kind: Branch) -> Change {
    Change::Create {
        handle: id(handle),
        parent: path(parent),
        label: handle.into(),
        kind,
    }
}

fn scope(runtime: &Runtime, owner: NodeUuid) -> Scope {
    let identity = runtime
        .capture_app(move |e| {
            e.authored_extension_type(e.node_id_by_uuid(owner).unwrap())
                .unwrap()
                .clone()
        })
        .unwrap();
    Scope {
        roots: vec![Root {
            uuid: owner,
            identity,
            writable: true,
        }],
        handles: [(id("root"), owner)].into(),
    }
}

fn prepare(runtime: &Runtime, scope: Scope, changes: Vec<Change>) -> Result<PreparedEdit<()>, String> {
    runtime
        .prepare_authored_edits(scope, changes, |_, _| Ok(()))
        .map_err(|e| e.to_string())
}

fn document(runtime: &Runtime) -> Value {
    runtime
        .capture_app(|engine| {
            serde_json::to_value(engine.to_project_file_with(|node| node.project_encode_data()).unwrap()).unwrap()
        })
        .unwrap()
}

fn apply(runtime: &Runtime, token: PreparedEdit<()>) {
    runtime
        .apply_authored_edits(token, None, |_, _, _| Ok(Vec::new()))
        .unwrap();
}

fn link_changes() -> Vec<Change> {
    vec![
        add("left", "root.taps", Branch::Row),
        Change::Reference(path("left.target"), Some(path("right"))),
        add("right", "root.taps", Branch::Row),
        Change::Enable(path("right"), false),
        Change::Set(path("left.color"), ParamValue::Color(0.4, 0.5, 0.6, 1.)),
    ]
}

#[test]
fn reviewed_edits_create_and_reparent_native_rows_in_one_step() {
    let (_dir, runtime, owner) = setup_collection(0, false, "rowDepth");
    let before = document(&runtime);
    let prepared = prepare(
        &runtime,
        scope(&runtime, owner),
        vec![
            add("carrier", "root.taps", Branch::Row),
            add("panel", "carrier", Branch::Row),
            add("hinge", "panel", Branch::Row),
            add("anchor", "root.taps", Branch::Row),
            Change::Move {
                handle: id("panel"),
                parent: path("anchor"),
                after: None,
            },
            Change::Reference(path("carrier.target"), Some(path("panel"))),
            Change::Set(path("panel.color"), ParamValue::Color(0.7, 0.3, 0.1, 1.)),
        ],
    )
    .unwrap();
    assert_eq!(document(&runtime), before);
    let created = prepared.summary().created.clone();
    apply(&runtime, prepared);
    let panel = named(&runtime, "panel");
    assert_eq!(panel.uuid, created[&id("panel")]);
    assert!(named(&runtime, "anchor").children.contains(&panel.node_id));
    assert!(panel.children.contains(&named(&runtime, "hinge").node_id));
    let link = value(child(&runtime, named(&runtime, "carrier").node_id, "target"));
    assert!(matches!(link, ParamValue::Reference(reference) if reference.uuid() == panel.uuid));
    let after = document(&runtime);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(document(&runtime), before);
    edit(&runtime, UiEditIntent::Redo);
    assert_eq!(document(&runtime), after);
}

#[test]
fn enclosing_context_preserves_siblings_without_authorizing_them() {
    let (_dir, runtime, owner) = setup_in(0, true);
    let context = named(&runtime, "Inner catalog");
    runtime
        .capture_app(move |e| {
            let owner = e
                .nodes
                .get(context.node_id)
                .unwrap()
                .as_any()
                .downcast_ref::<fixture::ReviewContainer>()
                .unwrap();
            assert!(owner.initialized);
        })
        .unwrap();
    let clock = child(&runtime, context.node_id, "timing");
    set(
        &runtime,
        child(&runtime, clock.node_id, "length").node_id,
        ParamValue::Float(2.5),
    );
    let root = runtime.capture_app(|e| e.root).unwrap();
    edit(&runtime, create(root, TYPE, "Outside"));
    edit(&runtime, create(context.node_id, TYPE, "Timing"));
    let outside = named(&runtime, "Outside").uuid;
    let timing = named(&runtime, "Timing");
    let v = child(&runtime, timing.node_id, "value");
    let pin = || {
        runtime
            .capture_app(move |e| {
                assert!(e.authored_review_context(e.root).is_err());
                e.authored_review_context(context.node_id).unwrap()
            })
            .unwrap()
    };
    let initial = pin();
    let before = document(&runtime);
    let mut forged = scope(&runtime, owner);
    forged.handles.insert(id("other"), timing.uuid);
    let attempt = runtime.prepare_authored_edits_with_context(
        Some(initial.clone()),
        forged,
        vec![Change::Set(path("other.value"), ParamValue::Int(20))],
        |_, _| Ok(()),
    );
    assert!(
        attempt
            .err()
            .unwrap()
            .to_string()
            .contains("outside the authorized roots")
    );
    let attempt = runtime.prepare_authored_edits_with_context(
        Some(initial.clone()),
        scope(&runtime, outside),
        link_changes(),
        |_, _| Ok(()),
    );
    assert!(
        attempt
            .err()
            .unwrap()
            .to_string()
            .contains("outside the review context")
    );
    let stage = |guard| {
        runtime.prepare_authored_edits_with_context(
            Some(guard),
            scope(&runtime, owner),
            link_changes(),
            move |e, summary| {
                assert!(e.node_id_by_uuid(outside).is_none());
                let owner = e.nodes.get(e.node_id_by_uuid(context.uuid).unwrap()).unwrap();
                let container = owner.as_any().downcast_ref::<fixture::ReviewContainer>().unwrap();
                assert!(!container.initialized);
                let clock_id = container.timing().unwrap();
                assert_eq!(Some(clock_id), e.node_id_by_uuid(clock.uuid));
                let timing_node = e
                    .nodes
                    .get(clock_id)
                    .unwrap()
                    .as_any()
                    .downcast_ref::<fixture::ReviewTiming>()
                    .unwrap();
                assert_eq!(timing_node.length(), 2.5);
                let left = e.node_id_by_uuid(summary.created[&id("left")]).unwrap();
                let row = e.nodes.get(left).unwrap().as_any().downcast_ref::<Folder>().unwrap();
                assert!(row.is_authored_row() && !row.is_authored_row_folder());
                let timing = e.node_id_by_uuid(timing.uuid).unwrap();
                assert_eq!(
                    e.nodes.get(timing).unwrap().node_data().parent,
                    e.node_id_by_uuid(context.uuid)
                );
                let value = e.node_id_by_uuid(v.uuid).unwrap();
                assert_eq!(
                    e.nodes.get(value).unwrap().engine_param_snapshot().unwrap().value,
                    ParamValue::Int(3)
                );
                Ok(())
            },
        )
    };
    let prepared = stage(initial.clone()).unwrap();
    assert_eq!(document(&runtime), before);
    let history = runtime.history_state().unwrap();
    set(&runtime, v.node_id, ParamValue::Int(9));
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(document(&runtime), before);
    assert_eq!(runtime.history_state().unwrap().undo_len, history.undo_len);
    assert!(stage(initial).err().unwrap().to_string().contains("context changed"));
    let error = runtime
        .apply_authored_edits(prepared, None, |_, _, _| Ok(vec![]))
        .unwrap_err();
    assert!(error.to_string().contains("context changed"), "{error}");
    assert_eq!(document(&runtime), before);
    apply(&runtime, stage(pin()).unwrap());
    assert_eq!(named(&runtime, "Timing").uuid, timing.uuid);
    assert_eq!(named(&runtime, "Outside").uuid, outside);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(document(&runtime), before);
}

#[test]
fn forward_links_are_reviewed_atomically_and_keep_their_ids_on_replay_and_reopen() {
    let (dir, runtime, owner) = setup(0);
    let before = document(&runtime);
    let history = runtime.history_state().unwrap();
    let snapshot = runtime.read_model().current_snapshot();
    let mut invalid = link_changes();
    invalid.push(Change::Reference(path("right.target"), Some(path("left.color"))));
    let error = prepare(&runtime, scope(&runtime, owner), invalid).err().unwrap();
    assert!(error.contains("reference target"), "{error}");
    assert_eq!(document(&runtime), before);
    assert_eq!(runtime.history_state().unwrap(), history);
    assert_eq!(runtime.read_model().current_snapshot().nodes, snapshot.nodes);

    let input = scope(&runtime, owner);
    let token = runtime
        .capture_app(move |engine| {
            engine.prepare_authored_edits(input, link_changes(), |view, summary| {
                let left = view.node_id_by_uuid(summary.created[&id("left")]).unwrap();
                let right = view.node_id_by_uuid(summary.created[&id("right")]).unwrap();
                assert!(!view.nodes.get(right).unwrap().node_data().meta.enabled);
                let reference = view
                    .nodes
                    .keys()
                    .filter_map(|n| view.nodes.get(n))
                    .find(|node| {
                        node.node_data().parent == Some(left) && node.node_data().meta.decl_id.0.as_str() == "target"
                    })
                    .unwrap();
                let ParamValue::Reference(link) = reference.engine_param_snapshot().unwrap().value else {
                    panic!("typed link")
                };
                assert_eq!(link.cached_id(), Some(right));
                Ok(summary.created.clone())
            })
        })
        .unwrap()
        .unwrap();
    let created = token.review().clone();
    assert_eq!(document(&runtime), before);
    runtime
        .apply_authored_edits(token, None, |_, summary, review| {
            assert_eq!(summary.created, review);
            Ok(vec![])
        })
        .unwrap();
    let after = document(&runtime);
    let check = || {
        let left = named(&runtime, "left");
        let right = named(&runtime, "right");
        assert_eq!(left.uuid, created[&id("left")]);
        assert_eq!(right.uuid, created[&id("right")]);
        assert!(!right.meta.enabled);
        let ParamValue::Reference(link) = value(child(&runtime, left.node_id, "target")) else {
            panic!("missing reference")
        };
        assert_eq!(link.uuid(), right.uuid);
    };
    check();
    assert_eq!(runtime.history_state().unwrap().undo_len, history.undo_len + 1);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(document(&runtime), before);
    edit(&runtime, UiEditIntent::Redo);
    assert_eq!(document(&runtime), after);
    check();
    let file = dir.path().join("links.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: file.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<CatalogNode, _>(&file).unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "linked rows".into(),
            recover: false,
        })
        .unwrap();
    check();
}

fn bindings(runtime: &Runtime, owner: NodeUuid, names: &[&str]) -> Scope {
    let mut result = scope(runtime, owner);
    for name in names {
        result.handles.insert(id(name), named(runtime, name).uuid);
    }
    result
}

fn key_value(runtime: &Runtime) -> UiNodeDto {
    let curve = named(runtime, "Response");
    let key = runtime
        .read_model()
        .current_snapshot()
        .nodes
        .iter()
        .find(|n| curve.children.contains(&n.node_id) && n.node_type == "animation_curve_key")
        .unwrap()
        .node_id;
    child(runtime, key, "value")
}

#[test]
fn changing_one_color_preserves_every_other_record_in_a_grouped_65_row_project() {
    let (_dir, runtime, owner) = setup(64);
    let initial = vec![
        add("favorites", "root.taps", Branch::Folder),
        add("custom", "favorites", Branch::Row),
        add("sample", "custom.points", Branch::Row),
        Change::Set(path("sample.amount"), ParamValue::Int(17)),
        Change::Enable(path("custom"), false),
    ];
    apply(&runtime, prepare(&runtime, scope(&runtime, owner), initial).unwrap());
    assert!(!named(&runtime, "custom").meta.enabled);
    let taps = named(&runtime, "Taps").node_id;
    assert_eq!(
        runtime
            .capture_app(move |e| e.authored_collection_rows(taps).count())
            .unwrap(),
        65
    );
    let key = key_value(&runtime).node_id;
    set(&runtime, key, ParamValue::Float(0.35));
    let before = document(&runtime);
    let original = runtime.read_model().current_snapshot();
    let first_row = named(&runtime, "Taps").children[0];
    let first = original.nodes.iter().find(|n| n.node_id == first_row).unwrap();
    let mut handles = scope(&runtime, owner);
    handles.handles.insert(id("first"), first.uuid);
    let field = child(&runtime, first.node_id, "color");
    let color = ParamValue::Color(0.8, 0.2, 0.3, 1.);
    let token = prepare(&runtime, handles, vec![Change::Set(path("first.color"), color.clone())]).unwrap();
    assert_eq!(token.summary().values, BTreeMap::from([(field.uuid, color.clone())]));
    apply(&runtime, token);
    let updated = runtime.read_model().current_snapshot();
    assert_eq!(original.nodes.len(), updated.nodes.len());
    for (old, new) in original.nodes.iter().zip(&updated.nodes) {
        if old.uuid == field.uuid {
            assert_eq!(old.uuid, new.uuid);
            assert_eq!(value(new.clone()), color);
        } else {
            assert_eq!(old, new, "unrelated node changed: {}", old.meta.label);
        }
    }
    let after = document(&runtime);
    assert_ne!(before, after);
    edit(&runtime, UiEditIntent::Undo);
    assert!(document(&runtime) == before);
    edit(&runtime, UiEditIntent::Redo);
    assert!(document(&runtime) == after);
    assert_eq!(value(key_value(&runtime)), ParamValue::Float(0.35));
}

#[test]
fn companion_rejection_rolls_back_topology_links_and_notifications_and_success_shares_one_step() {
    let (_dir, runtime, owner) = setup(0);
    let before = document(&runtime);
    let history = runtime.history_state().unwrap();
    let snapshot = runtime.read_model().current_snapshot();
    let key = key_value(&runtime).node_id;
    let cursor = || {
        runtime
            .capture_app(|e| (e.ui_event_log().len(), e.ui_event_log().last().map(|event| event.time)))
            .unwrap()
    };
    let initial_cursor = cursor();
    for fail in [true, false] {
        let token = prepare(&runtime, scope(&runtime, owner), link_changes()).unwrap();
        let result = runtime.apply_authored_edits(token, None, move |engine, summary, _| {
            assert!(engine.node_id_by_uuid(summary.created[&id("left")]).is_some());
            let mut edits = vec![Edit::SetParam {
                node: key,
                value: ParamValue::Float(0.72),
                behaviour: ParameterEventBehaviour::Append,
            }];
            if fail {
                edits.push(Edit::RemoveNode { node: engine.root });
            }
            Ok(edits)
        });
        if fail {
            assert!(result.is_err());
            assert!(document(&runtime) == before);
            assert_eq!(runtime.history_state().unwrap(), history);
            assert_eq!(runtime.read_model().current_snapshot().nodes, snapshot.nodes);
            assert_eq!(cursor(), initial_cursor);
        } else {
            result.unwrap();
        }
    }
    assert_eq!(value(key_value(&runtime)), ParamValue::Float(0.72));
    assert_eq!(runtime.history_state().unwrap().undo_len, history.undo_len + 1);
    let after = document(&runtime);
    edit(&runtime, UiEditIntent::Undo);
    assert!(document(&runtime) == before);
    edit(&runtime, UiEditIntent::Redo);
    assert!(document(&runtime) == after);
}

#[test]
fn folder_moves_preserve_links_and_deletions_require_repairing_surviving_links() {
    let (_dir, runtime, owner) = setup(0);
    let mut setup_changes = link_changes();
    setup_changes.push(add("a", "root.taps", Branch::Folder));
    setup_changes.push(add("b", "root.taps", Branch::Folder));
    apply(
        &runtime,
        prepare(&runtime, scope(&runtime, owner), setup_changes).unwrap(),
    );
    let handles = || bindings(&runtime, owner, &["left", "right", "a", "b"]);
    let right = named(&runtime, "right");
    let left = named(&runtime, "left");
    let a = named(&runtime, "a");
    let b = named(&runtime, "b");
    let move_to = |handle: &str, parent: &str, after: Option<&str>| Change::Move {
        handle: id(handle),
        parent: path(parent),
        after: after.map(id),
    };
    let original = document(&runtime);
    let changes = vec![
        move_to("left", "a", None),
        move_to("right", "a", None),
        move_to("a", "b", None),
        move_to("left", "a", None),
    ];
    apply(&runtime, prepare(&runtime, handles(), changes).unwrap());
    assert_eq!(named(&runtime, "b").children, [a.node_id]);
    assert_eq!(named(&runtime, "a").children, [left.node_id, right.node_id]);
    assert_eq!(named(&runtime, "b").uuid, b.uuid);
    assert!(!named(&runtime, "right").meta.enabled);
    let moved = document(&runtime);
    edit(&runtime, UiEditIntent::Undo);
    assert!(document(&runtime) == original);
    edit(&runtime, UiEditIntent::Redo);
    assert!(document(&runtime) == moved);
    for changes in [
        vec![move_to("b", "a", None)],
        vec![move_to("left", "root.spares", None)],
        vec![move_to("right", "a", Some("b"))],
        vec![Change::Delete(id("right"))],
        vec![add("third", "a", Branch::Folder)],
        vec![Change::Enable(path("a"), false)],
    ] {
        assert!(prepare(&runtime, handles(), changes).is_err());
    }
    assert!(document(&runtime) == moved);
    let clear = Change::Reference(path("left.target"), None);
    let changes = vec![clear, Change::Delete(id("right"))];
    let veto = runtime.prepare_authored_edits(handles(), changes.clone(), move |stage, summary| {
        assert!(summary.deleted.contains(&right.uuid));
        assert!(stage.node_id_by_uuid(right.uuid).is_none());
        Err::<(), _>("The application requires a second color".to_string())
    });
    assert!(veto.err().unwrap().to_string().contains("second color"));
    assert!(document(&runtime) == moved);
    apply(&runtime, prepare(&runtime, handles(), changes).unwrap());
    assert_eq!(named(&runtime, "a").children, [left.node_id]);
    assert_eq!(
        value(child(&runtime, left.node_id, "target")),
        ParamValue::Reference(NodeReference::empty())
    );
    edit(&runtime, UiEditIntent::Undo);
    assert!(document(&runtime) == moved);
}

#[test]
fn reviewed_rename_keeps_the_row_identity_and_incoming_reference() {
    let (_dir, runtime, owner) = setup(0);
    apply(
        &runtime,
        prepare(&runtime, scope(&runtime, owner), link_changes()).unwrap(),
    );
    let right = named(&runtime, "right");
    let left = named(&runtime, "left");
    let before = document(&runtime);
    let handles = || bindings(&runtime, owner, &["left", "right"]);
    let rename = || Change::Rename(id("right"), "renamed".into());
    for rejected in [
        vec![Change::Rename(id("root"), "renamed".into())],
        vec![Change::Rename(id("right"), "\n".into())],
        vec![rename(), Change::Delete(id("right"))],
    ] {
        assert!(prepare(&runtime, handles(), rejected).is_err());
    }
    let token = runtime
        .prepare_authored_edits(handles(), vec![rename()], move |stage, summary| {
            assert_eq!(summary.renamed.get(&right.uuid).map(String::as_str), Some("renamed"));
            let staged = stage.nodes.get(stage.node_id_by_uuid(right.uuid).unwrap()).unwrap();
            assert_eq!(staged.node_data().meta.label, "renamed");
            assert!(summary.created.is_empty() && summary.deleted.is_empty());
            Ok(())
        })
        .unwrap();
    assert!(document(&runtime) == before);
    runtime.apply_authored_edits(token, None, |_, _, _| Ok(vec![])).unwrap();
    assert_eq!(named(&runtime, "renamed").uuid, right.uuid);
    let ParamValue::Reference(link) = value(child(&runtime, left.node_id, "target")) else {
        panic!("missing reference");
    };
    assert_eq!(link.uuid(), right.uuid);
    edit(&runtime, UiEditIntent::Undo);
    assert!(document(&runtime) == before);
    edit(&runtime, UiEditIntent::Redo);
    assert_eq!(named(&runtime, "renamed").uuid, right.uuid);
}

#[test]
fn rejected_inputs_and_stale_reviews_never_publish() {
    let (_dir, runtime, owner) = setup(0);
    let mut outside = scope(&runtime, owner);
    outside.handles.insert(
        id("outside"),
        runtime
            .capture_app(|e| e.nodes.get(e.root).unwrap().node_data().meta.uuid)
            .unwrap(),
    );
    assert!(prepare(&runtime, outside, link_changes()).is_err());
    let mut read = scope(&runtime, owner);
    read.roots[0].writable = false;
    assert!(prepare(&runtime, read, link_changes()).is_err());
    let initial = runtime.history_state().unwrap();
    let changes = vec![
        add("one", "root.taps", Branch::Row),
        add("one", "root.taps", Branch::Row),
    ];
    assert!(prepare(&runtime, scope(&runtime, owner), changes).is_err());
    let changes = vec![Change::Set(
        path("root.group.target"),
        ParamValue::Reference(NodeReference::new(owner)),
    )];
    assert!(prepare(&runtime, scope(&runtime, owner), changes).is_err());
    let input = scope(&runtime, owner);
    let rejected = runtime
        .capture_app(move |e| {
            e.prepare_authored_edits(input, link_changes(), |view, summary| {
                assert!(view.node_id_by_uuid(summary.created[&id("left")]).is_some());
                Err::<(), _>("Domain validator declined".to_string())
            })
        })
        .unwrap();
    assert_eq!(rejected.err().unwrap(), "Domain validator declined");
    assert_eq!(runtime.history_state().unwrap(), initial);
    let token = prepare(&runtime, scope(&runtime, owner), link_changes()).unwrap();
    set(&runtime, named(&runtime, "Value").node_id, ParamValue::Int(44));
    let before = document(&runtime);
    let history = runtime.history_state().unwrap();
    assert!(
        runtime
            .apply_authored_edits(token, None, |_, _, _| panic!("stale callback"))
            .is_err()
    );
    assert_eq!(runtime.history_state().unwrap(), history);
    assert!(document(&runtime) == before);
}

#[test]
fn inserting_a_track_keeps_its_reviewed_curve_keys_and_rejects_an_overfull_collection() {
    let (_dir, runtime, owner) = setup(67);
    assert!(
        prepare(
            &runtime,
            scope(&runtime, owner),
            vec![add("overflow", "root.taps", Branch::Row)]
        )
        .is_err()
    );
    let handles = scope(&runtime, owner);
    let token = runtime
        .capture_app(move |engine| {
            engine.prepare_authored_edits(
                handles,
                vec![add("newtrack", "root.tracks", Branch::Row)],
                |stage, summary| {
                    let root = stage.node_id_by_uuid(summary.created[&id("newtrack")]).unwrap();
                    let mut keys = Vec::new();
                    for n in stage.nodes.keys().filter_map(|n| stage.nodes.get(n)) {
                        if n.get_type() == "animation_curve_key"
                            && n.node_data()
                                .parent
                                .and_then(|id| stage.nodes.get(id))
                                .and_then(|p| p.node_data().parent)
                                == Some(root)
                        {
                            keys.push(n.node_data().meta.uuid);
                        }
                    }
                    assert_eq!(keys.len(), 2);
                    Ok(keys)
                },
            )
        })
        .unwrap()
        .unwrap();
    let keys = token.review().clone();
    runtime.apply_authored_edits(token, None, |_, _, _| Ok(vec![])).unwrap();
    let check = || {
        let snapshot = runtime.read_model().current_snapshot();
        let row = named(&runtime, "newtrack");
        let curve = child(&runtime, row.node_id, "response");
        let found: Vec<_> = snapshot
            .nodes
            .iter()
            .filter(|n| n.node_type == "animation_curve_key" && curve.children.contains(&n.node_id))
            .map(|n| n.uuid)
            .collect();
        assert_eq!(found.len(), 2);
        assert!(keys.iter().all(|key| found.contains(key)));
    };
    check();
    edit(&runtime, UiEditIntent::Undo);
    edit(&runtime, UiEditIntent::Redo);
    check();
}

#[test]
fn approved_cross_root_links_respect_read_only_authority_and_external_references() {
    let (_dir, runtime, owner) = setup(0);
    let root = runtime.capture_app(|e| e.root).unwrap();
    edit(&runtime, create(root, TYPE, "Other"));
    let other = named(&runtime, "Other").uuid;
    apply(
        &runtime,
        prepare(
            &runtime,
            scope(&runtime, other),
            vec![add("foreign", "root.taps", Branch::Row)],
        )
        .unwrap(),
    );
    let mut handles = bindings(&runtime, owner, &["foreign"]);
    let link = Change::Reference(path("root.group.target"), Some(path("foreign")));
    let mut second = scope(&runtime, other).roots.pop().unwrap();
    second.writable = false;
    assert!(prepare(&runtime, handles, vec![link.clone()]).is_err());
    handles = bindings(&runtime, owner, &["foreign"]);
    handles.roots.push(second);
    let token = prepare(&runtime, handles, vec![link]).unwrap();
    apply(&runtime, token);
    let mut handles = bindings(&runtime, owner, &["foreign"]);
    let mut second = scope(&runtime, other).roots.pop().unwrap();
    second.writable = false;
    handles.roots.push(second);
    assert!(prepare(&runtime, handles, vec![Change::Enable(path("foreign"), false)]).is_err());
    let err = prepare(
        &runtime,
        bindings(&runtime, other, &["foreign"]),
        vec![Change::Delete(id("foreign"))],
    )
    .err()
    .unwrap();
    assert!(err.contains("outside"), "{err}");
}

#[test]
fn removal_review_returns_all_local_links_and_redacts_outside_referers() {
    let (_dir, runtime, owner) = setup(0);
    apply(
        &runtime,
        prepare(&runtime, scope(&runtime, owner), link_changes()).unwrap(),
    );
    let root = runtime.capture_app(|e| e.root).unwrap();
    edit(&runtime, create(root, TYPE, "Outside"));
    let outside = named(&runtime, "Outside");
    let left = named(&runtime, "left");
    let right = named(&runtime, "right");
    let left_link = child(&runtime, left.node_id, "target");
    let another_link = child(
        &runtime,
        child(&runtime, named(&runtime, "Palette").node_id, "group").node_id,
        "target",
    );
    set(
        &runtime,
        another_link.node_id,
        ParamValue::Reference(NodeReference::new(right.uuid)),
    );
    let outside_link = child(&runtime, child(&runtime, outside.node_id, "group").node_id, "target");
    set(
        &runtime,
        outside_link.node_id,
        ParamValue::Reference(NodeReference::new(right.uuid)),
    );
    let document_before = document(&runtime);
    let history = runtime.history_state().unwrap();
    let delete = Change::Delete(id("right"));
    let handles = || bindings(&runtime, owner, &["left", "right"]);
    let review = runtime
        .review_authored_edits(None, handles(), vec![delete.clone()], move |view, summary, links| {
            assert!(summary.deleted.contains(&right.uuid));
            assert!(view.node_id_by_uuid(right.uuid).is_none());
            assert!(view.node_id_by_uuid(outside.uuid).is_none());
            assert_eq!(
                links,
                &BTreeSet::from([
                    RemovalConflict {
                        referer: Some(left_link.uuid),
                        target: right.uuid
                    },
                    RemovalConflict {
                        referer: Some(another_link.uuid),
                        target: right.uuid
                    },
                    RemovalConflict {
                        referer: None,
                        target: right.uuid
                    },
                ])
            );
            Ok(links.len())
        })
        .unwrap();
    assert!(matches!(review, AuthoredEditReview::Blocked(3)));
    assert_eq!(document(&runtime), document_before);
    assert_eq!(runtime.history_state().unwrap(), history);
    set(
        &runtime,
        outside_link.node_id,
        ParamValue::Reference(NodeReference::empty()),
    );
    let corrected = vec![
        Change::Reference(path("left.target"), None),
        Change::Reference(path("root.group.target"), None),
        delete,
    ];
    let reviewed = runtime
        .review_authored_edits(None, handles(), corrected, |_, _, links| {
            assert!(links.is_empty());
            Ok(())
        })
        .unwrap();
    let AuthoredEditReview::Prepared(prepared) = reviewed else {
        panic!("Cleared links should permit the removal");
    };
    apply(&runtime, prepared);
    assert!(
        runtime
            .capture_app(move |e| e.node_id_by_uuid(right.uuid))
            .unwrap()
            .is_none()
    );
}

#[test]
fn preparation_runs_on_the_requesting_worker_and_registry_turnover_invalidates_review() {
    let (_dir, runtime, owner) = setup(0);
    let worker = std::thread::current().id();
    let token = runtime
        .prepare_authored_edits(scope(&runtime, owner), link_changes(), move |_, _| {
            assert_eq!(std::thread::current().id(), worker);
            Ok(())
        })
        .unwrap();
    runtime
        .extensions()
        .apply(ExtensionChange::Disable {
            package: "fixture.authored".parse().unwrap(),
        })
        .unwrap();
    let before = document(&runtime);
    let history = runtime.history_state().unwrap();
    assert!(
        runtime
            .apply_authored_edits(token, None, |_, _, _| panic!("stale registry"))
            .is_err()
    );
    assert_eq!(runtime.history_state().unwrap(), history);
    assert!(document(&runtime) == before);
}
