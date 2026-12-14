use std::sync::Arc;

use crate::{
    edit::{EditPreconditions, NodeReadGuard},
    engine::EngineEditError,
    presets::{
        PresetCapture, PresetCaptureMode, PresetContext, PresetDeclaration, PresetMemberOption, PresetOption,
        PresetPreparation, PresetProvider,
    },
};

use super::{
    resolution::{bind, key, live_folder, live_parameter, local, write},
    *,
};

#[test]
fn timing_options_are_sparse_and_inherit_independently() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    let grandchild = add(&mut engine, child_preset, PRESET_TYPE, "Grandchild");
    let sibling = add(&mut engine, parent, PRESET_TYPE, "Sibling");
    let options = engine.preset_member_options(member, Some(grandchild)).unwrap();
    assert_eq!(options.recall_mode.value, ParamValue::Enum("interpolate".into()));
    assert_eq!(options.recall_mode.origin, Some(uuid(&engine, member)));
    assert!(engine.nodes.get(parent).unwrap().node_data().first_child.is_some());
    let collection = super::super::super::tree::child_by_decl(&engine, parent, "member_overrides").unwrap();
    assert!(collection.node_data().first_child.is_none());

    engine
        .set_preset_member_option(
            member,
            None,
            PresetMemberOption::RecallPercentage,
            Some(ParamValue::Float(25.0)),
        )
        .unwrap();
    engine
        .set_preset_member_option(
            member,
            Some(parent),
            PresetMemberOption::RecallMode,
            Some(ParamValue::Enum("percentage".into())),
        )
        .unwrap();
    engine
        .set_preset_member_option(
            member,
            Some(child_preset),
            PresetMemberOption::RecallPercentage,
            Some(ParamValue::Float(65.0)),
        )
        .unwrap();
    let options = engine.preset_member_options(member, Some(grandchild)).unwrap();
    assert_eq!(options.recall_mode.value, ParamValue::Enum("percentage".into()));
    assert_eq!(options.recall_mode.origin, Some(uuid(&engine, parent)));
    assert_eq!(options.recall_percentage.value, ParamValue::Float(65.0));
    assert_eq!(options.recall_percentage.origin, Some(uuid(&engine, child_preset)));
    assert_eq!(
        engine
            .preset_member_options(member, Some(sibling))
            .unwrap()
            .recall_percentage
            .value,
        ParamValue::Float(25.0)
    );
    let overrides = child(&engine, child_preset, "Members");
    let row = child(
        &engine,
        overrides,
        &engine.nodes.get(member).unwrap().node_data().meta.label,
    );
    for folder in [overrides, row] {
        let node = engine.nodes.get(folder).unwrap();
        assert_eq!(node.get_type(), "folder");
        assert!(!node.node_data().meta.can_be_disabled);
    }

    engine
        .set_preset_member_option(member, Some(child_preset), PresetMemberOption::RecallPercentage, None)
        .unwrap();
    assert!(engine.nodes.get(overrides).unwrap().node_data().first_child.is_none());
    let inherited = engine.preset_member_options(member, Some(grandchild)).unwrap();
    assert_eq!(inherited.recall_percentage.value, ParamValue::Float(25.0));
    assert_eq!(inherited.recall_percentage.origin, Some(uuid(&engine, member)));
    assert!(engine.undo().unwrap());
    assert_eq!(engine.preset_member_options(member, Some(grandchild)).unwrap(), options);
    assert!(engine.redo().unwrap());
    assert_eq!(
        engine.preset_member_options(member, Some(grandchild)).unwrap(),
        inherited
    );
}

struct TestProvider;

