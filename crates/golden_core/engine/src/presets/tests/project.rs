use crate::{
    app::{
        ProjectGraphCapture, ProjectLifecycle, ProjectNode, from_sparse_project_json, sparse_project_file_from_capture,
        to_sparse_project_json_pretty,
    },
    define_node_enum,
    edit::Edit,
    engine::Engine,
    node::{Folder, Node, NodeId, NodeUuid},
    parameter::{NodeReference, ParamValue, Parameter, ParameterChangeCheck, ParameterEventBehaviour},
    presets::{
        PRESET_GROUP_TYPE, PRESET_MEMBER_TYPE, PRESET_TYPE, PresetEntry, PresetNode, PresetStateKey, PresetTarget,
        edit_states, states,
    },
};

define_node_enum!(
    enum TestNode {}
);
impl ProjectLifecycle for TestNode {}

mod cache;
mod capture;
mod options;
mod recall;
mod resolution;

struct Document {
    engine: Engine<TestNode>,
    manager: NodeId,
    group: NodeId,
    member: NodeId,
    presets: NodeId,
}

fn document() -> Document {
    let mut engine = Engine::<TestNode>::new(Folder::new("Root").into());
    let manager = PresetNode::manager();
    let manager_uuid = manager.node_data().meta.uuid;
    engine.add_node(manager.into(), None);
    engine.apply_edits().unwrap();
    let manager = engine.node_id_by_uuid(manager_uuid).unwrap();
    let group = add(&mut engine, manager, PRESET_GROUP_TYPE, "Show");
    let members = child(&engine, group, "Members");
    let presets = child(&engine, group, "Presets");
    let member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Fixture");
    Document {
        engine,
        manager,
        group,
        member,
        presets,
    }
}

fn add(engine: &mut Engine<TestNode>, parent: NodeId, kind: &str, label: &str) -> NodeId {
    engine
        .queue_catalog_create(parent, kind, Some(label.into()), None)
        .unwrap();
    engine.apply_edits().unwrap();
    child(engine, parent, label)
}

fn child(engine: &Engine<TestNode>, parent: NodeId, label: &str) -> NodeId {
    let mut cursor = engine.nodes.get(parent).unwrap().node_data().first_child;
    while let Some(id) = cursor {
        let data = engine.nodes.get(id).unwrap().node_data();
        if data.meta.label == label {
            return id;
        }
        cursor = data.next_sibling;
    }
    panic!("missing child {label}");
}

fn uuid(engine: &Engine<TestNode>, node: NodeId) -> NodeUuid {
    engine.nodes.get(node).unwrap().node_data().meta.uuid
}

fn set_reference(engine: &mut Engine<TestNode>, node: NodeId, target: NodeUuid) {
    engine.edits.push(Edit::SetParam {
        node,
        value: ParamValue::Reference(NodeReference::new(target)),
        behaviour: ParameterEventBehaviour::Coalesce,
    });
}

#[test]
fn catalog_models_groups_as_folders_and_rejects_recursive_sources() {
    let Document {
        mut engine,
        manager,
        group,
        member,
        presets,
    } = document();
    let transition = child(&engine, group, "Transition");
    let members = child(&engine, group, "Members");
    for folder in [transition, members, presets] {
        let node = engine.nodes.get(folder).unwrap();
        assert_eq!(node.get_type(), "folder");
        assert!(!node.node_data().meta.can_be_disabled);
    }
    assert!(engine.queue_catalog_create(members, PRESET_TYPE, None, None).is_err());
    assert!(
        engine
            .queue_catalog_create(presets, PRESET_MEMBER_TYPE, None, None)
            .is_err()
    );
    let curve = child(&engine, transition, "Interpolation Curve");
    assert!(engine.nodes.get(curve).unwrap().node_data().meta.can_be_disabled);
    assert!(!engine.nodes.get(curve).unwrap().node_data().meta.enabled);
    let source = child(&engine, member, "Source");
    let internal = uuid(&engine, curve);
    set_reference(&mut engine, source, internal);
    assert!(engine.apply_edits().is_err());
    let own_manager = uuid(&engine, manager);
    set_reference(&mut engine, source, own_manager);
    assert!(engine.apply_edits().is_err());

    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    add(&mut engine, child_preset, PRESET_TYPE, "Grandchild");
    for node in [manager, group, member, parent, child_preset] {
        assert!(!engine.nodes.get(node).unwrap().needs_update());
    }
}

