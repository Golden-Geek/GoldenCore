//! Bounded Matrix reads and stored cell edits.

use std::collections::{HashMap, HashSet};

use golden_protocol::{
    UiPresetCellChange, UiPresetEntryState, UiPresetMatrixCell, UiPresetMatrixRow, UiPresetQueryResult,
    UiPresetSlotChoice,
};

use crate::{
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
    parameter::{ParamValue, Parameter},
};

use super::{
    NodeEnablementPreset, PRESET_MEMBER_TYPE, ParameterPresetProvider, PresetDeclaration, PresetEntry, PresetOrigin,
    PresetProvider, PresetResolution, PresetStateKey, PresetTarget, PresetValue,
    authoring::{count, native_target, node, target_label, ui_entry_state, ui_origin, ui_target},
    edit_states,
    options::{BranchOverrides, provider_values},
    parameter::prepare_parameter_destination,
    tree::{PresetBranch, PresetRead, member_provider, source_uuid},
};

const MAX_ROWS: usize = 48;
const MAX_COLUMNS: usize = 12;

pub(super) fn cells<T: Node>(
    engine: &Engine<T>,
    group: NodeUuid,
    presets: Vec<NodeUuid>,
    rows: Vec<UiPresetMatrixRow>,
) -> Result<UiPresetQueryResult, String> {
    if rows.len() > MAX_ROWS || presets.len() > MAX_COLUMNS {
        return Err(format!(
            "Preset Matrix accepts up to {MAX_ROWS} rows and {MAX_COLUMNS} columns per request"
        ));
    }
    let group = node(engine, group)?;
    let rows = rows
        .into_iter()
        .map(|row| Ok((node(engine, row.member)?, row.target.map(native_target))))
        .collect::<Result<Vec<_>, String>>()?;
    let mut columns = Vec::with_capacity(presets.len());
    for preset in presets {
        let preset_id = node(engine, preset)?;
        let branch = PresetBranch::read(engine, preset_id)?;
        if branch.group != group {
            return Err("Preset Matrix columns must belong to the requested group".into());
        }
        let resolution = engine.resolve_preset(preset_id)?;
        let overrides = BranchOverrides::read(engine, &branch);
        let mut declarations = HashMap::new();
        let mut column = Vec::with_capacity(rows.len());
        for (member_id, target) in &rows {
            let member = engine
                .nodes
                .get(*member_id)
                .filter(|member| {
                    member.get_type() == PRESET_MEMBER_TYPE
                        && member
                            .node_data()
                            .parent
                            .and_then(|parent| super::member_group(engine, parent))
                            == Some(branch.group)
                })
                .ok_or("Preset Matrix rows must belong to the requested group")?;
            let declaration = match declarations.entry(*member_id) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => entry.insert(declare(engine, member, &overrides)?),
            };
            column.push(cell(
                engine,
                &branch,
                &resolution,
                member,
                target.as_ref(),
                declaration.as_ref(),
                &overrides,
            ));
        }
        columns.push(column);
    }
    Ok(UiPresetQueryResult::MatrixCells { columns })
}