impl PresetProvider for TestProvider {
    fn declare(&self, _: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        Ok(PresetDeclaration {
            options: vec![option("level", "Level", 5), option("scale", "Scale", 1)],
            ..Default::default()
        })
    }

    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        Ok(vec![PresetCapture {
            target: slot(context),
            value: ParamValue::Int(read_option(context, "level", 5)?).into(),
        }])
    }

    fn resolve(
        &self,
        context: PresetContext<'_>,
        captured: &[PresetCapture],
        emit: &mut dyn FnMut(&PresetTarget, &PresetCapture) -> Result<(), String>,
    ) -> Result<(), String> {
        let scale = read_option(context, "scale", 1)?;
        for capture in captured {
            let ParamValue::Int(level) = capture.value.value() else {
                return Err("invalid stored level".into());
            };
            emit(
                &capture.target,
                &PresetCapture {
                    target: capture.target.clone(),
                    value: ParamValue::Int(level * scale).into(),
                },
            )?;
        }
        Ok(())
    }

    fn prepare(&self, _: PresetContext<'_>, _: &PresetCapture) -> Result<Option<PresetPreparation>, String> {
        panic!("option authoring does not prepare recall")
    }
}

fn slot(context: PresetContext<'_>) -> PresetTarget {
    PresetTarget {
        node: context.source().node_data().meta.uuid,
        aspect: Some("level".into()),
    }
}

fn option(name: &'static str, label: &'static str, default: i32) -> PresetOption {
    PresetOption {
        name,
        label,
        default: ParamValue::Int(default),
        constraints: Default::default(),
    }
}

fn read_option(context: PresetContext<'_>, name: &str, default: i32) -> Result<i32, String> {
    match context.option(name) {
        None => Ok(default),
        Some(ParamValue::Int(value)) => Ok(*value),
        _ => Err("expected an Int option".into()),
    }
}

#[test]
fn provider_overrides_feed_capture_and_resolution_and_survive_reload_and_group_duplication() {
    let Document {
        mut engine,
        manager,
        group,
        member,
        presets,
    } = document();
    let source = live_folder(&mut engine, "Provider source");
    bind(&mut engine, member, source);
    engine.register_preset_provider("folder", Arc::new(TestProvider));
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    let member_uuid = uuid(&engine, member);
    let child_uuid = uuid(&engine, child_preset);
    let mut captured_key = key(&engine, member, source);
    captured_key.target.aspect = Some("level".into());
    let defaults = engine.preset_member_options(member, Some(parent)).unwrap();
    assert_eq!(defaults.provider["level"].value, ParamValue::Int(5));
    assert_eq!(defaults.provider["level"].origin, None);

    engine
        .set_preset_member_option(
            member,
            None,
            PresetMemberOption::Provider("level"),
            Some(ParamValue::Int(6)),
        )
        .unwrap();
    engine
        .set_preset_member_option(
            member,
            Some(parent),
            PresetMemberOption::Provider("scale"),
            Some(ParamValue::Int(2)),
        )
        .unwrap();
    engine.capture_preset(parent, PresetCaptureMode::IncludeAll).unwrap();
    assert_eq!(
        engine
            .resolve_preset(child_preset)
            .unwrap()
            .get(&captured_key.target)
            .unwrap()
            .entry,
        local(12)
    );

    engine
        .set_preset_member_option(
            member,
            Some(child_preset),
            PresetMemberOption::Provider("scale"),
            Some(ParamValue::Int(4)),
        )
        .unwrap();
    assert_eq!(
        engine
            .resolve_preset(parent)
            .unwrap()
            .get(&captured_key.target)
            .unwrap()
            .entry,
        local(12)
    );
    assert_eq!(
        engine
            .resolve_preset(child_preset)
            .unwrap()
            .get(&captured_key.target)
            .unwrap()
            .entry,
        local(24)
    );
    engine
        .set_preset_member_option(
            member,
            Some(child_preset),
            PresetMemberOption::Provider("level"),
            Some(ParamValue::Int(7)),
        )
        .unwrap();
    engine
        .capture_preset(child_preset, PresetCaptureMode::IncludeAll)
        .unwrap();
    assert_eq!(
        engine.preset_local_states(child_preset).unwrap().get(&captured_key),
        Some(&local(7))
    );
    assert_eq!(
        engine
            .resolve_preset(child_preset)
            .unwrap()
            .get(&captured_key.target)
            .unwrap()
            .entry,
        local(28)
    );

    let encoded = to_sparse_project_json_pretty(&engine).unwrap();
    let mut loaded = from_sparse_project_json::<TestNode>(&encoded).unwrap();
    loaded.register_preset_provider("folder", Arc::new(TestProvider));
    let loaded_member = loaded.node_id_by_uuid(member_uuid).unwrap();
    let loaded_preset = loaded.node_id_by_uuid(child_uuid).unwrap();
    let loaded_options = loaded
        .preset_member_options(loaded_member, Some(loaded_preset))
        .unwrap();
    assert_eq!(
        loaded_options,
        engine.preset_member_options(member, Some(child_preset)).unwrap()
    );

    let duplicate = engine
        .duplicate_subtree_with(
            group,
            manager,
            None,
            Some("Copy".into()),
            Node::project_encode_data,
            TestNode::project_decode_node,
        )
        .unwrap();
    let copy_member = child(&engine, child(&engine, duplicate, "Members"), "Fixture");
    let copy_preset = child(
        &engine,
        child(&engine, child(&engine, duplicate, "Presets"), "Parent"),
        "Child",
    );
    let copy = engine.preset_member_options(copy_member, Some(copy_preset)).unwrap();
    assert_eq!(copy.provider["scale"].value, ParamValue::Int(4));
    assert_eq!(copy.provider["scale"].origin, Some(uuid(&engine, copy_preset)));
    assert_eq!(
        engine
            .resolve_preset(copy_preset)
            .unwrap()
            .get(&captured_key.target)
            .unwrap()
            .entry,
        local(28)
    );
    assert!(engine.preset_member_options(member, Some(copy_preset)).is_err());
}

