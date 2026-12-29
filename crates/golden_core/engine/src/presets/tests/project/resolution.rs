use std::sync::Arc;
use std::time::Duration;

use crate::presets::{
    PresetCapture, PresetColumnSummary, PresetContext, PresetDeclaration, PresetPreparation, PresetProvider,
    PresetUnresolvedReason,
};

use super::*;

pub(super) fn live_parameter(engine: &mut Engine<TestNode>, label: &str) -> NodeId {
    let node = Parameter::new(label, ParamValue::Int(0), ParameterChangeCheck::ValueChange);
    let id = node.node_data().meta.uuid;
    engine.add_node(node.into(), None);
    engine.apply_edits().unwrap();
    engine.node_id_by_uuid(id).unwrap()
}

pub(super) fn live_folder(engine: &mut Engine<TestNode>, label: &str) -> NodeId {
    let node = Folder::new(label);
    let id = node.node_data().meta.uuid;
    engine.add_node(node.into(), None);
    engine.apply_edits().unwrap();
    engine.node_id_by_uuid(id).unwrap()
}

pub(super) fn bind(engine: &mut Engine<TestNode>, member: NodeId, source: NodeId) {
    let id = uuid(engine, source);
    let reference = child(engine, member, "Source");
    set_reference(engine, reference, id);
    engine.apply_edits().unwrap();
}

pub(super) fn key(engine: &Engine<TestNode>, member: NodeId, target: NodeId) -> PresetStateKey {
    PresetStateKey {
        member: uuid(engine, member),
        target: PresetTarget {
            node: uuid(engine, target),
            aspect: None,
        },
    }
}

pub(super) fn write(engine: &mut Engine<TestNode>, preset: NodeId, changes: Vec<(PresetStateKey, PresetEntry)>) {
    engine.edits.push(edit_states(preset, move |states| {
        for (key, entry) in changes {
            states.insert(key, entry)?;
        }
        Ok(())
    }));
    engine.apply_edits().unwrap();
}

pub(super) fn local(value: i32) -> PresetEntry {
    PresetEntry::local(ParamValue::Int(value))
}

#[test]
fn independently_enabled_duration_and_curve_override_inherited_transitions() {
    let Document {
        mut engine,
        group,
        presets,
        ..
    } = document();
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    let grandchild = add(&mut engine, child_preset, PRESET_TYPE, "Grandchild");
    let group_transition = child(&engine, group, "Transition");
    let parent_transition = child(&engine, parent, "Transition");
    let child_transition = child(&engine, child_preset, "Transition");
    let group_curve = child(&engine, group_transition, "Interpolation Curve");
    let initial = engine.resolve_preset_transition(grandchild).unwrap();
    assert_eq!(initial.duration, Duration::from_secs(1));
    assert_eq!(initial.duration_origin, uuid(&engine, group));
    assert_eq!(initial.curve, None);

    for (folder, label, value) in [
        (group_transition, "Duration", ParamValue::Float(2.0)),
        (parent_transition, "Duration", ParamValue::Float(4.0)),
        (child_transition, "Duration", ParamValue::Float(8.0)),
    ] {
        let node = child(&engine, folder, label);
        engine.edits.push(Edit::SetParam {
            node,
            value,
            behaviour: ParameterEventBehaviour::Coalesce,
        });
    }
    engine.edits.push(Edit::PatchMeta {
        node: child(&engine, parent_transition, "Duration"),
        patch: crate::node::NodeMetaPatch {
            enabled: Some(true),
            ..Default::default()
        },
    });
    engine.edits.push(Edit::PatchMeta {
        node: group_curve,
        patch: crate::node::NodeMetaPatch {
            enabled: Some(true),
            ..Default::default()
        },
    });
    engine.apply_edits().unwrap();
    let inherited = engine.resolve_preset_transition(grandchild).unwrap();
    assert_eq!(inherited.duration, Duration::from_secs(4));
    assert_eq!(inherited.duration_origin, uuid(&engine, parent));
    assert_eq!(inherited.curve_origin, uuid(&engine, group));
    assert_eq!(inherited.curve, Some(uuid(&engine, group_curve)));

    let override_curve = child(&engine, child_transition, "Interpolation Curve");
    engine.edits.push(Edit::PatchMeta {
        node: override_curve,
        patch: crate::node::NodeMetaPatch {
            enabled: Some(true),
            ..Default::default()
        },
    });
    engine.apply_edits().unwrap();
    let overridden = engine.resolve_preset_transition(grandchild).unwrap();
    assert_eq!(overridden.duration_origin, uuid(&engine, parent));
    assert_eq!(overridden.curve_origin, uuid(&engine, child_preset));
    assert_eq!(overridden.curve, Some(uuid(&engine, override_curve)));
    assert!(engine.undo().unwrap());
    assert_eq!(engine.resolve_preset_transition(grandchild).unwrap(), inherited);
}

