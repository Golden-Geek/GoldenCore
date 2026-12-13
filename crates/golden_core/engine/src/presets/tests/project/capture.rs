use std::sync::Arc;

use crate::presets::{
    PresetCapture, PresetCaptureMode, PresetContext, PresetDeclaration, PresetPreparation, PresetProvider,
    PresetTargetDeclaration, PresetUnresolvedReason,
};

use super::{
    resolution::{bind, key, live_folder, live_parameter, local, write},
    *,
};

fn set(engine: &mut Engine<TestNode>, node: NodeId, value: i32) {
    engine.edits.push(Edit::SetParam {
        node,
        value: ParamValue::Int(value),
        behaviour: ParameterEventBehaviour::Coalesce,
    });
    engine.apply_edits().unwrap();
}

fn read(engine: &Engine<TestNode>, preset: NodeId, key: &PresetStateKey) -> Option<PresetEntry> {
    engine.preset_local_states(preset).unwrap().get(key).cloned()
}

#[test]
fn include_all_and_changed_only_capture_against_defaults_and_the_resolved_parent() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let member_b = add(&mut engine, members, PRESET_MEMBER_TYPE, "Member B");
    add(&mut engine, members, PRESET_MEMBER_TYPE, "Unassigned");
    let node_a = live_parameter(&mut engine, "A");
    let node_b = live_parameter(&mut engine, "B");
    bind(&mut engine, member, node_a);
    bind(&mut engine, member_b, node_b);
    let a = key(&engine, member, node_a);
    let b = key(&engine, member_b, node_b);

    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let child_preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    let history = engine.undo_len();
    assert!(
        engine
            .capture_preset(parent, PresetCaptureMode::Update)
            .unwrap_err()
            .contains("has no local state")
    );
    let at_defaults = engine.capture_preset(parent, PresetCaptureMode::ChangedOnly).unwrap();
    assert!(at_defaults.was_empty);
    assert_eq!(at_defaults.local_count, 0);
    assert_eq!(
        at_defaults.skipped_members[0].reason,
        PresetUnresolvedReason::UnassignedSource
    );
    assert_eq!(engine.undo_len(), history);

    set(&mut engine, node_a, 5);
    set(&mut engine, node_b, 6);
    let history = engine.undo_len();
    let all = engine.capture_preset(parent, PresetCaptureMode::IncludeAll).unwrap();
    assert!(all.was_empty);
    assert_eq!(all.written, 2);
    assert_eq!(engine.undo_len(), history + 1);
    assert_eq!(read(&engine, parent, &a), Some(local(5)));
    assert_eq!(read(&engine, parent, &b), Some(local(6)));

    set(&mut engine, node_b, 9);
    let diff = engine
        .capture_preset(child_preset, PresetCaptureMode::ChangedOnly)
        .unwrap();
    assert_eq!(diff.written, 1);
    assert_eq!(read(&engine, child_preset, &a), None);
    assert_eq!(read(&engine, child_preset, &b), Some(local(9)));

    set(&mut engine, node_b, 6);
    let diff = engine
        .capture_preset(child_preset, PresetCaptureMode::ChangedOnly)
        .unwrap();
    assert_eq!(diff.inherited, 1);
    assert_eq!(diff.local_count, 0);
    assert!(engine.undo().unwrap());
    assert_eq!(read(&engine, child_preset, &b), Some(local(9)));
    assert!(engine.redo().unwrap());
    assert_eq!(read(&engine, child_preset, &b), None);

    write(
        &mut engine,
        child_preset,
        vec![(b.clone(), PresetEntry::pinned(ParamValue::Int(9)))],
    );
    engine
        .capture_preset(child_preset, PresetCaptureMode::ChangedOnly)
        .unwrap();
    assert_eq!(
        read(&engine, child_preset, &b),
        Some(PresetEntry::pinned(ParamValue::Int(6)))
    );
}