fn cell<T: Node>(
    engine: &Engine<T>,
    branch: &PresetBranch<'_>,
    resolution: &PresetResolution,
    member: &T,
    target: Option<&PresetTarget>,
    declaration: Option<&PresetDeclaration>,
    overrides: &BranchOverrides,
) -> UiPresetMatrixCell {
    let member_id = member.node_data().meta.uuid;
    let source = source_uuid(engine, member);
    let direct = source
        .filter(|source| {
            declaration.is_some_and(|declaration| declaration.explicit_parameter)
                || engine.node_id_by_uuid(*source).is_none()
        })
        .map(|node| PresetTarget { node, aspect: None });
    let target = target.or_else(|| {
        direct.as_ref().filter(|target| {
            let key = |target| PresetStateKey {
                member: member_id,
                target,
            };
            let enabled = key(PresetTarget::node_enablement(target.node));
            let value = key((*target).clone());
            branch.levels.iter().any(|level| level.states.get(&value).is_some())
                || !branch.levels.iter().any(|level| level.states.get(&enabled).is_some())
        })
    });
    let value_editor_targets = declaration.and_then(|declaration| declaration.value_editor_targets.as_ref());
    if let Some(target) = target
        && value_editor_targets.is_some_and(|targets| !targets.contains(target))
    {
        return UiPresetMatrixCell::default();
    }
    let key = target.map(|target| PresetStateKey {
        member: member_id,
        target: target.clone(),
    });
    let exclusion = overrides.exclusion(PresetRead::untracked(engine), member_id);
    let start = branch
        .levels
        .iter()
        .position(|level| Some(level.preset) == exclusion)
        .unwrap_or(0);
    let nearest = branch.levels[start..].iter().rev().find_map(|level| match &key {
        Some(key) => level
            .states
            .get(key)
            .map(|entry| (level.preset, key.target.clone(), entry)),
        None => level
            .states
            .member_entries(member_id)
            .next()
            .map(|(key, entry)| (level.preset, key.target.clone(), entry)),
    });
    let local = nearest
        .as_ref()
        .is_some_and(|(preset, _, _)| *preset == branch.selected())
        || (nearest.is_none() && exclusion == Some(branch.selected()));
    let destinations = resolution.matrix_destinations(member_id, target);
    let conflict = destinations.conflict.as_ref().and_then(|target| resolution.get(target));
    let declared = declaration.is_some_and(|declaration| match target {
        Some(target) => declaration.targets.iter().any(|slot| slot.target == *target),
        None => !declaration.targets.is_empty(),
    });
    let missing = declaration.is_none()
        || destinations.missing
        || target.is_some_and(|target| !declared || engine.node_id_by_uuid(target.node).is_none());
    let entry = nearest.as_ref().map(|(_, _, entry)| *entry);
    let value = target
        .and(entry)
        .and_then(PresetEntry::value)
        .map(|value| value.value().clone());
    let resolved_value = destinations
        .first_live
        .as_ref()
        .filter(|_| target.is_some() && destinations.count == 1)
        .and_then(|target| resolution.get(target))
        .and_then(|row| row.entry.value())
        .map(|value| value.value().clone());
    let editable_value = target.filter(|_| declared && !missing).and_then(|target| {
        if target.is_node_enablement() {
            editable_enablement(engine, target)
        } else {
            editable_parameter(engine, target).map(|parameter| parameter.value.clone())
        }
    });
    UiPresetMatrixCell {
        target: target.map(ui_target),
        state: entry
            .map(ui_entry_state)
            .or(exclusion.map(|_| UiPresetEntryState::Excluded)),
        value,
        resolved_value,
        origin: nearest.map(|(preset, slot, _)| {
            ui_origin(
                engine,
                &PresetOrigin {
                    preset,
                    member: member_id,
                    slot,
                },
            )
        }),
        destinations: destinations.count,
        value_slots: value_editor_targets
            .filter(|_| target.is_none())
            .map(|targets| count(targets.len())),
        missing,
        conflict: conflict.map(|row| ui_origin(engine, &row.origin)),
        local,
        editable_value,
        declared,
    }
}

pub(super) fn slots<T: Node>(
    engine: &Engine<T>,
    preset: NodeId,
    member: NodeId,
    offset: usize,
    limit: usize,
) -> Result<UiPresetQueryResult, String> {
    let (member, _) = engine.option_branch(member, Some(preset))?;
    let branch = PresetBranch::read(engine, preset)?;
    let overrides = BranchOverrides::read(engine, &branch);
    let mut seen = HashSet::new();
    let mut rows = Vec::with_capacity(limit);
    let mut total = 0;
    let mut push = |target: &PresetTarget, label: &dyn Fn() -> String| {
        if seen.insert(target.clone()) {
            if total >= offset && rows.len() < limit {
                rows.push(UiPresetSlotChoice {
                    target: ui_target(target),
                    label: label(),
                });
            }
            total += 1;
        }
    };
    let declaration = declare(engine, member, &overrides)?;
    let visible = declaration
        .as_ref()
        .and_then(|declaration| declaration.value_editor_targets.as_ref());
    if let Some(declaration) = &declaration {
        for slot in &declaration.targets {
            if visible.is_none_or(|targets| targets.contains(&slot.target)) {
                push(&slot.target, &|| slot.label.clone());
            }
        }
    }
    if visible.is_none() {
        for level in branch.levels.iter().rev() {
            for (key, _) in level.states.member_entries(member.node_data().meta.uuid) {
                push(&key.target, &|| target_label(engine, &key.target));
            }
        }
    }
    Ok(UiPresetQueryResult::MatrixSlots {
        rows,
        total: count(total),
    })
}