#[test]
fn nested_presets_resolve_each_slot_and_undo_restores_exclusions() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let member_b = add(&mut engine, members, PRESET_MEMBER_TYPE, "Member B");
    let member_c = add(&mut engine, members, PRESET_MEMBER_TYPE, "Member C");
    let param_a = live_parameter(&mut engine, "A");
    let param_b = live_parameter(&mut engine, "B");
    let param_c = live_parameter(&mut engine, "C");
    bind(&mut engine, member, param_a);
    bind(&mut engine, member_b, param_b);
    bind(&mut engine, member_c, param_c);
    let a = key(&engine, member, param_a);
    let b = key(&engine, member_b, param_b);
    let c = key(&engine, member_c, param_c);

    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    let grandchild = add(&mut engine, child_preset, PRESET_TYPE, "Grandchild");
    let sibling = add(&mut engine, parent, PRESET_TYPE, "Sibling");
    let pinned = PresetEntry::pinned(ParamValue::Int(2));
    write(
        &mut engine,
        parent,
        vec![(a.clone(), local(1)), (b.clone(), local(2)), (c.clone(), local(3))],
    );
    write(&mut engine, child_preset, vec![(a.clone(), pinned.clone())]);
    write(
        &mut engine,
        grandchild,
        vec![(b.clone(), local(5)), (c.clone(), PresetEntry::Excluded)],
    );

    let result = engine.resolve_preset(grandchild).unwrap();
    assert_eq!(result.preset, uuid(&engine, grandchild));
    assert_eq!(result.group, uuid(&engine, group));
    let resolved_a = result.get(&a.target).unwrap();
    assert_eq!(resolved_a.entry, pinned);
    assert_eq!(resolved_a.origin.preset, uuid(&engine, child_preset));
    assert_eq!(resolved_a.origin.member, a.member);
    assert!(resolved_a.is_inherited(result.preset));
    let resolved_b = result.get(&b.target).unwrap();
    assert_eq!(resolved_b.entry, local(5));
    assert!(!resolved_b.is_inherited(result.preset));
    assert_eq!(result.get(&c.target).unwrap().entry, PresetEntry::Excluded);
    assert!(result.page(None, 3).all(|row| row.conflicts.is_empty()));
    assert_eq!(
        engine.resolve_preset(sibling).unwrap().get(&a.target).unwrap().entry,
        local(1)
    );

    let mut keys = [a.target.clone(), b.target.clone(), c.target.clone()];
    keys.sort();
    assert_eq!(
        result.page(None, 2).map(|row| &row.target).collect::<Vec<_>>(),
        vec![&keys[0], &keys[1]]
    );
    assert_eq!(
        result
            .page(Some(&keys[1]), 2)
            .map(|row| &row.target)
            .collect::<Vec<_>>(),
        vec![&keys[2]]
    );

    let removed = c.clone();
    engine.edits.push(edit_states(grandchild, move |states| {
        assert_eq!(states.remove(&removed), Some(PresetEntry::Excluded));
        Ok(())
    }));
    engine.apply_edits().unwrap();
    assert_eq!(
        engine.resolve_preset(grandchild).unwrap().get(&c.target).unwrap().entry,
        local(3)
    );
    assert!(engine.undo().unwrap());
    assert_eq!(
        engine.resolve_preset(grandchild).unwrap().get(&c.target).unwrap().entry,
        PresetEntry::Excluded
    );
    assert!(engine.redo().unwrap());
    assert_eq!(
        engine.resolve_preset(grandchild).unwrap().get(&c.target).unwrap().entry,
        local(3)
    );

    let first = engine.preset_members_page(group, None, 2).unwrap();
    assert_eq!(first.len(), 2);
    assert!(first.iter().all(|member| member.source_present));
    assert_eq!(
        engine
            .preset_members_page(group, Some(first[1].member), 2)
            .unwrap()
            .len(),
        1
    );
    assert!(
        engine
            .preset_members_page(group, Some(uuid(&engine, parent)), 1)
            .is_err()
    );
    assert_eq!(
        engine.preset_children_page(group, None, 2).unwrap(),
        vec![PresetColumnSummary {
            preset: uuid(&engine, parent),
            label: "Parent".into(),
            has_children: true,
        }]
    );
    let first_child = engine.preset_children_page(parent, None, 1).unwrap();
    assert_eq!(first_child.len(), 1);
    assert_eq!(
        engine
            .preset_children_page(parent, Some(first_child[0].preset), 1)
            .unwrap()
            .len(),
        1
    );
}

