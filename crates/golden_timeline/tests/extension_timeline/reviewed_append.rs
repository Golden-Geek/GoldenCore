use super::*;
use golden_core::{
    extensions::{
        AuthoredRowValues, LocalId,
        structural::{AuthoredEditReview, Branch, Change, Path, Root as EditRoot, Scope},
    },
    node::NodeUuid,
};
use golden_timeline::extensions::{ClipDraft, LayerDraft, prepare_layer_append};

fn id(s: &str) -> LocalId {
    s.parse().unwrap()
}

fn path(handle: &str, fields: &[&str]) -> Path {
    Path {
        handle: id(handle),
        fields: fields.iter().map(|field| id(field)).collect(),
    }
}

fn draft() -> LayerDraft {
    LayerDraft {
        label: "Reviewed motion".into(),
        fields: AuthoredRowValues::new(),
        clips: vec![ClipDraft {
            label: "Reviewed clip".into(),
            start_frame: 30,
            end_frame: 75,
            fields: AuthoredRowValues::new(),
        }],
    }
}

fn node_id(runtime: &Runtime, uuid: NodeUuid) -> Option<NodeId> {
    runtime
        .read_model()
        .current_snapshot()
        .nodes
        .iter()
        .find(|node| node.uuid == uuid)
        .map(|node| node.node_id)
}

fn typed<T: Node + 'static>(engine: &golden_core::engine::Engine<App>, id: NodeId) -> &T {
    engine.nodes.get(id).unwrap().as_any().downcast_ref().unwrap()
}

fn curve_keys(runtime: &Runtime, track: NodeUuid) -> Vec<NodeUuid> {
    let curve = child(runtime, node_id(runtime, track).unwrap(), "path");
    let snapshot = runtime.read_model().current_snapshot();
    let children = &snapshot
        .nodes
        .iter()
        .find(|node| node.node_id == curve)
        .unwrap()
        .children;
    snapshot
        .nodes
        .iter()
        .filter(|node| children.contains(&node.node_id) && node.node_type == "animation_curve_key")
        .map(|node| node.uuid)
        .collect()
}

