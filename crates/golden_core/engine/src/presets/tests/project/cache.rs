use std::sync::Arc;

use crate::presets::{PresetCapture, PresetContext, PresetDeclaration, PresetPreparation, PresetProvider};

use super::{
    resolution::{bind, key, live_folder, live_parameter, local, write},
    *,
};

fn set_int(engine: &mut Engine<TestNode>, node: NodeId, value: i32) {
    engine.edits.push(Edit::SetParam {
        node,
        value: ParamValue::Int(value),
        behaviour: ParameterEventBehaviour::Coalesce,
    });
    engine.apply_edits().unwrap();
}

#[test]
fn cached_branch_is_reused_and_only_descendants_refresh_after_branch_edits() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let source = live_parameter(&mut engine, "Source");
    let unrelated = live_parameter(&mut engine, "Unrelated");
    bind(&mut engine, member, source);
    let slot = key(&engine, member, source);
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let left = add(&mut engine, parent, PRESET_TYPE, "Left");
    let right = add(&mut engine, parent, PRESET_TYPE, "Right");
    write(&mut engine, parent, vec![(slot.clone(), local(1))]);

    let first_left = engine.resolve_preset(left).unwrap();
    let first_right = engine.resolve_preset(right).unwrap();
    set_int(&mut engine, unrelated, 99);
    live_parameter(&mut engine, "Another unrelated node");
    assert!(Arc::ptr_eq(&first_left, &engine.resolve_preset(left).unwrap()));
    assert!(Arc::ptr_eq(&first_right, &engine.resolve_preset(right).unwrap()));

    write(&mut engine, right, vec![(slot.clone(), local(2))]);
    assert!(Arc::ptr_eq(&first_left, &engine.resolve_preset(left).unwrap()));
    assert!(!Arc::ptr_eq(&first_right, &engine.resolve_preset(right).unwrap()));
    write(&mut engine, parent, vec![(slot.clone(), local(3))]);
    let second_left = engine.resolve_preset(left).unwrap();
    assert_eq!(second_left.get(&slot.target).unwrap().entry, local(3));
    assert!(engine.undo().unwrap());
    assert_eq!(
        engine.resolve_preset(left).unwrap().get(&slot.target).unwrap().entry,
        local(1)
    );
    assert!(engine.redo().unwrap());
    assert_eq!(
        engine.resolve_preset(left).unwrap().get(&slot.target).unwrap().entry,
        local(3)
    );
}

struct RoutedProvider {
    selector: NodeUuid,
    targets: [NodeUuid; 2],
}

impl PresetProvider for RoutedProvider {
    fn declare(&self, _: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        Ok(PresetDeclaration::default())
    }

    fn capture(&self, _: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        Ok(Vec::new())
    }

    fn resolve(
        &self,
        context: PresetContext<'_>,
        captured: &[PresetCapture],
        emit: &mut dyn FnMut(&PresetTarget, &PresetCapture) -> Result<(), String>,
    ) -> Result<(), String> {
        let selection = context
            .resolve(self.selector)
            .and_then(|id| context.node(id))
            .and_then(Node::engine_param_snapshot)
            .is_some_and(|snapshot| snapshot.value == ParamValue::Int(1));
        for value in captured {
            emit(
                &value.target,
                &PresetCapture {
                    target: PresetTarget {
                        node: self.targets[usize::from(selection)],
                        aspect: None,
                    },
                    value: value.value.clone(),
                },
            )?;
        }
        Ok(())
    }

    fn prepare(&self, _: PresetContext<'_>, _: &PresetCapture) -> Result<Option<PresetPreparation>, String> {
        panic!("resolving a branch must not prepare or execute recall")
    }
}