struct ExpandingProvider {
    target: PresetTarget,
}

impl PresetProvider for ExpandingProvider {
    fn declare(&self, _: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        Ok(PresetDeclaration::default())
    }

    fn capture(&self, _: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        Ok(Vec::new())
    }

    fn resolve(
        &self,
        _: PresetContext<'_>,
        captured: &[PresetCapture],
        emit: &mut dyn FnMut(&PresetTarget, &PresetCapture) -> Result<(), String>,
    ) -> Result<(), String> {
        for original in captured {
            emit(
                &original.target,
                &PresetCapture {
                    target: self.target.clone(),
                    value: original.value.clone(),
                },
            )?;
        }
        Ok(())
    }

    fn resolve_exclusions(
        &self,
        _: PresetContext<'_>,
        excluded: &[PresetTarget],
        emit: &mut dyn FnMut(&PresetTarget, &PresetTarget) -> Result<(), String>,
    ) -> Result<(), String> {
        for original in excluded {
            emit(original, &self.target)?;
        }
        Ok(())
    }

    fn prepare(&self, _: PresetContext<'_>, _: &PresetCapture) -> Result<Option<PresetPreparation>, String> {
        panic!("resolving a branch must not prepare or execute recall")
    }
}

#[test]
fn depth_then_explicit_parameter_then_member_order_break_conflicts() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let param = live_parameter(&mut engine, "Level");
    let folder_a = live_folder(&mut engine, "Aggregate A");
    let folder_b = live_folder(&mut engine, "Aggregate B");
    let members = child(&engine, group, "Members");
    let aggregate_a = add(&mut engine, members, PRESET_MEMBER_TYPE, "Aggregate A");
    let aggregate_b = add(&mut engine, members, PRESET_MEMBER_TYPE, "Aggregate B");
    bind(&mut engine, member, param);
    bind(&mut engine, aggregate_a, folder_a);
    bind(&mut engine, aggregate_b, folder_b);
    let direct = key(&engine, member, param);
    let mut a = key(&engine, aggregate_a, folder_a);
    let mut b = key(&engine, aggregate_b, folder_b);
    a.target.aspect = Some("level".into());
    b.target.aspect = Some("level".into());
    engine.register_preset_provider(
        "folder",
        Arc::new(ExpandingProvider {
            target: direct.target.clone(),
        }),
    );

    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    let grandchild = add(&mut engine, child_preset, PRESET_TYPE, "Grandchild");
    write(
        &mut engine,
        parent,
        vec![(a.clone(), local(1)), (b.clone(), local(2)), (direct.clone(), local(3))],
    );
    let result = engine.resolve_preset(parent).unwrap();
    let outcome = result.get(&direct.target).unwrap();
    assert_eq!(outcome.origin.member, direct.member);
    let ordered_aggregates = engine
        .preset_members_page(group, None, 3)
        .unwrap()
        .into_iter()
        .map(|row| row.member)
        .filter(|uuid| *uuid != direct.member)
        .collect::<Vec<_>>();
    assert_eq!(
        outcome.conflicts.iter().map(|origin| origin.member).collect::<Vec<_>>(),
        ordered_aggregates
    );

    let pinned = PresetEntry::pinned(ParamValue::Int(4));
    write(
        &mut engine,
        child_preset,
        vec![(a.clone(), pinned.clone()), (b.clone(), local(5))],
    );
    let result = engine.resolve_preset(child_preset).unwrap();
    let outcome = result.get(&direct.target).unwrap();
    assert_eq!(outcome.origin.member, ordered_aggregates[0]);
    assert_eq!(outcome.conflicts.len(), 1);
    assert_eq!(outcome.conflicts[0].member, ordered_aggregates[1]);

    let later_member = engine.node_id_by_uuid(ordered_aggregates[1]).unwrap();
    engine.edits.push(Edit::MoveNode {
        node: later_member,
        new_parent: members,
        new_prev_sibling: None,
    });
    engine.apply_edits().unwrap();
    let reordered = engine.resolve_preset(child_preset).unwrap();
    assert_eq!(
        reordered.get(&direct.target).unwrap().origin.member,
        ordered_aggregates[1]
    );
    assert!(engine.undo().unwrap());
    let restored = engine.resolve_preset(child_preset).unwrap();
    assert_eq!(
        restored.get(&direct.target).unwrap().origin.member,
        ordered_aggregates[0]
    );

    write(&mut engine, grandchild, vec![(a.clone(), pinned.clone())]);
    let result = engine.resolve_preset(grandchild).unwrap();
    let outcome = result.get(&direct.target).unwrap();
    assert_eq!(outcome.origin.slot, a.target);
    assert_eq!(outcome.entry, pinned);
    assert!(outcome.conflicts.is_empty());
    write(&mut engine, grandchild, vec![(a.clone(), PresetEntry::Excluded)]);
    let result = engine.resolve_preset(grandchild).unwrap();
    assert_eq!(result.get(&direct.target).unwrap().entry, PresetEntry::Excluded);

    let mut alternate = a;
    alternate.target.aspect = Some("other".into());
    write(&mut engine, grandchild, vec![(alternate, local(7))]);
    assert!(
        engine
            .resolve_preset(grandchild)
            .unwrap_err()
            .contains("contradictory claims")
    );
}