#[test]
fn removing_a_member_prunes_its_cells_and_overrides_before_the_next_intent() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let survivor = add(&mut engine, members, PRESET_MEMBER_TYPE, "Survivor");
    let node = live_parameter(&mut engine, "Original source");
    let other_node = live_parameter(&mut engine, "Other source");
    bind(&mut engine, member, node);
    bind(&mut engine, survivor, other_node);
    let removed = key(&engine, member, node);
    let preserved = key(&engine, survivor, other_node);
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    write(
        &mut engine,
        parent,
        vec![(removed.clone(), local(12)), (preserved.clone(), local(4))],
    );
    write(&mut engine, preset, vec![(removed.clone(), PresetEntry::Excluded)]);
    engine
        .set_preset_member_option(
            member,
            Some(preset),
            PresetMemberOption::RecallMode,
            Some(ParamValue::Enum("disabled".into())),
        )
        .unwrap();
    engine
        .set_preset_member_option(
            survivor,
            Some(preset),
            PresetMemberOption::RecallMode,
            Some(ParamValue::Enum("start".into())),
        )
        .unwrap();
    let old_opts = engine.preset_member_options(member, Some(preset)).unwrap();
    let old_steps = engine.undo_len();
    let read = NodeReadGuard::capture(&engine.process_tree_snapshot(), parent).unwrap();

    engine.edits.push(Edit::RemoveNode { node: member });
    engine.edits.push(Edit::CheckPreconditions {
        preconditions: EditPreconditions::new(vec![read], Vec::new()).unwrap(),
    });
    assert!(matches!(
        engine.apply_edits(),
        Err(EngineEditError::EditPreconditionFailed { .. })
    ));
    assert_eq!(engine.undo_len(), old_steps + 1);
    assert!(engine.nodes.contains(node));
    assert_eq!(engine.preset_local_states(parent).unwrap().get(&removed), None);
    assert_eq!(engine.preset_local_states(preset).unwrap().get(&removed), None);
    assert_eq!(
        engine.preset_local_states(parent).unwrap().get(&preserved),
        Some(&local(4))
    );
    let overrides = child(&engine, preset, "Members");
    assert_eq!(super::super::super::tree::children(&engine, overrides).count(), 1);

    assert!(engine.undo().unwrap());
    assert_eq!(engine.preset_member_options(member, Some(preset)).unwrap(), old_opts);
    assert_eq!(
        engine.preset_local_states(parent).unwrap().get(&removed),
        Some(&local(12))
    );
    assert_eq!(
        engine.preset_local_states(preset).unwrap().get(&removed),
        Some(&PresetEntry::Excluded)
    );
    assert!(engine.redo().unwrap());
    assert_eq!(engine.preset_local_states(parent).unwrap().get(&removed), None);
    assert_eq!(super::super::super::tree::children(&engine, overrides).count(), 1);
}