#[test]
fn update_refreshes_local_values_and_manual_selection_can_replace_an_exclusion() {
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
    let node_a = live_parameter(&mut engine, "A");
    let node_b = live_parameter(&mut engine, "B");
    let node_c = live_parameter(&mut engine, "C");
    bind(&mut engine, member, node_a);
    bind(&mut engine, member_b, node_b);
    bind(&mut engine, member_c, node_c);
    let a = key(&engine, member, node_a);
    let b = key(&engine, member_b, node_b);
    let c = key(&engine, member_c, node_c);
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    write(&mut engine, parent, vec![(c.clone(), local(12))]);
    write(
        &mut engine,
        preset,
        vec![
            (a.clone(), PresetEntry::pinned(ParamValue::Int(1))),
            (b.clone(), PresetEntry::Excluded),
        ],
    );

    set(&mut engine, node_a, 4);
    set(&mut engine, node_b, 9);
    set(&mut engine, node_c, 18);
    let update = engine.capture_preset(preset, PresetCaptureMode::Update).unwrap();
    assert_eq!(update.written, 1);
    assert_eq!(read(&engine, preset, &a), Some(PresetEntry::pinned(ParamValue::Int(4))));
    assert_eq!(read(&engine, preset, &b), Some(PresetEntry::Excluded));
    assert_eq!(read(&engine, preset, &c), None);
    assert_eq!(
        engine.resolve_preset(preset).unwrap().get(&c.target).unwrap().entry,
        local(12)
    );

    let whole_member = PresetCaptureMode::ManualSelection {
        members: vec![b.member],
        slots: Vec::new(),
    };
    assert_eq!(engine.capture_preset(preset, whole_member).unwrap().written, 0);
    assert_eq!(read(&engine, preset, &b), Some(PresetEntry::Excluded));

    let mut stale_slot = c.clone();
    stale_slot.target.aspect = Some("unavailable".into());
    let explicit = PresetCaptureMode::ManualSelection {
        members: vec![c.member],
        slots: vec![b.clone(), stale_slot.clone()],
    };
    let manual = engine.capture_preset(preset, explicit).unwrap();
    assert_eq!(manual.written, 2);
    assert_eq!(manual.missing_slots, vec![stale_slot]);
    assert_eq!(read(&engine, preset, &b), Some(local(9)));
    assert_eq!(read(&engine, preset, &c), Some(local(18)));

    engine.edits.push(Edit::RemoveNode { node: node_a });
    engine.apply_edits().unwrap();
    let after_removal = engine.capture_preset(preset, PresetCaptureMode::Update).unwrap();
    assert_eq!(after_removal.written, 0);
    assert_eq!(
        after_removal.skipped_members[0].reason,
        PresetUnresolvedReason::MissingSource(a.target.node)
    );
    assert_eq!(read(&engine, preset, &a), Some(PresetEntry::pinned(ParamValue::Int(4))));
}

struct PairProvider {
    values: [NodeUuid; 2],
    duplicate_slot: bool,
}

impl PairProvider {
    fn slot(context: PresetContext<'_>) -> PresetTarget {
        PresetTarget {
            node: context.source().node_data().meta.uuid,
            aspect: Some("pair".into()),
        }
    }
}

