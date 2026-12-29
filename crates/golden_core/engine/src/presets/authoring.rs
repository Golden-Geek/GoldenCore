//! Shared preset operations for the workbench, automation and scripts.

use std::collections::HashMap;

use golden_protocol::{
    UiCreateUserItemInitialParam, UiPresetCaptureMode, UiPresetEdit, UiPresetEditResult, UiPresetEntryState,
    UiPresetMemberOption, UiPresetMembership, UiPresetMembershipDestination, UiPresetOptionValue, UiPresetOrigin,
    UiPresetQuery, UiPresetQueryResult, UiPresetRecallMode, UiPresetRecallScope, UiPresetResolvedRow, UiPresetSlot,
    UiPresetSlotChoice, UiPresetTarget,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    engine::Engine,
    node::{DeclId, Node, NodeId, NodeUuid},
    parameter::{NodeReference, ParamValue},
};

use super::{
    NodeEnablementPreset, PRESET_GROUP_TYPE, PRESET_MEMBER_TYPE, PresetCaptureMode, PresetEntry, PresetMemberOption,
    PresetOrigin, PresetRecallMode, PresetRecallReport, PresetRecallScope, PresetRecallWarningKind, PresetStateKey,
    PresetTarget, PresetUnresolvedReason,
    model::project_manager,
    navigation::adjacent_preset,
    options::{BranchOverrides, RECALL_MODE, default_load_mode, missing_group_option_edits, provider_values},
    tree::{PresetBranch, PresetRead, children, collection_folder, member_provider, members, source_uuid},
};

pub(crate) fn apply<T: Node>(engine: &mut Engine<T>, operation: &str, payload: Value) -> Result<Value, String> {
    if operation != "edit" {
        return Err(format!("unsupported preset operation '{operation}'"));
    }
    let request = serde_json::from_value(payload).map_err(|error| error.to_string())?;
    let result = match request {
        UiPresetEdit::AddMember { source, destination } => {
            let membership = add_member(engine, source, destination)?;
            UiPresetEditResult::AddedMember {
                member_node: node(engine, membership.member)?,
                membership,
            }
        }
        UiPresetEdit::SaveSource {
            preset,
            source,
            add_to_group,
            aspect,
        } => {
            let preset_id = node(engine, preset)?;
            let group = PresetBranch::read(engine, preset_id)?.group;
            let group_uuid = engine
                .nodes
                .get(group)
                .expect("validated preset group")
                .node_data()
                .meta
                .uuid;
            let folder = collection_folder(engine, group, "members").ok_or("invalid preset group")?;
            if !add_to_group && !members(engine, folder).any(|member| source_uuid(engine, member) == Some(source)) {
                return Err("add the source to this preset group before saving".into());
            }
            let membership = add_member(
                engine,
                source,
                UiPresetMembershipDestination::ExistingGroup { group: group_uuid },
            )?;
            let (members, slots) = if let Some(aspect) = aspect {
                (
                    Vec::new(),
                    vec![PresetStateKey {
                        member: membership.member,
                        target: PresetTarget {
                            node: source,
                            aspect: Some(aspect.into()),
                        },
                    }],
                )
            } else {
                (vec![membership.member], Vec::new())
            };
            let report = engine.capture_preset(preset_id, PresetCaptureMode::ManualSelection { members, slots })?;
            if !report.skipped_members.is_empty() || !report.missing_slots.is_empty() {
                return Err("the source could not be saved to the preset".into());
            }
            capture_result(engine, report)
        }
        UiPresetEdit::ExcludeMember {
            preset,
            member,
            excluded,
        } => {
            engine.exclude_preset_member(node(engine, preset)?, node(engine, member)?, excluded)?;
            UiPresetEditResult::SetMemberOption
        }
        UiPresetEdit::Capture { preset, mode } => {
            let report = engine.capture_preset(node(engine, preset)?, capture_mode(mode))?;
            capture_result(engine, report)
        }
        UiPresetEdit::Recall { preset, mode, scope } => {
            let mode = match mode {
                UiPresetRecallMode::Immediate => PresetRecallMode::Immediate,
                UiPresetRecallMode::Timed => PresetRecallMode::Timed,
            };
            let targets;
            let slot_key;
            let scope = match scope {
                UiPresetRecallScope::All => PresetRecallScope::All,
                UiPresetRecallScope::Member { member } => {
                    engine.option_branch(node(engine, member)?, Some(node(engine, preset)?))?;
                    PresetRecallScope::Member(member)
                }
                UiPresetRecallScope::Slot { slot } => {
                    engine.option_branch(node(engine, slot.member)?, Some(node(engine, preset)?))?;
                    slot_key = native_slot(slot);
                    PresetRecallScope::Slot(&slot_key)
                }
                UiPresetRecallScope::Targets { targets: selected } => {
                    targets = selected.into_iter().map(native_target).collect::<Vec<_>>();
                    PresetRecallScope::Targets(&targets)
                }
            };
            let report = engine.recall_preset(node(engine, preset)?, mode, scope)?;
            recall_result(engine, report)
        }
        UiPresetEdit::RecallAdjacent { direction } => match adjacent_preset(engine, direction) {
            Some(target) => {
                let report = engine.recall_preset(target, PresetRecallMode::Timed, PresetRecallScope::All)?;
                recall_result(engine, report)
            }
            None => UiPresetEditResult::NoAdjacentPreset,
        },
        UiPresetEdit::SetMemberOption {
            preset,
            member,
            option,
            value,
        } => {
            let option = match &option {
                UiPresetMemberOption::RecallMode => PresetMemberOption::RecallMode,
                UiPresetMemberOption::RecallPercentage => PresetMemberOption::RecallPercentage,
                UiPresetMemberOption::Provider { name } => PresetMemberOption::Provider(name),
            };
            engine.set_preset_member_option(
                node(engine, member)?,
                preset.map(|id| node(engine, id)).transpose()?,
                option,
                value,
            )?;
            UiPresetEditResult::SetMemberOption
        }
        UiPresetEdit::SetCell { preset, slot, change } => {
            super::matrix::set_cell(engine, node(engine, preset)?, native_slot(slot), change)?;
            UiPresetEditResult::SetCell
        }
    };
    serde_json::to_value(result).map_err(|error| error.to_string())
}

