//! Read-only hover projections for mounted controls and preset rows.

use std::collections::HashSet;

use golden_protocol::{UiPresetPreviewQuery, UiPresetPreviewResponse, UiPresetPreviewRow};

use crate::{
    engine::Engine,
    node::{Node, NodeUuid},
    parameter::ParamValue,
};

use super::{
    PRESET_TYPE, PresetCapture, PresetEntry, PresetResolution, PresetTarget, PresetValue, ResolvedPresetTarget,
    authoring::{label, ui_entry_state, ui_origin, ui_target},
    options::{BranchOverrides, provider_values},
    tree::{PresetBranch, member_provider, source_uuid},
};

const MAX_TARGET_NODES: usize = 64;
const MAX_PRESET_ROWS: usize = 16;
const MAX_ASPECTS_PER_NODE: usize = 4;

pub(crate) fn project<T: Node>(
    engine: &Engine<T>,
    request: UiPresetPreviewQuery,
) -> Result<UiPresetPreviewResponse, String> {
    let rows = match request {
        UiPresetPreviewQuery::Targets { preset, nodes } => {
            if nodes.len() > MAX_TARGET_NODES {
                return Err(format!(
                    "Preset preview accepts up to {MAX_TARGET_NODES} target nodes per request"
                ));
            }
            preview_targets(engine, preset, nodes)?
        }
        UiPresetPreviewQuery::Presets {
            source,
            presets,
            aspect,
        } => {
            if presets.len() > MAX_PRESET_ROWS {
                return Err(format!(
                    "Preset preview accepts up to {MAX_PRESET_ROWS} preset rows per request"
                ));
            }
            preview_presets(engine, source, presets, aspect.as_deref())?
        }
    };
    Ok(UiPresetPreviewResponse { rows })
}

fn preview_targets<T: Node>(
    engine: &Engine<T>,
    preset: NodeUuid,
    nodes: Vec<NodeUuid>,
) -> Result<Vec<UiPresetPreviewRow>, String> {
    let Some(node) = preset_node(engine, preset) else {
        return Ok(Vec::new());
    };
    let resolution = engine.resolve_preset(node.id())?;
    let branch = PresetBranch::read(engine, node.id())?;
    let overrides = BranchOverrides::read(engine, &branch);
    let mut seen = HashSet::with_capacity(nodes.len());
    Ok(nodes
        .into_iter()
        .filter(|target| seen.insert(*target))
        .flat_map(|target| {
            let mut rows = resolution
                .targets_for_node(target)
                .filter(|row| !row.missing_target && row.entry.value().is_some())
                .take(MAX_ASPECTS_PER_NODE)
                .filter_map(|row| describe(engine, preset, &overrides, row))
                .collect::<Vec<_>>();
            if !rows
                .iter()
                .any(|row| row.target.aspect.as_deref() == Some("node-enabled"))
                && let Some(enabled) = describe_enablement(engine, preset, &overrides, &resolution, target)
            {
                rows.truncate(MAX_ASPECTS_PER_NODE - 1);
                rows.push(enabled);
            }
            rows
        })
        .collect())
}

fn preview_presets<T: Node>(
    engine: &Engine<T>,
    source: NodeUuid,
    presets: Vec<NodeUuid>,
    aspect: Option<&str>,
) -> Result<Vec<UiPresetPreviewRow>, String> {
    if engine.node_id_by_uuid(source).is_none() {
        return Ok(Vec::new());
    }
    let mut seen = HashSet::with_capacity(presets.len());
    let mut rows = Vec::new();
    for preset in presets.into_iter().filter(|preset| seen.insert(*preset)) {
        let Some(node) = preset_node(engine, preset) else {
            continue;
        };
        let resolution = engine.resolve_preset(node.id())?;
        let branch = PresetBranch::read(engine, node.id())?;
        if let Some(aspect) = aspect {
            let overrides = BranchOverrides::read(engine, &branch);
            let target = PresetTarget {
                node: source,
                aspect: Some(aspect.into()),
            };
            rows.extend(if target.is_node_enablement() {
                describe_enablement(engine, preset, &overrides, &resolution, source)
            } else {
                resolution
                    .get(&target)
                    .and_then(|row| describe(engine, preset, &overrides, row))
            });
            continue;
        }
        // Prefer an address directly affected by recall. A provider's own source can
        // also represent a membership whose stored slot expands to other addresses.
        let direct = resolution.targets_for_node(source).next();
        let representative = direct.or_else(|| {
            super::tree::members(engine, branch.members)
                .filter(|member| source_uuid(engine, member) == Some(source))
                .find_map(|member| resolution.first_target_for_member(member.node_data().meta.uuid))
        });
        if let Some(row) = representative {
            let overrides = BranchOverrides::read(engine, &branch);
            rows.extend(describe(engine, preset, &overrides, row));
        }
    }
    Ok(rows)
}

fn describe_enablement<T: Node>(
    engine: &Engine<T>,
    preset: NodeUuid,
    overrides: &BranchOverrides,
    resolution: &PresetResolution,
    source: NodeUuid,
) -> Option<UiPresetPreviewRow> {
    let target = PresetTarget::node_enablement(source);
    if let Some(row) = resolution.get(&target) {
        return describe(engine, preset, overrides, row);
    }
    let row = resolution.get(&PresetTarget {
        node: source,
        aspect: None,
    })?;
    let PresetValue::Parameter(state) = row.entry.value()? else {
        return None;
    };
    let mut preview = describe(engine, preset, overrides, row)?;
    preview.target = ui_target(&target);
    preview.value = Some(ParamValue::Bool(state.enabled?));
    preview.summary = None;
    Some(preview)
}

fn preset_node<T: Node>(engine: &Engine<T>, preset: NodeUuid) -> Option<&T> {
    engine
        .node_id_by_uuid(preset)
        .and_then(|id| engine.nodes.get(id))
        .filter(|node| node.get_type() == PRESET_TYPE)
}

fn describe<T: Node>(
    engine: &Engine<T>,
    preset: NodeUuid,
    overrides: &BranchOverrides,
    row: &ResolvedPresetTarget,
) -> Option<UiPresetPreviewRow> {
    let member = engine.nodes.get(engine.node_id_by_uuid(row.origin.member)?)?;
    let options = provider_values(engine, member, overrides);
    let (provider, context) = member_provider(engine, member, &options).ok()?;
    let (value, summary) = match &row.entry {
        PresetEntry::Local(value) | PresetEntry::Pinned(value) => {
            let preview = provider.preview(
                context,
                &PresetCapture {
                    target: row.target.clone(),
                    value: value.clone(),
                },
            );
            (preview.value, preview.summary)
        }
        PresetEntry::Excluded => (None, Some("Excluded".into())),
    };
    Some(UiPresetPreviewRow {
        preset,
        target: ui_target(&row.target),
        state: ui_entry_state(&row.entry),
        value,
        summary,
        origin: ui_origin(engine, &row.origin),
        origin_label: label(engine, row.origin.preset),
        provider_label: context.source().node_data().meta.label.clone(),
    })
}