impl PresetProvider for PairProvider {
    fn declare(&self, context: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        Ok(PresetDeclaration {
            targets: vec![PresetTargetDeclaration {
                target: Self::slot(context),
                label: "Pair".into(),
                default: Some(ParamValue::Vec2(0.0, 0.0).into()),
            }],
            ..Default::default()
        })
    }

    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        let value = |node| {
            context
                .resolve(node)
                .and_then(|id| context.node(id))
                .and_then(|node| node.engine_param_snapshot())
                .and_then(|state| state.value.as_float())
                .ok_or("pair target unavailable")
        };
        let capture = PresetCapture {
            target: Self::slot(context),
            value: ParamValue::Vec2(value(self.values[0])?, value(self.values[1])?).into(),
        };
        Ok(if self.duplicate_slot {
            vec![capture.clone(), capture]
        } else {
            vec![capture]
        })
    }

    fn resolve(
        &self,
        _: PresetContext<'_>,
        captured: &[PresetCapture],
        emit: &mut dyn FnMut(&PresetTarget, &PresetCapture) -> Result<(), String>,
    ) -> Result<(), String> {
        for capture in captured {
            let ParamValue::Vec2(a, b) = capture.value.value() else {
                return Err("pair must be a Vec2".into());
            };
            for (node, value) in self.values.into_iter().zip([a, b]) {
                emit(
                    &capture.target,
                    &PresetCapture {
                        target: PresetTarget { node, aspect: None },
                        value: ParamValue::Int(*value as i32).into(),
                    },
                )?;
            }
        }
        Ok(())
    }

    fn prepare(&self, _: PresetContext<'_>, _: &PresetCapture) -> Result<Option<PresetPreparation>, String> {
        panic!("capture must not prepare or apply recall")
    }
}

#[test]
fn changed_only_compares_every_expanded_target_and_a_bad_provider_cannot_partly_capture() {
    let Document {
        mut engine,
        group,
        member,
        presets,
        ..
    } = document();
    let members = child(&engine, group, "Members");
    let member_b = add(&mut engine, members, PRESET_MEMBER_TYPE, "Member B");
    let pair_member = add(&mut engine, members, PRESET_MEMBER_TYPE, "Pair Member");
    let node_a = live_parameter(&mut engine, "A");
    let node_b = live_parameter(&mut engine, "B");
    let folder = live_folder(&mut engine, "Pair source");
    bind(&mut engine, member, node_a);
    bind(&mut engine, member_b, node_b);
    bind(&mut engine, pair_member, folder);
    let a = key(&engine, member, node_a);
    let b = key(&engine, member_b, node_b);
    let mut pair = key(&engine, pair_member, folder);
    pair.target.aspect = Some("pair".into());
    let values = [a.target.node, b.target.node];
    engine.register_preset_provider(
        "folder",
        Arc::new(PairProvider {
            values,
            duplicate_slot: false,
        }),
    );
    let parent = add(&mut engine, presets, PRESET_TYPE, "Parent");
    let preset = add(&mut engine, parent, PRESET_TYPE, "Child");
    set(&mut engine, node_a, 7);
    set(&mut engine, node_b, 8);
    engine
        .capture_preset(
            parent,
            PresetCaptureMode::ManualSelection {
                members: vec![a.member, b.member],
                slots: Vec::new(),
            },
        )
        .unwrap();
    let report = engine.capture_preset(preset, PresetCaptureMode::ChangedOnly).unwrap();
    assert_eq!(report.local_count, 0);
    assert_eq!(read(&engine, preset, &pair), None);

    set(&mut engine, node_b, 10);
    let report = engine.capture_preset(preset, PresetCaptureMode::ChangedOnly).unwrap();
    assert_eq!(report.written, 2);
    assert_eq!(
        read(&engine, preset, &pair),
        Some(PresetEntry::local(ParamValue::Vec2(7.0, 10.0)))
    );
    assert_eq!(read(&engine, preset, &a), None);
    assert_eq!(read(&engine, preset, &b), Some(local(10)));

    engine.register_preset_provider(
        "folder",
        Arc::new(PairProvider {
            values,
            duplicate_slot: true,
        }),
    );
    set(&mut engine, node_a, 99);
    let state_before = engine.preset_local_states(preset).unwrap().clone();
    let history = engine.undo_len();
    assert!(
        engine
            .capture_preset(preset, PresetCaptureMode::IncludeAll)
            .unwrap_err()
            .contains("same slot more than once")
    );
    assert_eq!(engine.preset_local_states(preset).unwrap(), &state_before);
    assert_eq!(engine.undo_len(), history);
}