pub(crate) fn query<T: Node>(engine: &Engine<T>, payload: &Value) -> Result<Value, String> {
    let request = UiPresetQuery::deserialize(payload).map_err(|error| error.to_string())?;
    let result =
        match request {
            UiPresetQuery::Preset { preset, after, limit } => inspect_preset(engine, preset, after, page_limit(limit))?,
            UiPresetQuery::Slots {
                preset,
                member,
                offset,
                limit,
            } => {
                let (member, branch) = engine.option_branch(node(engine, member)?, Some(node(engine, preset)?))?;
                let overrides = branch
                    .map(|branch| BranchOverrides::read(engine, &branch))
                    .unwrap_or_default();
                let values = provider_values(engine, member, &overrides);
                let (provider, context) =
                    member_provider(engine, member, &values).map_err(|reason| unresolved_reason(engine, reason))?;
                let mut declaration = provider.declare(context)?;
                if declaration.explicit_parameter {
                    declaration
                        .targets
                        .extend(NodeEnablementPreset::declare(context.source(), "Enabled"));
                }
                let mut rows = declaration.targets.into_iter().skip(offset as usize);
                let rows_page = rows
                    .by_ref()
                    .take(page_limit(limit))
                    .map(|choice| UiPresetSlotChoice {
                        target: ui_target(&choice.target),
                        label: choice.label,
                    })
                    .collect::<Vec<_>>();
                let next = rows.next().map(|_| offset.saturating_add(count(rows_page.len())));
                UiPresetQueryResult::Slots { rows: rows_page, next }
            }
            UiPresetQuery::MemberOptions { preset, member } => {
                let member = node(engine, member)?;
                let preset = preset.map(|id| node(engine, id)).transpose()?;
                let effective = engine.preset_member_options(member, preset)?;
                let (member, branch) = engine.option_branch(member, preset)?;
                let mut options = vec![
                    UiPresetOptionValue {
                        option: UiPresetMemberOption::RecallMode,
                        label: "Load Mode".into(),
                        value: effective.recall_mode.value,
                        origin: effective.recall_mode.origin,
                    },
                    UiPresetOptionValue {
                        option: UiPresetMemberOption::RecallPercentage,
                        label: "Set at %".into(),
                        value: effective.recall_percentage.value,
                        origin: effective.recall_percentage.origin,
                    },
                ];
                let overrides = branch
                    .map(|branch| BranchOverrides::read(engine, &branch))
                    .unwrap_or_default();
                let values = provider_values(engine, member, &overrides);
                let labels = if let Ok((provider, context)) = member_provider(engine, member, &values) {
                    provider
                        .declare(context)?
                        .options
                        .into_iter()
                        .chain(provider.group_options(context))
                        .map(|option| (option.name, option.label))
                        .collect()
                } else {
                    HashMap::new()
                };
                options.extend(effective.provider.into_iter().map(|(name, option)| {
                    UiPresetOptionValue {
                        label: labels
                            .get(name.as_str())
                            .map_or_else(|| name.clone(), |label| (*label).into()),
                        option: UiPresetMemberOption::Provider { name },
                        value: option.value,
                        origin: option.origin,
                    }
                }));
                UiPresetQueryResult::MemberOptions { options }
            }
            UiPresetQuery::ForSource { source } => {
                let eligible = engine
                    .node_id_by_uuid(source)
                    .is_some_and(|id| engine.preset_provider(id, &HashMap::new()).is_some());
                let memberships = project_manager(engine)
                    .into_iter()
                    .flat_map(|manager| children(engine, manager))
                    .filter_map(|group| {
                        collection_folder(engine, group.id(), "members")
                            .map(|folder| (group.node_data().meta.uuid, folder))
                    })
                    .flat_map(|(group, folder)| {
                        members(engine, folder).filter_map(move |member| {
                            (source_uuid(engine, member) == Some(source)).then(|| UiPresetMembership {
                                group,
                                member: member.node_data().meta.uuid,
                            })
                        })
                    })
                    .collect();
                UiPresetQueryResult::ForSource {
                    eligible,
                    memberships,
                    last_loaded: engine.last_loaded_preset(),
                }
            }
            UiPresetQuery::Participation {
                member,
                presets,
                target,
            } => {
                if presets.len() > 128 {
                    return Err("a participation request accepts at most 128 presets".into());
                }
                let member_id = node(engine, member)?;
                let target = target.map(native_target);
                let mut matching = Vec::new();
                for preset in presets {
                    let (_, branch) = engine.option_branch(member_id, Some(node(engine, preset)?))?;
                    let branch = branch.expect("requested a preset branch");
                    let overrides = BranchOverrides::read(engine, &branch);
                    let exclusion = overrides.exclusion(PresetRead::untracked(engine), member);
                    let start = branch
                        .levels
                        .iter()
                        .position(|level| Some(level.preset) == exclusion)
                        .unwrap_or(0);
                    let participates = target.as_ref().map_or_else(
                    || {
                        let mut slots = std::collections::HashSet::new();
                        branch.levels[start..].iter().rev().any(|level| {
                            level.states.member_entries(member)
                                .any(|(slot, entry)| slots.insert(&slot.target) && entry.value().is_some())
                        })
                    },
                    |target| {
                        let nearest = |target| {
                            let key = PresetStateKey { member, target };
                            branch.levels[start..].iter().rev().find_map(|level| level.states.get(&key))
                        };
                        if let Some(entry) = nearest(target.clone()) {
                            return entry.value().is_some();
                        }
                        target.is_node_enablement()
                            && matches!(
                                nearest(PresetTarget { node: target.node, aspect: None }).and_then(PresetEntry::value),
                                Some(super::PresetValue::Parameter(state)) if state.enabled.is_some()
                            )
                    },
                );
                    if participates {
                        matching.push(preset);
                    }
                }
                UiPresetQueryResult::Participation { presets: matching }
            }
            UiPresetQuery::Progress { preset } => UiPresetQueryResult::Progress {
                elapsed_fraction: engine.preset_recall_progress(preset),
            },
            UiPresetQuery::ActiveLoads => UiPresetQueryResult::ActiveLoads {
                loads: engine.active_preset_loads(),
            },
            UiPresetQuery::MatrixCells { group, presets, rows } => super::matrix::cells(engine, group, presets, rows)?,
            UiPresetQuery::MatrixSlots {
                preset,
                member,
                offset,
                limit,
            } => super::matrix::slots(
                engine,
                node(engine, preset)?,
                node(engine, member)?,
                offset as usize,
                page_limit(limit),
            )?,
        };
    serde_json::to_value(result).map_err(|error| error.to_string())
}

