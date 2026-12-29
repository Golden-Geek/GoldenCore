use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::sync::Arc;

use crate::{
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
};

use super::{
    PresetCapture, PresetEntry, PresetStateKey, PresetTarget,
    cache::PresetDependencies,
    options::{BranchOverrides, read_provider_values},
    tree::{PresetBranch, PresetRead, read_member_provider},
};

/// Authored origin of a resolved value or exclusion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetOrigin {
    /// Preset that supplied this state.
    pub preset: NodeUuid,
    /// Membership that captured this state.
    pub member: NodeUuid,
    /// Original captured slot before expansion by the provider.
    pub slot: PresetTarget,
}

/// Winning state for one independently addressable target.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPresetTarget {
    /// Address affected by the resolved entry.
    pub target: PresetTarget,
    /// Local, pinned or excluded state from the winning origin.
    pub entry: PresetEntry,
    /// Preset, member and captured slot that won.
    pub origin: PresetOrigin,
    /// Other members at the winning depth, ordered by precedence.
    pub conflicts: Vec<PresetOrigin>,
    /// The resolved node is absent. Its stored value remains available for inspection.
    pub missing_target: bool,
}

impl ResolvedPresetTarget {
    /// Whether this target is supplied by an ancestor of the selected preset.
    pub fn is_inherited(&self, selected: NodeUuid) -> bool {
        self.origin.preset != selected
    }
}

/// Why an authored slot cannot be expanded by a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetUnresolvedReason {
    /// No current member in the selected preset's group owns this slot.
    MissingMember,
    /// No source has been assigned to the membership.
    UnassignedSource,
    /// The source reference points to an absent node.
    MissingSource(NodeUuid),
    /// The source is ineligible or its native provider is unavailable.
    UnavailableProvider(NodeUuid),
}

/// Stored state that could not be expanded due to an unavailable member or source.
#[derive(Clone, Debug, PartialEq)]
pub struct UnresolvedPresetSlot {
    /// Origin of the most recent stored entry for this slot.
    pub origin: PresetOrigin,
    /// Authored entry preserved for recovery.
    pub entry: PresetEntry,
    /// Why the slot could not be expanded.
    pub reason: PresetUnresolvedReason,
}

/// Read-only resolution of the selected preset branch.
#[derive(Debug)]
pub struct PresetResolution {
    /// Identity of the selected preset.
    pub preset: NodeUuid,
    /// Identity of the owning group.
    pub group: NodeUuid,
    targets: BTreeMap<PresetTarget, ResolvedPresetTarget>,
    unresolved: BTreeMap<PresetStateKey, UnresolvedPresetSlot>,
    conflict_count: usize,
    matrix_members: HashMap<NodeUuid, MatrixDestinations>,
    matrix_slots: HashMap<PresetStateKey, MatrixDestinations>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct MatrixDestinations {
    pub(super) count: u32,
    pub(super) missing: bool,
    pub(super) conflict: Option<PresetTarget>,
    pub(super) first_live: Option<PresetTarget>,
}

impl MatrixDestinations {
    fn winner(&mut self, row: &ResolvedPresetTarget) {
        if !row.missing_target && row.entry.value().is_some() {
            self.count += 1;
            self.first_live.get_or_insert_with(|| row.target.clone());
        }
        self.missing |= row.missing_target;
        if !row.conflicts.is_empty() {
            self.conflict.get_or_insert_with(|| row.target.clone());
        }
    }

    fn conflict(&mut self, row: &ResolvedPresetTarget) {
        self.conflict.get_or_insert_with(|| row.target.clone());
        self.missing |= row.missing_target;
    }
}

impl PresetResolution {
    /// Number of target rows with same-depth competing memberships.
    pub fn conflict_count(&self) -> usize {
        self.conflict_count
    }

    /// Number of slots with an unavailable member or provider.
    pub fn unresolved_count(&self) -> usize {
        self.unresolved.len()
    }

