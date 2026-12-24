use super::*;

fn bind(anchor: &str, member: &str) -> Change {
    Change::Bind {
        anchor: path(anchor),
        member: path(member),
    }
}

fn plan() -> Vec<Change> {
    vec![
        bind("left.color", "right.color"),
        add("left", "root.taps", Branch::Row),
        add("right", "root.taps", Branch::Row),
        Change::Set(path("left.color"), ParamValue::Color(0.7, 0.6, 0.5, 1.)),
    ]
}

#[test]
fn reviewed_binding_matches_the_staged_value_and_survives_history_and_reload() {
    let (dir, runtime, owner) = setup(0);
    let before = document(&runtime);
    let history = runtime.history_state().unwrap();
    let staged = |scope| {
        runtime
            .prepare_authored_edits(scope, plan(), |view, summary| {
                let [binding] = summary.bindings.as_slice() else {
                    panic!("expected one binding");
                };
                let anchor = view.node_id_by_uuid(binding.anchor).unwrap();
                let member = view.node_id_by_uuid(binding.member).unwrap();
                assert_eq!(view.parameter_binding_target(member), Some((anchor, None)));
                let reference = view.node_id_by_uuid(binding.reference).unwrap();
                assert_eq!(view.nodes.get(reference).unwrap().node_data().parent, Some(member));
                assert_eq!(binding.value, ParamValue::Color(0.7, 0.6, 0.5, 1.));
                for id in [anchor, member] {
                    assert_eq!(
                        view.nodes.get(id).unwrap().engine_param_snapshot().unwrap().value,
                        binding.value
                    );
                }
                Ok(())
            })
            .unwrap()
    };
    let token = staged(scope(&runtime, owner));
    assert_eq!(document(&runtime), before);
    assert_eq!(runtime.history_state().unwrap(), history);
    let error = runtime
        .apply_authored_edits(token, None, |_, _, _| Err("Reject companion edit".into()))
        .unwrap_err();
    assert!(error.to_string().contains("Reject companion edit"));
    assert_eq!(document(&runtime), before);
    assert_eq!(runtime.history_state().unwrap(), history);
    let token = staged(scope(&runtime, owner));
    let reviewed_reference = token.summary().bindings[0].reference;
    apply(&runtime, token);
    let anchor = child(&runtime, named(&runtime, "left").node_id, "color");
    let member = child(&runtime, named(&runtime, "right").node_id, "color");
    let reference = child(&runtime, member.node_id, "reference");
    assert_eq!(reference.uuid, reviewed_reference);
    assert_eq!(value(anchor.clone()), ParamValue::Color(0.7, 0.6, 0.5, 1.));
    assert_eq!(value(member.clone()), value(anchor.clone()));
    assert_eq!(runtime.history_state().unwrap().undo_len, history.undo_len + 1);
    let committed = document(&runtime);
    edit(&runtime, UiEditIntent::Undo);
    assert_eq!(document(&runtime), before);
    edit(&runtime, UiEditIntent::Redo);
    assert_eq!(document(&runtime), committed);
    let file = dir.path().join("binding.json");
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
            reason: "bound rows".into(),
            recover: false,
        })
        .unwrap();
    let live_anchor = child(&runtime, named(&runtime, "left").node_id, "color");
    let live_member = child(&runtime, named(&runtime, "right").node_id, "color");
    assert_eq!(live_anchor.uuid, anchor.uuid);
    assert_eq!(live_member.uuid, member.uuid);
    assert_eq!(child(&runtime, live_member.node_id, "reference").uuid, reference.uuid);
    let next = ParamValue::Color(0.2, 0.3, 0.4, 1.);
    set(&runtime, live_member.node_id, next.clone());
    assert_eq!(value(child(&runtime, named(&runtime, "left").node_id, "color")), next);
    let next = ParamValue::Color(0.1, 0.6, 0.9, 1.);
    set(&runtime, live_anchor.node_id, next.clone());
    assert_eq!(value(child(&runtime, named(&runtime, "right").node_id, "color")), next);
}

#[test]
fn binding_rejects_repeated_members_incompatible_types_and_hidden_dependents() {
    let (_dir, runtime, owner) = setup(0);
    apply(
        &runtime,
        prepare(
            &runtime,
            scope(&runtime, owner),
            vec![
                add("left", "root.taps", Branch::Row),
                add("right", "root.taps", Branch::Row),
            ],
        )
        .unwrap(),
    );
    let root = runtime.capture_app(|e| e.root).unwrap();
    edit(&runtime, create(root, TYPE, "Outside"));
    let outside = named(&runtime, "Outside").uuid;
    let handles = || bindings(&runtime, owner, &["left", "right"]);
    let with_outside = |writable| {
        let mut both = handles();
        let mut outside_scope = scope(&runtime, outside);
        outside_scope.roots[0].writable = writable;
        both.roots.append(&mut outside_scope.roots);
        both.handles.insert(id("outside"), outside);
        both
    };
    let before = document(&runtime);
    for (scope, changes, message) in [
        (
            handles(),
            vec![bind("left.color", "right.color"), bind("right.color", "left.color")],
            "only one proposed binding pair",
        ),
        (
            handles(),
            vec![bind("left.color", "left.color")],
            "only one proposed binding pair",
        ),
        (handles(), vec![bind("left.color", "root.value")], "compatible values"),
        (
            with_outside(false),
            vec![bind("outside.value", "root.value")],
            "read-only",
        ),
    ] {
        let error = prepare(&runtime, scope, changes).err().unwrap();
        assert!(error.contains(message), "{error}");
        assert_eq!(document(&runtime), before);
    }
    apply(
        &runtime,
        prepare(
            &runtime,
            with_outside(true),
            vec![
                add("remote", "outside.taps", Branch::Row),
                bind("left.color", "remote.color"),
            ],
        )
        .unwrap(),
    );
    let document_with_external_binding = document(&runtime);
    let history = runtime.history_state().unwrap();
    let error = prepare(&runtime, handles(), vec![bind("left.color", "right.color")])
        .err()
        .unwrap();
    assert!(error.contains("outside the authored review"), "{error}");
    assert_eq!(document(&runtime), document_with_external_binding);
    assert_eq!(runtime.history_state().unwrap(), history);
}

#[test]
fn binding_synchronizes_typed_references_in_an_authored_scope() {
    let (_dir, runtime, owner) = setup(0);
    let changes = vec![
        add("left", "root.taps", Branch::Row),
        add("right", "root.taps", Branch::Row),
        add("target", "root.taps", Branch::Row),
        Change::Reference(path("left.target"), Some(path("target"))),
        bind("left.target", "right.target"),
    ];
    apply(&runtime, prepare(&runtime, scope(&runtime, owner), changes).unwrap());
    let anchor = child(&runtime, named(&runtime, "left").node_id, "target");
    let member = child(&runtime, named(&runtime, "right").node_id, "target");
    let target = named(&runtime, "target").uuid;
    assert_eq!(value(anchor.clone()), ParamValue::Reference(NodeReference::new(target)));
    assert_eq!(value(member.clone()), value(anchor.clone()));
    set(&runtime, member.node_id, ParamValue::Reference(NodeReference::empty()));
    assert_eq!(
        value(child(&runtime, named(&runtime, "left").node_id, "target")),
        ParamValue::Reference(NodeReference::empty())
    );
}