#[test]
fn provider_reads_registration_and_missing_target_identity_invalidate_cached_branches() {
    let Document {
        mut engine,
        member,
        presets,
        ..
    } = document();
    let source = live_folder(&mut engine, "Provider source");
    let selector = live_parameter(&mut engine, "Selector");
    let target_a = live_parameter(&mut engine, "A");
    let target_b = live_parameter(&mut engine, "B");
    bind(&mut engine, member, source);
    let stored = key(&engine, member, source);
    let a = key(&engine, member, target_a).target;
    let b = key(&engine, member, target_b).target;
    let preset = add(&mut engine, presets, PRESET_TYPE, "Routed");
    write(&mut engine, preset, vec![(stored, local(10))]);

    let before_registration = engine.resolve_preset(preset).unwrap();
    assert_eq!(before_registration.unresolved_page(None, 1).count(), 1);
    let selector_uuid = uuid(&engine, selector);
    engine.register_preset_provider(
        "folder",
        Arc::new(RoutedProvider {
            selector: selector_uuid,
            targets: [a.node, b.node],
        }),
    );
    let initial = engine.resolve_preset(preset).unwrap();
    assert_eq!(initial.get(&a).unwrap().entry, local(10));
    set_int(&mut engine, target_a, -1);
    assert!(Arc::ptr_eq(&initial, &engine.resolve_preset(preset).unwrap()));

    set_int(&mut engine, selector, 1);
    let routed = engine.resolve_preset(preset).unwrap();
    assert!(routed.get(&a).is_none());
    assert!(!routed.get(&b).unwrap().missing_target);
    engine.edits.push(Edit::RemoveNode { node: target_b });
    engine.apply_edits().unwrap();
    assert!(engine.resolve_preset(preset).unwrap().get(&b).unwrap().missing_target);
    assert!(engine.undo().unwrap());
    assert!(!engine.resolve_preset(preset).unwrap().get(&b).unwrap().missing_target);

    engine.register_preset_provider(
        "folder",
        Arc::new(RoutedProvider {
            selector: selector_uuid,
            targets: [b.node, a.node],
        }),
    );
    let replacement = engine.resolve_preset(preset).unwrap();
    assert!(replacement.get(&b).is_none());
    assert_eq!(replacement.get(&a).unwrap().entry, local(10));
}

#[test]
fn local_reverse_indexes_track_shared_targets_page_splits_and_history() {
    let Document {
        mut engine,
        member,
        group,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let other_member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Other member");
    let source = live_parameter(&mut engine, "Source");
    let left = add(&mut engine, presets, PRESET_TYPE, "Left");
    let right = add(&mut engine, presets, PRESET_TYPE, "Right");
    let left_uuid = uuid(&engine, left);
    let right_uuid = uuid(&engine, right);
    bind(&mut engine, member, source);
    bind(&mut engine, other_member, source);
    let first = key(&engine, member, source);
    let second = key(&engine, other_member, source);
    write(
        &mut engine,
        left,
        vec![(first.clone(), local(1)), (second.clone(), local(2))],
    );
    write(&mut engine, right, vec![(first.clone(), PresetEntry::Excluded)]);

    let mut ordered = [left_uuid, right_uuid];
    ordered.sort();
    assert_eq!(
        engine
            .presets_storing_target(&first.target, None, 1)
            .collect::<Vec<_>>(),
        ordered[..1]
    );
    assert_eq!(
        engine
            .presets_storing_target(&first.target, Some(ordered[0]), 1)
            .collect::<Vec<_>>(),
        ordered[1..]
    );
    let extra: Vec<_> = (1..=600)
        .map(|index| {
            let target = PresetTarget {
                node: NodeUuid(uuid::Uuid::from_u128(index)),
                aspect: None,
            };
            (
                PresetStateKey {
                    member: first.member,
                    target,
                },
                local(3),
            )
        })
        .collect();
    let probe = extra[extra.len() / 2].0.target.clone();
    write(&mut engine, left, extra);
    assert_eq!(
        engine.presets_storing_target(&probe, None, 2).collect::<Vec<_>>(),
        [left_uuid]
    );
    assert!(engine.undo().unwrap());
    assert_eq!(engine.presets_storing_target(&probe, None, 2).count(), 0);
    assert!(engine.redo().unwrap());

    engine.edits.push(Edit::RemoveNode { node: member });
    engine.apply_edits().unwrap();
    assert_eq!(engine.presets_storing_member(first.member, None, 2).count(), 0);
    assert_eq!(engine.presets_storing_target(&probe, None, 2).count(), 0);
    assert_eq!(
        engine
            .presets_storing_target(&first.target, None, 2)
            .collect::<Vec<_>>(),
        [left_uuid]
    );
    assert!(engine.undo().unwrap());
    assert_eq!(
        engine.presets_storing_member(first.member, None, 2).collect::<Vec<_>>(),
        ordered
    );
    assert_eq!(
        engine
            .presets_storing_member(second.member, None, 2)
            .collect::<Vec<_>>(),
        [left_uuid]
    );

    let encoded = to_sparse_project_json_pretty(&engine).unwrap();
    let mut loaded = from_sparse_project_json::<TestNode>(&encoded).unwrap();
    assert_eq!(
        loaded.presets_storing_target(&probe, None, 2).collect::<Vec<_>>(),
        [left_uuid]
    );
    let left = loaded.node_id_by_uuid(left_uuid).unwrap();
    loaded.edits.push(Edit::RemoveNode { node: left });
    loaded.apply_edits().unwrap();
    assert_eq!(loaded.presets_storing_target(&probe, None, 2).count(), 0);
    assert_eq!(
        loaded
            .presets_storing_target(&first.target, None, 2)
            .collect::<Vec<_>>(),
        [right_uuid]
    );
}