    pub(super) fn row_cost(&self) -> usize {
        self.unresolved.len()
            + self.matrix_members.len()
            + self.matrix_slots.len()
            + self.targets.values().map(|row| 1 + row.conflicts.len()).sum::<usize>()
    }

    /// Looks up the winner for one target.
    pub fn get(&self, target: &PresetTarget) -> Option<&ResolvedPresetTarget> {
        self.targets.get(target)
    }

    pub(super) fn targets_for_node(&self, node: NodeUuid) -> impl Iterator<Item = &ResolvedPresetTarget> {
        let first = PresetTarget { node, aspect: None };
        self.targets
            .range((Included(first), Unbounded))
            .take_while(move |(target, _)| target.node == node)
            .map(|(_, row)| row)
    }

    pub(super) fn first_target_for_member(&self, member: NodeUuid) -> Option<&ResolvedPresetTarget> {
        self.matrix_members
            .get(&member)
            .and_then(|destinations| destinations.first_live.as_ref())
            .and_then(|target| self.targets.get(target))
    }

    pub(super) fn matrix_destinations(&self, member: NodeUuid, slot: Option<&PresetTarget>) -> MatrixDestinations {
        let Some(slot) = slot else {
            return self.matrix_members.get(&member).cloned().unwrap_or_default();
        };
        let key = PresetStateKey {
            member,
            target: slot.clone(),
        };
        let mut summary = self.matrix_slots.get(&key).cloned().unwrap_or_default();
        if let Some(row) = self
            .targets
            .get(slot)
            .filter(|row| row.origin.member == member && row.origin.slot == *slot)
        {
            summary.winner(row);
        }
        summary
    }

    /// Reads a bounded page in target order, starting strictly after the cursor.
    pub fn page<'a>(
        &'a self,
        after: Option<&PresetTarget>,
        limit: usize,
    ) -> impl Iterator<Item = &'a ResolvedPresetTarget> + use<'a> {
        self.targets
            .range((after.cloned().map_or(Unbounded, Excluded), Unbounded))
            .take(limit)
            .map(|(_, row)| row)
    }