#[test]
fn missing_member_source_leaves_its_latest_entry_available_for_recovery() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let param = live_parameter(&mut engine, "To be removed");
    bind(&mut engine, member, param);
    let slot = key(&engine, member, param);
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    write(&mut engine, parent, vec![(slot.clone(), local(11))]);
    write(&mut engine, child_preset, vec![(slot.clone(), local(22))]);
    engine.edits.push(Edit::RemoveNode { node: param });
    engine.apply_edits().unwrap();

    let result = engine.resolve_preset(child_preset).unwrap();
    assert!(result.get(&slot.target).is_none());
    let (key, unresolved) = result.unresolved_page(None, 1).next().unwrap();
    assert_eq!(*key, slot);
    assert_eq!(unresolved.origin.preset, uuid(&engine, child_preset));
    assert_eq!(unresolved.entry, local(22));
    assert_eq!(
        unresolved.reason,
        PresetUnresolvedReason::MissingSource(slot.target.node)
    );
    let members = engine.preset_members_page(group, None, 1).unwrap();
    assert_eq!(members[0].source, Some(slot.target.node));
    assert!(!members[0].source_present);
    assert_eq!(
        engine.preset_local_states(child_preset).unwrap().get(&slot),
        Some(&local(22))
    );

    assert!(engine.undo().unwrap());
    let result = engine.resolve_preset(child_preset).unwrap();
    assert!(result.unresolved_page(None, 1).next().is_none());
    assert_eq!(result.get(&slot.target).unwrap().entry, local(22));
}