#[test]
fn append_reviewed_layers_and_typed_tracks_in_one_history_step() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(dir.path());
    let manager = runtime.extensions();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    for (owner, initial, revised) in [
        ("studio.notes", ParamValue::Int(7), ParamValue::Int(9)),
        ("studio.lights", ParamValue::Bool(true), ParamValue::Bool(false)),
    ] {
        let selection = manager
            .stage(package(owner, &format!("{owner}:cue"), "paths", initial.clone()))
            .unwrap();
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
        let sequence = add(&runtime, root, &format!("blueprint::extensions::{owner}:score"));
        let old_layer = add(&runtime, sequence, CLIP_LAYER.node_type);
        let old_clip = add(&runtime, old_layer, CLIP);
        let old_cue = add(&runtime, child(&runtime, sequence, "cues"), "golden.timeline.cue");
        let instruction = child(&runtime, child(&runtime, old_cue, TIMELINE_FIELDS), "instruction");
        let (context, insertions, scope, layer_uuid, clip_uuid, fields_uuid, instruction_uuid, old_clip_uuid) = runtime
            .capture_app(move |engine| {
                let context = engine.authored_review_context(sequence).unwrap();
                let mut invalid = draft();
                invalid.clips[0].end_frame = invalid.clips[0].start_frame;
                assert!(prepare_layer_append(engine, sequence, vec![invalid]).is_err());
                let insertions = prepare_layer_append(engine, sequence, vec![draft()]).unwrap();
                let layer = &insertions[0].tree;
                let clip = layer.children.iter().find(|tree| tree.node_type() == CLIP).unwrap();
                let layer_uuid = layer.node.node_data().meta.uuid;
                let clip_uuid = clip.node.node_data().meta.uuid;
                let fields = clip
                    .children
                    .iter()
                    .find(|tree| tree.node.node_data().meta.decl_id.0 == TIMELINE_FIELDS)
                    .unwrap();
                let seq = typed::<SequenceNode>(engine, sequence);
                let binding = seq.timeline_binding().unwrap();
                let existing_cue = binding.fields(engine, old_cue).unwrap();
                let uuid = |node| engine.nodes.get(node).unwrap().node_data().meta.uuid;
                let fields_uuid = fields.node.node_data().meta.uuid;
                let scope = Scope {
                    roots: vec![
                        EditRoot {
                            uuid: fields_uuid,
                            identity: binding.identity_for(CLIP).unwrap().clone(),
                            writable: true,
                        },
                        EditRoot {
                            uuid: uuid(existing_cue),
                            identity: binding.identity_for("golden.timeline.cue").unwrap().clone(),
                            writable: true,
                        },
                    ],
                    handles: [(id("clip"), fields_uuid), (id("cue"), uuid(existing_cue))].into(),
                };
                (
                    context,
                    insertions,
                    scope,
                    layer_uuid,
                    clip_uuid,
                    fields_uuid,
                    uuid(instruction),
                    uuid(old_clip),
                )
            })
            .unwrap();
        let sequence_uuid = insertions[0].parent;
        let updated = revised.clone();
        let AuthoredEditReview::Prepared(prepared) = runtime
            .review_authored_edits_with_insertions(
                context,
                insertions,
                scope,
                vec![
                    Change::Create {
                        handle: id("track"),
                        parent: path("clip", &["paths"]),
                        label: "Reviewed track".into(),
                        kind: Branch::Row,
                    },
                    Change::Set(path("cue", &["instruction"]), revised.clone()),
                ],
                move |view, summary, conflicts| {
                    assert!(conflicts.is_empty());
                    assert!(view.node_id_by_uuid(old_clip_uuid).is_some());
                    assert_eq!(summary.created[&id("clip")], fields_uuid);
                    assert_eq!(summary.values[&instruction_uuid], updated);
                    let clip = typed::<ClipNode>(view, view.node_id_by_uuid(clip_uuid).unwrap());
                    let timing = typed::<BlockNode>(view, clip.timing_id().unwrap()).block();
                    let fps =
                        f64::from(typed::<SequenceNode>(view, view.node_id_by_uuid(sequence_uuid).unwrap()).fps());
                    assert_eq!((timing.start as f64 * fps / 1e9).round(), 30.);
                    assert_eq!((timing.length as f64 * fps / 1e9).round(), 45.);
                    let track = summary.created[&id("track")];
                    let track_id = view.node_id_by_uuid(track).unwrap();
                    let curve = view.nodes.get(track_id).unwrap().node_data().first_child.unwrap();
                    let mut next = view.nodes.get(curve).unwrap().node_data().first_child;
                    let mut keys = Vec::new();
                    while let Some(node) = next.and_then(|id| view.nodes.get(id)) {
                        if node.get_type() == "animation_curve_key" {
                            keys.push(node.node_data().meta.uuid);
                        }
                        next = node.node_data().next_sibling;
                    }
                    assert_eq!(keys.len(), 2);
                    Ok((track, keys, (timing.start, timing.length)))
                },
            )
            .unwrap()
        else {
            panic!("expected an applicable review");
        };
        let (track_uuid, mut keys, staged_time) = prepared.review().clone();
        keys.sort();
        assert!(node_id(&runtime, layer_uuid).is_none());
        assert_eq!(value(&runtime, instruction), initial);
        runtime
            .apply_authored_edits(prepared, None, |_, _, _| Ok(vec![]))
            .unwrap();
        assert_eq!(value(&runtime, instruction), revised);
        let layer = node_id(&runtime, layer_uuid).unwrap();
        let clip = node_id(&runtime, clip_uuid).unwrap();
        assert_eq!(
            child(&runtime, clip, TIMELINE_FIELDS),
            node_id(&runtime, fields_uuid).unwrap()
        );
        let snapshot = runtime.read_model().current_snapshot();
        assert!(
            snapshot
                .nodes
                .iter()
                .find(|n| n.node_id == layer)
                .unwrap()
                .children
                .contains(&clip)
        );
        let mut applied_keys = curve_keys(&runtime, track_uuid);
        applied_keys.sort();
        assert_eq!(applied_keys, keys);
        let applied_time = runtime
            .capture_app(move |engine| {
                let clip = typed::<ClipNode>(engine, engine.node_id_by_uuid(clip_uuid).unwrap());
                let timing = typed::<BlockNode>(engine, clip.timing_id().unwrap()).block();
                (timing.start, timing.length)
            })
            .unwrap();
        assert_eq!(applied_time, staged_time);
        assert_eq!(node_id(&runtime, old_clip_uuid), Some(old_clip));
        for (intent, present, expected) in [
            (UiEditIntent::Undo, false, initial),
            (UiEditIntent::Redo, true, revised),
        ] {
            assert!(
                runtime
                    .apply_ui_transaction(intent, None)
                    .unwrap()
                    .acknowledgement
                    .success
            );
            assert_eq!(node_id(&runtime, track_uuid).is_some(), present);
            assert_eq!(node_id(&runtime, layer_uuid).is_some(), present);
            assert_eq!(value(&runtime, instruction), expected);
            assert_eq!(node_id(&runtime, old_clip_uuid), Some(old_clip));
            if present {
                let mut applied_keys = curve_keys(&runtime, track_uuid);
                applied_keys.sort();
                assert_eq!(applied_keys, keys);
            }
        }
    }
}