    /// Reads a bounded page of unavailable authored slots in membership and target order.
    pub fn unresolved_page<'a>(
        &'a self,
        after: Option<&PresetStateKey>,
        limit: usize,
    ) -> impl Iterator<Item = (&'a PresetStateKey, &'a UnresolvedPresetSlot)> + use<'a> {
        self.unresolved
            .range((after.cloned().map_or(Unbounded, Excluded), Unbounded))
            .take(limit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Precedence {
    depth: usize,
    explicit_target: bool,
    // Earlier siblings have higher precedence.
    member_order: std::cmp::Reverse<usize>,
}

struct Candidate {
    rank: Precedence,
    origin: PresetOrigin,
    entry: PresetEntry,
}

struct TargetCandidates {
    winner: Candidate,
    competitors: Vec<(Precedence, PresetOrigin)>,
}

impl TargetCandidates {
    fn supply(&mut self, candidate: Candidate) {
        if candidate.rank.depth != self.winner.rank.depth {
            if candidate.rank.depth > self.winner.rank.depth {
                self.winner = candidate;
                self.competitors.clear();
            }
            return;
        }

        let losing = if candidate.rank > self.winner.rank {
            std::mem::replace(&mut self.winner, candidate)
        } else {
            candidate
        };
        self.competitors.push((losing.rank, losing.origin));
    }
}

impl<T: Node> Engine<T> {
    /// Resolves one branch with the live provider and membership order.
    /// This read traverses the selected preset and its ancestors only.
    pub fn resolve_preset(&self, preset: NodeId) -> Result<Arc<PresetResolution>, String> {
        let cache = || self.preset_resolution_cache.lock().expect("preset resolution cache");
        if let Some(resolution) = cache().get(preset) {
            return Ok(resolution);
        }
        let dependencies = PresetDependencies::default();
        let resolved = resolve_branch(
            PresetRead {
                engine: self,
                dependencies: Some(&dependencies),
            },
            preset,
        )?;
        let resolved = Arc::new(resolved);
        cache().insert(preset, resolved.clone(), dependencies);
        Ok(resolved)
    }
}

fn resolve_branch<T: Node>(read: PresetRead<'_, T>, preset: NodeId) -> Result<PresetResolution, String> {
    let branch = PresetBranch::read_from(read, preset)?;
    let group = read
        .node(branch.group)
        .expect("validated preset group")
        .node_data()
        .meta
        .uuid;
    let mut candidates = BTreeMap::new();
    let mut unresolved = BTreeMap::new();
    let mut members = HashSet::new();
    let overrides = BranchOverrides::read_from(read, &branch);
    for (order, member) in read.members(branch.members).enumerate() {
        let member_uuid = member.node_data().meta.uuid;
        members.insert(member_uuid);
        supply_member(
            read,
            &branch,
            &overrides,
            member,
            order,
            &mut candidates,
            &mut unresolved,
        )?;
    }

    for level in &branch.levels {
        for (key, entry) in level.states.iter() {
            if !members.contains(&key.member) {
                preserve_unresolved(
                    &mut unresolved,
                    level.preset,
                    key,
                    entry,
                    PresetUnresolvedReason::MissingMember,
                );
            }
        }
    }

    let mut targets = BTreeMap::new();
    let mut conflict_count = 0;
    let mut matrix_members = HashMap::<_, MatrixDestinations>::new();
    let mut matrix_slots = HashMap::<_, MatrixDestinations>::new();
    for (target, mut ranked) in candidates {
        let live = read.resolve(target.node);
        if read.in_preset_tree(live) {
            return Err(format!(
                "preset provider targeted a node within the Presets node: {}",
                target.node.0
            ));
        }
        conflict_count += usize::from(!ranked.competitors.is_empty());
        ranked
            .competitors
            .sort_unstable_by_key(|(rank, _)| std::cmp::Reverse(*rank));
        let row = ResolvedPresetTarget {
            target,
            entry: ranked.winner.entry,
            origin: ranked.winner.origin,
            conflicts: ranked.competitors.into_iter().map(|(_, origin)| origin).collect(),
            missing_target: live.is_none(),
        };
        matrix_members.entry(row.origin.member).or_default().winner(&row);
        if row.origin.slot != row.target {
            matrix_slots.entry(matrix_slot(&row.origin)).or_default().winner(&row);
        }
        for conflict in &row.conflicts {
            matrix_members.entry(conflict.member).or_default().conflict(&row);
            matrix_slots.entry(matrix_slot(conflict)).or_default().conflict(&row);
        }
        targets.insert(row.target.clone(), row);
    }
    Ok(PresetResolution {
        preset: branch.selected(),
        group,
        targets,
        unresolved,
        conflict_count,
        matrix_members,
        matrix_slots,
    })
}

fn matrix_slot(origin: &PresetOrigin) -> PresetStateKey {
    PresetStateKey {
        member: origin.member,
        target: origin.slot.clone(),
    }
}

fn supply_member<T: Node>(
    read: PresetRead<'_, T>,
    branch: &PresetBranch<'_>,
    overrides: &BranchOverrides,
    member: &T,
    order: usize,
    candidates: &mut BTreeMap<PresetTarget, TargetCandidates>,
    unresolved: &mut BTreeMap<PresetStateKey, UnresolvedPresetSlot>,
) -> Result<(), String> {
    let uuid = member.node_data().meta.uuid;
    let exclusion = overrides.exclusion(read, uuid);
    let first = branch
        .levels
        .iter()
        .position(|level| Some(level.preset) == exclusion)
        .unwrap_or(0);
    let mut levels = branch
        .levels
        .iter()
        .enumerate()
        .skip(first)
        .filter(|(_, level)| level.states.member_entries(uuid).next().is_some())
        .peekable();
    if levels.peek().is_none() {
        return Ok(());
    }

    let options = read_provider_values(read, member, overrides);
    let (provider, context) = match read_member_provider(read, member, &options) {
        Ok(binding) => binding,
        Err(reason) => {
            for (_, level) in levels {
                for (key, entry) in level.states.member_entries(uuid) {
                    preserve_unresolved(unresolved, level.preset, key, entry, reason);
                }
            }
            return Ok(());
        }
    };

    let provider_error = |error| format!("preset member '{}': {error}", member.node_data().meta.label);
    let explicit_parameter = provider.declare(context).map_err(&provider_error)?.explicit_parameter;
    let source = context.source().node_data().meta.uuid;
    let mut values = Vec::new();
    let mut exclusions = Vec::new();
    let mut emitted = BTreeMap::new();
    for (depth, level) in levels {
        for (key, entry) in level.states.member_entries(uuid) {
            if let Some(value) = entry.value() {
                values.push(PresetCapture {
                    target: key.target.clone(),
                    value: value.clone(),
                });
            } else {
                exclusions.push(key.target.clone());
            }
        }
        provider
            .resolve(context, &values, &mut |source, resolved| {
                let original = level.states.get(&PresetStateKey {
                    member: uuid,
                    target: source.clone(),
                });
                let entry = match original {
                    Some(PresetEntry::Local(_)) => PresetEntry::Local(resolved.value.clone()),
                    Some(PresetEntry::Pinned(_)) => PresetEntry::Pinned(resolved.value.clone()),
                    _ => return Err("provider emitted a value from a slot absent from its local input".into()),
                };
                emit_slot(&mut emitted, source, &resolved.target, entry)
            })
            .map_err(&provider_error)?;
        provider
            .resolve_exclusions(context, &exclusions, &mut |source, target| {
                let original = level.states.get(&PresetStateKey {
                    member: uuid,
                    target: source.clone(),
                });
                if !matches!(original, Some(PresetEntry::Excluded)) {
                    return Err("provider emitted an exclusion from a slot absent from its local input".into());
                }
                emit_slot(&mut emitted, source, target, PresetEntry::Excluded)
            })
            .map_err(&provider_error)?;
        values.clear();
        exclusions.clear();

        for (target, (slot, entry)) in std::mem::take(&mut emitted) {
            let rank = Precedence {
                depth,
                explicit_target: explicit_parameter || (target.is_node_enablement() && target.node == source),
                member_order: std::cmp::Reverse(order),
            };
            let candidate = Candidate {
                rank,
                origin: PresetOrigin {
                    preset: level.preset,
                    member: uuid,
                    slot,
                },
                entry,
            };
            match candidates.entry(target) {
                std::collections::btree_map::Entry::Occupied(mut found) => found.get_mut().supply(candidate),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(TargetCandidates {
                        winner: candidate,
                        competitors: Vec::new(),
                    });
                }
            }
        }
    }
    Ok(())
}