fn inspect_preset<T: Node>(
    engine: &Engine<T>,
    preset: NodeUuid,
    after: Option<UiPresetTarget>,
    limit: usize,
) -> Result<UiPresetQueryResult, String> {
    let id = node(engine, preset)?;
    let resolution = engine.resolve_preset(id)?;
    let transition = engine.resolve_preset_transition(id)?;
    let after = after.map(native_target);
    let mut page = resolution.page(after.as_ref(), limit + 1);
    let rows = page
        .by_ref()
        .take(limit)
        .map(|row| UiPresetResolvedRow {
            target: ui_target(&row.target),
            label: target_label(engine, &row.target),
            state: ui_entry_state(&row.entry),
            value: row.entry.value().map(|value| value.value().clone()),
            origin: ui_origin(engine, &row.origin),
            conflicts: row.conflicts.iter().map(|origin| ui_origin(engine, origin)).collect(),
            missing_target: row.missing_target,
        })
        .collect::<Vec<_>>();
    let next = page.next().and_then(|_| rows.last().map(|row| row.target.clone()));
    Ok(UiPresetQueryResult::Preset {
        preset,
        group: resolution.group,
        local_count: count(engine.preset_local_states(id)?.len()),
        conflict_count: count(resolution.conflict_count()),
        unresolved_count: count(resolution.unresolved_count()),
        duration_seconds: transition.duration.as_secs_f64(),
        duration_origin: transition.duration_origin,
        curve: transition.curve,
        curve_origin: transition.curve_origin,
        rows,
        next,
    })
}