#[test]
fn reject_insertion_parent_outside_the_pinned_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(dir.path());
    let manager = runtime.extensions();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    let selection = manager
        .stage(package("studio.notes", "studio.notes:cue", "paths", ParamValue::Int(7)))
        .unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    let first = add(&runtime, root, "blueprint::extensions::studio.notes:score");
    let other = add(&runtime, root, "blueprint::extensions::studio.notes:score");
    let (context, insertions) = runtime
        .capture_app(move |engine| {
            (
                engine.authored_review_context(first).unwrap(),
                prepare_layer_append(engine, other, vec![draft()]).unwrap(),
            )
        })
        .unwrap();
    let layer = insertions[0].tree.node.node_data().meta.uuid;
    let result = runtime.review_authored_edits_with_insertions(
        context,
        insertions,
        Scope {
            roots: vec![],
            handles: Default::default(),
        },
        vec![],
        |_, _, _| -> Result<(), String> { panic!("out-of-scope edit reached review") },
    );
    let error = result.err().expect("expected the review to fail");
    assert!(error.to_string().contains("outside the review context"));
    assert!(node_id(&runtime, layer).is_none());
}

#[test]
fn rejected_companion_rolls_back_an_inserted_layer() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(dir.path());
    let manager = runtime.extensions();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    let selection = manager
        .stage(package("studio.notes", "studio.notes:cue", "paths", ParamValue::Int(7)))
        .unwrap();
    manager.apply(ExtensionChange::Enable { selection }).unwrap();
    let sequence = add(&runtime, root, "blueprint::extensions::studio.notes:score");
    let existing = add(&runtime, sequence, CLIP_LAYER.node_type);
    let (context, insertions) = runtime
        .capture_app(move |engine| {
            (
                engine.authored_review_context(sequence).unwrap(),
                prepare_layer_append(engine, sequence, vec![draft()]).unwrap(),
            )
        })
        .unwrap();
    let layer = insertions[0].tree.node.node_data().meta.uuid;
    let AuthoredEditReview::Prepared(prepared) = runtime
        .review_authored_edits_with_insertions(
            context,
            insertions,
            Scope {
                roots: vec![],
                handles: Default::default(),
            },
            vec![],
            move |view, _, _| {
                assert!(view.node_id_by_uuid(layer).is_some());
                Ok(())
            },
        )
        .unwrap()
    else {
        panic!("expected an applicable insertion");
    };
    assert!(node_id(&runtime, layer).is_none());
    let error = runtime
        .apply_authored_edits(prepared, None, move |engine, _, _| {
            assert!(engine.node_id_by_uuid(layer).is_some());
            Err("Reject timeline commit".into())
        })
        .unwrap_err();
    assert!(error.to_string().contains("Reject timeline commit"));
    let live = runtime.read_model().current_snapshot();
    assert!(live.nodes.iter().any(|node| node.node_id == existing));
    assert!(node_id(&runtime, layer).is_none());
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert!(
        !runtime
            .read_model()
            .current_snapshot()
            .nodes
            .iter()
            .any(|node| node.node_id == existing)
    );
}