#[test]
fn edits_undo_redo_and_save_captures_preserve_preset_pages() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let preset = add(&mut engine, presets, PRESET_TYPE, "Scene");
    let id = uuid(&engine, preset);
    let missing = NodeUuid(uuid::Uuid::new_v4());
    let key = PresetStateKey {
        member: uuid(&engine, member),
        target: PresetTarget {
            node: missing,
            aspect: None,
        },
    };
    let retained = key.clone();
    engine.edits.push(edit_states(preset, move |states| {
        states.insert(retained, PresetEntry::pinned(ParamValue::Int(7)))?;
        Ok(())
    }));
    engine.apply_edits().unwrap();
    let graph = ProjectGraphCapture::from_engine(&engine).unwrap();
    let retained = key.clone();
    engine.edits.push(edit_states(preset, move |states| {
        states.insert(retained, PresetEntry::Excluded)?;
        Err("reject after staging".into())
    }));
    assert!(engine.apply_edits().is_err());
    assert_eq!(
        states(engine.nodes.get(preset).unwrap()).unwrap().get(&key),
        Some(&PresetEntry::pinned(ParamValue::Int(7)))
    );
    assert!(engine.undo().unwrap());
    assert_eq!(states(engine.nodes.get(preset).unwrap()).unwrap().get(&key), None);

    let document = golden_persistence::ApplicationProjectDocument {
        application_id: TestNode::application_id().into(),
        project: sparse_project_file_from_capture::<TestNode>(&graph, None).unwrap(),
    };
    let wire = golden_persistence::encode_application_project_document(&document, TestNode::application_id()).unwrap();
    let loaded = from_sparse_project_json::<TestNode>(&wire).unwrap();
    let reloaded_preset = loaded.node_id_by_uuid(id).unwrap();
    assert!(loaded.node_id_by_uuid(missing).is_none());
    assert_eq!(
        states(loaded.nodes.get(reloaded_preset).unwrap()).unwrap().get(&key),
        Some(&PresetEntry::pinned(ParamValue::Int(7)))
    );

    assert!(engine.redo().unwrap());
    assert_eq!(wire, to_sparse_project_json_pretty(&engine).unwrap());
}

#[test]
fn duplicating_group_remaps_members_and_preserves_external_targets() {
    let Document {
        mut engine,
        manager,
        group,
        member,
        presets,
    } = document();
    let target = Parameter::new("Level", ParamValue::Float(1.0), ParameterChangeCheck::ValueChange);
    let target_uuid = target.node_data().meta.uuid;
    engine.add_node(target.into(), None);
    engine.apply_edits().unwrap();
    let source = child(&engine, member, "Source");
    set_reference(&mut engine, source, target_uuid);
    engine.apply_edits().unwrap();
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let preset = add(&mut engine, parent, PRESET_TYPE, "Nested");
    let key = PresetStateKey {
        member: uuid(&engine, member),
        target: PresetTarget {
            node: target_uuid,
            aspect: None,
        },
    };
    let value = PresetEntry::local(ParamValue::Float(0.5));
    let stored_key = key.clone();
    let stored_value = value.clone();
    engine.edits.push(edit_states(preset, move |states| {
        states.insert(stored_key, stored_value)?;
        Ok(())
    }));
    engine.apply_edits().unwrap();
    let duplicate = engine
        .duplicate_subtree_with(
            group,
            manager,
            None,
            Some("Duplicate".into()),
            Node::project_encode_data,
            TestNode::project_decode_node,
        )
        .unwrap();
    let duplicated_members = child(&engine, duplicate, "Members");
    let duplicated_member = child(&engine, duplicated_members, "Fixture");
    let duplicated_presets = child(&engine, duplicate, "Presets");
    let duplicated_parent = child(&engine, duplicated_presets, "Parent");
    let duplicated_preset = child(&engine, duplicated_parent, "Nested");
    let duplicated_states = states(engine.nodes.get(duplicated_preset).unwrap()).unwrap();
    let duplicate_key = PresetStateKey {
        member: uuid(&engine, duplicated_member),
        ..key.clone()
    };
    assert_ne!(key.member, duplicate_key.member);
    assert_eq!(duplicated_states.get(&key), None);
    assert_eq!(duplicated_states.get(&duplicate_key), Some(&value));
    assert_eq!(
        engine
            .presets_storing_member(duplicate_key.member, None, 2)
            .collect::<Vec<_>>(),
        [uuid(&engine, duplicated_preset)]
    );
    let duplicate_source = child(&engine, duplicated_member, "Source");
    let source_value = engine
        .nodes
        .get(duplicate_source)
        .unwrap()
        .engine_param_snapshot()
        .unwrap()
        .value;
    assert_eq!(source_value, ParamValue::Reference(NodeReference::new(target_uuid)));
    assert_eq!(
        states(engine.nodes.get(preset).unwrap()).unwrap().get(&key),
        Some(&value)
    );
}