pub(super) fn emit_slot(
    emitted: &mut BTreeMap<PresetTarget, (PresetTarget, PresetEntry)>,
    source: &PresetTarget,
    target: &PresetTarget,
    entry: PresetEntry,
) -> Result<(), String> {
    if target.node.is_nil()
        || target.aspect.as_ref().is_some_and(|aspect| aspect.trim().is_empty())
        || entry.value().is_some_and(|value| !value.values_are_finite())
    {
        return Err("provider emitted an invalid target or value".into());
    }
    if let Some((existing_source, existing)) = emitted.get(target) {
        if existing_source != source || existing != &entry {
            return Err(format!("provider emitted contradictory claims for target {:?}", target));
        }
    } else {
        emitted.insert(target.clone(), (source.clone(), entry));
    }
    Ok(())
}

fn preserve_unresolved(
    unresolved: &mut BTreeMap<PresetStateKey, UnresolvedPresetSlot>,
    preset: NodeUuid,
    key: &PresetStateKey,
    entry: &PresetEntry,
    reason: PresetUnresolvedReason,
) {
    unresolved.insert(
        key.clone(),
        UnresolvedPresetSlot {
            origin: PresetOrigin {
                preset,
                member: key.member,
                slot: key.target.clone(),
            },
            entry: entry.clone(),
            reason,
        },
    );
}