fn add_member<T: Node>(
    engine: &mut Engine<T>,
    source: NodeUuid,
    destination: UiPresetMembershipDestination,
) -> Result<UiPresetMembership, String> {
    let source_id = node(engine, source)?;
    let options = HashMap::new();
    let (provider, context) = engine
        .preset_provider(source_id, &options)
        .ok_or("this node does not support presets")?;
    let declaration = provider.declare(context)?;
    let label = context.source().node_data().meta.label.clone();
    let source_parameter = context.source().as_any().downcast_ref::<crate::parameter::Parameter>();
    let load_mode = default_load_mode(source_parameter.map(|parameter| &parameter.value));
    let manager = project_manager(engine).ok_or("the project has no preset manager")?;
    let group = match destination {
        UiPresetMembershipDestination::ExistingGroup { group } => node(engine, group)?,
        UiPresetMembershipDestination::NewGroup { label } => engine
            .ui_apply_create_user_item(manager, PRESET_GROUP_TYPE.into(), Some(label), vec![])
            .map_err(|error| error.to_string())?,
    };
    let group_uuid = engine
        .nodes
        .get(group)
        .ok_or("the preset group is unavailable")?
        .node_data()
        .meta
        .uuid;
    let folder = collection_folder(engine, group, "members").ok_or("invalid preset group")?;
    let existing = members(engine, folder).find(|member| source_uuid(engine, member) == Some(source));
    if let Some(member) = existing {
        let membership = UiPresetMembership {
            group: group_uuid,
            member: member.node_data().meta.uuid,
        };
        let member = member.id();
        ensure_group_options(engine, member)?;
        return Ok(membership);
    }
    let member = engine
        .ui_apply_create_user_item(
            folder,
            PRESET_MEMBER_TYPE.into(),
            Some(label),
            vec![
                UiCreateUserItemInitialParam {
                    decl_id: DeclId("source".into()),
                    value: ParamValue::Reference(NodeReference::new(source)),
                },
                UiCreateUserItemInitialParam {
                    decl_id: DeclId(RECALL_MODE.into()),
                    value: ParamValue::Enum(load_mode.into()),
                },
            ],
        )
        .map_err(|error| error.to_string())?;
    for option in declaration.options {
        engine.set_preset_member_option(
            member,
            None,
            PresetMemberOption::Provider(option.name),
            Some(option.default),
        )?;
    }
    ensure_group_options(engine, member)?;
    let member = engine
        .nodes
        .get(member)
        .ok_or("the preset membership is unavailable")?
        .node_data()
        .meta
        .uuid;
    Ok(UiPresetMembership {
        group: group_uuid,
        member,
    })
}

