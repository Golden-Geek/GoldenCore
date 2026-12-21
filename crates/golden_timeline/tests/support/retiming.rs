use super::*;

fn fixture() -> (Engine<TestNode>, NodeId, NodeId, [NodeId; 2]) {
    let mut engine = Engine::<TestNode>::new(Folder::new("Project").into());
    let seq = SequenceNode::with_layers(&[CLIP_LAYER]);
    let uuid = seq.node_data().meta.uuid;
    engine.add_node(seq.into(), None);
    engine.apply_edits().unwrap();
    let root = engine.node_id_by_uuid(uuid).unwrap();
    set(&mut engine, root, "fps", ParamValue::Int(25));
    set(&mut engine, root, "duration_ms", ParamValue::Float(12000.));
    let manager = child(&engine, root, "cues");
    let cues = [4000., 8000.].map(|time| create(&mut engine, manager, "cue", &[("time_ms", time)]));
    let group = create(&mut engine, root, "group", &[]);
    let layer = create(&mut engine, group, "clips", &[]);
    (engine, root, layer, cues)
}

fn clip(engine: &mut Engine<TestNode>, layer: NodeId, start: f64, length: f64) -> NodeId {
    create(
        engine,
        layer,
        "clip",
        &[("timing/start_ms", start), ("timing/length_ms", length)],
    )
}

fn bounds(engine: &Engine<TestNode>, clip: NodeId) -> (f64, f64) {
    let timing = child(engine, clip, "timing");
    let start = read_float(engine, timing, "start_ms");
    (start, start + read_float(engine, timing, "length_ms"))
}

#[test]
fn inspector_stretches_adjacent_intervals_and_preserves_manual_edits() {
    let (mut engine, root, layer, [a, b]) = fixture();
    let crossing = clip(&mut engine, layer, 2000., 4000.);
    let at = clip(&mut engine, layer, 4000., 4000.);
    let later = clip(&mut engine, layer, 8000., 4000.);
    let detached = clip(&mut engine, layer, 3000., 4000.);
    set(&mut engine, detached, "follow_cues", ParamValue::Bool(false));
    let timing = child(&engine, crossing, "timing");
    set(&mut engine, timing, "offset_ms", ParamValue::Float(400.));
    set(&mut engine, timing, "fade_in_ms", ParamValue::Float(160.));
    engine.clear_history();
    let before = to_sparse_project_json_pretty(&engine).unwrap();
    set(&mut engine, a, "time_ms", ParamValue::Float(5999.));
    assert_eq!(bounds(&engine, crossing), (3000., 7000.));
    assert_eq!(bounds(&engine, at), (6000., 8000.));
    assert_eq!(bounds(&engine, later), (8000., 12000.));
    assert_eq!(bounds(&engine, detached), (3000., 7000.));
    assert_eq!(read_float(&engine, timing, "offset_ms"), 400.);
    assert_eq!(read_float(&engine, timing, "fade_in_ms"), 160.);
    assert_eq!(read_float(&engine, b, "time_ms"), 8000.);
    assert_eq!(read_float(&engine, root, "duration_ms"), 12000.);
    assert_eq!(engine.undo_len(), 1);
    let after = to_sparse_project_json_pretty(&engine).unwrap();
    assert!(engine.undo().unwrap());
    assert_eq!(to_sparse_project_json_pretty(&engine).unwrap(), before);
    assert!(engine.redo().unwrap());
    assert_eq!(to_sparse_project_json_pretty(&engine).unwrap(), after);
    set(&mut engine, timing, "start_ms", ParamValue::Float(1500.));
    set(&mut engine, a, "time_ms", ParamValue::Float(4000.));
    assert_eq!(bounds(&engine, crossing), (1000., 3680.));
}

#[test]
fn ripple_gesture_moves_later_cues_and_duration_in_one_history_step() {
    let (mut engine, root, layer, [a, b]) = fixture();
    let across = clip(&mut engine, layer, 2000., 4000.);
    let last = clip(&mut engine, layer, 8000., 4000.);
    engine.clear_history();
    let before = to_sparse_project_json_pretty(&engine).unwrap();
    assert!(
        apply_project_intent(
            &mut engine,
            UiEditIntent::BeginEdit {
                client_edit_id: "ripple".into(),
                label: Some("Move cue".into()),
            }
        )
        .success
    );
    for time in (4040..=6000).step_by(40) {
        engine.edits.push(cue_move(&engine, a, time as f64, true).unwrap());
        engine.apply_edits().unwrap();
    }
    assert!(
        apply_project_intent(
            &mut engine,
            UiEditIntent::EndEdit {
                client_edit_id: "ripple".into()
            }
        )
        .success
    );
    assert_eq!(read_float(&engine, root, "duration_ms"), 14000.);
    assert_eq!(read_float(&engine, b, "time_ms"), 10000.);
    assert_eq!(bounds(&engine, across), (3000., 8000.));
    assert_eq!(bounds(&engine, last), (10000., 14000.));
    assert_eq!(engine.undo_len(), 1);
    assert!(engine.undo().unwrap());
    assert_eq!(to_sparse_project_json_pretty(&engine).unwrap(), before);
}