pub(super) fn set_cell<T: Node>(
    engine: &mut Engine<T>,
    preset: NodeId,
    slot: PresetStateKey,
    change: UiPresetCellChange,
) -> Result<(), String> {
    let (member, _) = engine.option_branch(node(engine, slot.member)?, Some(preset))?;
    let branch = PresetBranch::read(engine, preset)?;
    let local = branch.levels.last().expect("validated branch").states.get(&slot);
    let overrides = BranchOverrides::read(engine, &branch);
    let exclusion = overrides.exclusion(PresetRead::untracked(engine), slot.member);
    let start = branch
        .levels
        .iter()
        .position(|level| Some(level.preset) == exclusion)
        .unwrap_or(0);
    let current = branch.levels[start..]
        .iter()
        .rev()
        .find_map(|level| level.states.get(&slot));
    let entry = match change {
        UiPresetCellChange::Inherit => None,
        UiPresetCellChange::Pin => Some(PresetEntry::Pinned(
            current
                .and_then(PresetEntry::value)
                .ok_or("capture a value before pinning this preset slot")?
                .clone(),
        )),
        UiPresetCellChange::Exclude => {
            if current.is_none() {
                require_declared(engine, member, &overrides, &slot.target)?;
            }
            Some(PresetEntry::Excluded)
        }
        UiPresetCellChange::Value { value } => {
            require_declared(engine, member, &overrides, &slot.target)?;
            let state = if slot.target.is_node_enablement() {
                if !matches!(value, ParamValue::Bool(_)) || editable_enablement(engine, &slot.target).is_none() {
                    return Err("this Enabled slot requires a Boolean and a disableable node".into());
                }
                PresetValue::from(value)
            } else {
                let parameter = editable_parameter(engine, &slot.target)
                    .ok_or("this provider slot has no typed parameter editor")?;
                let mut state = current
                    .and_then(PresetEntry::value)
                    .map_or_else(|| parameter.value.clone().into(), Clone::clone)
                    .parameter_state();
                state.value = value;
                PresetValue::from(prepare_parameter_destination(parameter, state)?)
            };
            Some(if matches!(local, Some(PresetEntry::Pinned(_))) {
                PresetEntry::pinned(state)
            } else {
                PresetEntry::local(state)
            })
        }
    };
    if local == entry.as_ref() {
        return Ok(());
    }
    let mut updated = branch.levels.last().expect("validated branch").states.clone();
    if let Some(entry) = entry {
        updated.insert(slot, entry)?;
    } else {
        updated.remove(&slot);
    }
    let editors = super::stored_parameters::edits(engine, preset, &updated);
    engine.edits.push(edit_states(preset, move |states| {
        *states = updated;
        Ok(())
    }));
    for edit in editors {
        engine.edits.push(edit);
    }
    engine.apply_edits().map_err(|error| error.to_string())
}

fn declare<T: Node>(
    engine: &Engine<T>,
    member: &T,
    overrides: &BranchOverrides,
) -> Result<Option<PresetDeclaration>, String> {
    let values = provider_values(engine, member, overrides);
    member_provider(engine, member, &values)
        .ok()
        .map(|(provider, context)| {
            let mut declaration = provider.declare(context)?;
            if declaration.explicit_parameter {
                declaration
                    .targets
                    .extend(NodeEnablementPreset::declare(context.source(), "Enabled"));
            }
            Ok(declaration)
        })
        .transpose()
}

fn require_declared<T: Node>(
    engine: &Engine<T>,
    member: &T,
    overrides: &BranchOverrides,
    target: &PresetTarget,
) -> Result<(), String> {
    if declare(engine, member, overrides)?.is_some_and(|info| info.targets.iter().any(|slot| slot.target == *target)) {
        Ok(())
    } else {
        Err("the provider no longer declares this preset slot".into())
    }
}

pub(super) fn editable_parameter<'a, T: Node>(engine: &'a Engine<T>, target: &PresetTarget) -> Option<&'a Parameter> {
    if target.aspect.is_some() {
        return None;
    }
    let id = engine.node_id_by_uuid(target.node)?;
    let parameter = engine.nodes.get(id)?.as_any().downcast_ref::<Parameter>()?;
    let options = HashMap::new();
    let (_, context) = engine.preset_provider(id, &options)?;
    ParameterPresetProvider.declare(context).ok()?;
    Some(parameter)
}

pub(super) fn editable_enablement<T: Node>(engine: &Engine<T>, target: &PresetTarget) -> Option<ParamValue> {
    if !target.is_node_enablement() {
        return None;
    }
    let id = engine.node_id_by_uuid(target.node)?;
    NodeEnablementPreset::value(engine.nodes.get(id)?, target)
}