fn ensure_group_options<T: Node>(engine: &mut Engine<T>, id: NodeId) -> Result<(), String> {
    let edits = engine
        .nodes
        .get(id)
        .map(|member| missing_group_option_edits(engine, member))
        .unwrap_or_default();
    if !edits.is_empty() {
        for edit in edits {
            engine.edits.push(edit);
        }
        engine.apply_edits().map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn capture_mode(mode: UiPresetCaptureMode) -> PresetCaptureMode {
    match mode {
        UiPresetCaptureMode::IncludeAll => PresetCaptureMode::IncludeAll,
        UiPresetCaptureMode::ChangedOnly => PresetCaptureMode::ChangedOnly,
        UiPresetCaptureMode::ManualSelection { members, slots } => PresetCaptureMode::ManualSelection {
            members,
            slots: slots.into_iter().map(native_slot).collect(),
        },
        UiPresetCaptureMode::Update => PresetCaptureMode::Update,
        UiPresetCaptureMode::UpdateMember { member } => PresetCaptureMode::UpdateMember(member),
    }
}

pub(super) fn node<T: Node>(engine: &Engine<T>, uuid: NodeUuid) -> Result<NodeId, String> {
    engine
        .node_id_by_uuid(uuid)
        .ok_or_else(|| format!("node {} is unavailable", uuid.0))
}

pub(super) fn label<T: Node>(engine: &Engine<T>, uuid: NodeUuid) -> String {
    engine
        .node_id_by_uuid(uuid)
        .and_then(|id| engine.nodes.get(id))
        .map_or_else(|| uuid.0.to_string(), |node| node.node_data().meta.label.clone())
}

pub(super) fn target_label<T: Node>(engine: &Engine<T>, target: &PresetTarget) -> String {
    let node = label(engine, target.node);
    if target.is_node_enablement() {
        return format!("{node} · Enabled");
    }
    match &target.aspect {
        Some(aspect) => format!("{node} · {aspect}"),
        None => node,
    }
}

fn unresolved_reason<T: Node>(engine: &Engine<T>, reason: PresetUnresolvedReason) -> String {
    match reason {
        PresetUnresolvedReason::MissingMember => "the membership is missing".into(),
        PresetUnresolvedReason::UnassignedSource => "assign a source to the membership".into(),
        PresetUnresolvedReason::MissingSource(source) => format!("source {} is missing", label(engine, source)),
        PresetUnresolvedReason::UnavailableProvider(source) => {
            format!("{} has no available preset provider", label(engine, source))
        }
    }
}

pub(super) fn ui_origin<T: Node>(engine: &Engine<T>, origin: &PresetOrigin) -> UiPresetOrigin {
    UiPresetOrigin {
        preset: origin.preset,
        member: origin.member,
        slot: ui_target(&origin.slot),
        member_label: label(engine, origin.member),
    }
}

pub(super) fn native_target(target: UiPresetTarget) -> PresetTarget {
    PresetTarget {
        node: target.node,
        aspect: target.aspect.map(Into::into),
    }
}

fn native_slot(UiPresetSlot { member, target }: UiPresetSlot) -> PresetStateKey {
    PresetStateKey {
        member,
        target: native_target(target),
    }
}

pub(super) fn ui_target(target: &PresetTarget) -> UiPresetTarget {
    UiPresetTarget {
        node: target.node,
        aspect: target.aspect.as_deref().map(str::to_owned),
    }
}

pub(super) fn ui_entry_state(entry: &PresetEntry) -> UiPresetEntryState {
    match entry {
        PresetEntry::Local(_) => UiPresetEntryState::Local,
        PresetEntry::Pinned(_) => UiPresetEntryState::Pinned,
        PresetEntry::Excluded => UiPresetEntryState::Excluded,
    }
}

fn page_limit(limit: u16) -> usize {
    usize::from(limit.clamp(1, 200))
}

pub(super) fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn recall_result<T: Node>(engine: &Engine<T>, report: PresetRecallReport) -> UiPresetEditResult {
    let warnings = report
        .warnings
        .into_iter()
        .map(|warning| {
            let reason = match warning.kind {
                PresetRecallWarningKind::MissingTarget => "the target is missing".into(),
                PresetRecallWarningKind::Unresolved(reason) => unresolved_reason(engine, reason),
                PresetRecallWarningKind::MissingControllerSource(source) => {
                    format!("controller source {} is missing", label(engine, source))
                }
            };
            format!("{}: {reason}", target_label(engine, &warning.target))
        })
        .chain(report.action_failures.into_iter().map(|failure| failure.message))
        .collect();
    UiPresetEditResult::Recalled {
        parameters: count(report.parameters),
        warnings,
    }
}

fn capture_result<T: Node>(engine: &Engine<T>, report: super::PresetCaptureReport) -> UiPresetEditResult {
    let warnings = report
        .skipped_members
        .into_iter()
        .map(|skipped| {
            format!(
                "{}: {}",
                label(engine, skipped.member),
                unresolved_reason(engine, skipped.reason)
            )
        })
        .chain(report.missing_slots.into_iter().map(|slot| {
            format!(
                "{}: '{}' is no longer available",
                label(engine, slot.member),
                target_label(engine, &slot.target)
            )
        }))
        .collect();
    UiPresetEditResult::Captured {
        written: count(report.written),
        inherited: count(report.inherited),
        local_count: count(report.local_count),
        warnings,
    }
}