#[test]
fn subframe_precision_survives_drag_and_project_reload() {
    let (mut engine, _, layer, [a, _]) = fixture();
    let item = clip(&mut engine, layer, 1320., 1360.);
    let id = |id| engine.nodes.get(id).unwrap().node_data().meta.uuid;
    let (cue_uuid, clip_uuid) = (id(a), id(item));
    for time in (2040..4000).step_by(40).rev() {
        engine.edits.push(cue_move(&engine, a, time as f64, false).unwrap());
        engine.apply_edits().unwrap();
    }
    assert_eq!(bounds(&engine, item), (680., 1360.));
    let saved = to_sparse_project_json_pretty(&engine).unwrap();
    let mut restored = from_sparse_project_json::<TestNode>(&saved).unwrap();
    let cue = restored.node_id_by_uuid(cue_uuid).unwrap();
    let item = restored.node_id_by_uuid(clip_uuid).unwrap();
    set(&mut restored, cue, "time_ms", ParamValue::Float(4000.));
    assert_eq!(bounds(&restored, item), (1320., 2680.));
}

#[test]
fn collisions_collapsed_clips_and_truncation_are_atomic_rejections() {
    let (mut engine, _, layer, [a, _]) = fixture();
    let detached = clip(&mut engine, layer, 10000., 2000.);
    set(&mut engine, detached, "follow_cues", ParamValue::Bool(false));
    clip(&mut engine, layer, 200., 40.);
    engine.clear_history();
    let before = to_sparse_project_json_pretty(&engine).unwrap();
    for (time, ripple) in [(8000., false), (9000., false), (40., false), (3000., true)] {
        engine.edits.push(cue_move(&engine, a, time, ripple).unwrap());
        assert!(engine.apply_edits().is_err());
        assert_eq!(to_sparse_project_json_pretty(&engine).unwrap(), before);
        assert_eq!(engine.undo_len(), 0);
    }
}

#[test]
fn insert_and_remove_cues_rebase_without_moving_existing_clips() {
    let (mut engine, root, layer, [a, _]) = fixture();
    let item = clip(&mut engine, layer, 1000., 2000.);
    let manager = child(&engine, root, "cues");
    let middle = create(&mut engine, manager, "cue", &[("time_ms", 2000.)]);
    assert_eq!(bounds(&engine, item), (1000., 3000.));
    set(&mut engine, a, "time_ms", ParamValue::Float(6000.));
    assert_eq!(bounds(&engine, item), (1000., 4000.));
    assert!(apply_project_intent(&mut engine, UiEditIntent::RemoveNode { node: middle }).success);
    assert_eq!(bounds(&engine, item), (1000., 4000.));
    set(&mut engine, a, "time_ms", ParamValue::Float(3000.));
    assert_eq!(bounds(&engine, item), (520., 2000.));
}

#[test]
fn coincident_cues_split_in_either_direction_without_a_jump() {
    for time in [2000., 6000.] {
        let (mut engine, root, layer, _) = fixture();
        let item = clip(&mut engine, layer, 1000., 6000.);
        let manager = child(&engine, root, "cues");
        let duplicate = create(&mut engine, manager, "cue", &[("time_ms", 4000.)]);
        set(&mut engine, duplicate, "time_ms", ParamValue::Float(time));
        assert_eq!(bounds(&engine, item), (1000., 7000.));
    }
}

#[test]
fn changing_fps_or_detaching_rebases_precision_and_undo_restores_it() {
    let (mut engine, root, layer, [a, _]) = fixture();
    let item = clip(&mut engine, layer, 1320., 1360.);
    set(&mut engine, a, "time_ms", ParamValue::Float(2040.));
    let saved = to_sparse_project_json_pretty(&engine).unwrap();
    assert!(read_float(&engine, item, "start_residual_ms").abs() > 1.);
    for (node, field, value) in [
        (root, "fps", ParamValue::Int(100)),
        (item, "follow_cues", ParamValue::Bool(false)),
    ] {
        set(&mut engine, node, field, value);
        assert_eq!(bounds(&engine, item), (680., 1360.));
        assert_eq!(read_float(&engine, item, "start_residual_ms"), 0.);
        assert_eq!(read_float(&engine, item, "end_residual_ms"), 0.);
        assert!(engine.undo().unwrap());
        assert_eq!(to_sparse_project_json_pretty(&engine).unwrap(), saved);
    }
}
