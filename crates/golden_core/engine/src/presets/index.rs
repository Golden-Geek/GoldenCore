use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::hash::Hash;
use std::ops::Bound::{Excluded, Unbounded};

use crate::{
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
};

use super::{PRESET_TYPE, PresetStates, PresetTarget, capture_states};

type PresetCounts = BTreeMap<NodeUuid, usize>;

/// Reverse indexes for sparse authored cells. Resolution tracks provider-expanded
/// identities separately since expansion depends on the selected branch.
#[derive(Default)]
pub(crate) struct PresetStateIndex {
    stores: HashMap<NodeId, (NodeUuid, PresetStates)>,
    by_member: HashMap<NodeUuid, PresetCounts>,
    by_target: HashMap<PresetTarget, PresetCounts>,
}

impl PresetStateIndex {
    fn update(&mut self, node: NodeId, uuid: NodeUuid, current: PresetStates) {
        let old = self.stores.remove(&node);
        let previous = match old {
            Some((id, previous)) if id == uuid => previous,
            Some((id, previous)) => {
                self.apply_diff(id, &previous, &PresetStates::default());
                PresetStates::default()
            }
            None => PresetStates::default(),
        };
        self.apply_diff(uuid, &previous, &current);
        if !current.is_empty() {
            self.stores.insert(node, (uuid, current));
        }
    }

    pub(crate) fn remove(&mut self, node: NodeId) {
        if let Some((uuid, previous)) = self.stores.remove(&node) {
            self.apply_diff(uuid, &previous, &PresetStates::default());
        }
    }

    fn apply_diff(&mut self, preset: NodeUuid, previous: &PresetStates, current: &PresetStates) {
        let mut members = HashMap::<_, isize>::new();
        let mut targets = HashMap::<_, isize>::new();
        current.visit_changed_pages(previous, |key, change| {
            *members.entry(key.member).or_default() += change;
            *targets.entry(&key.target).or_default() += change;
        });
        update_counts(&mut self.by_member, preset, members);
        update_counts(
            &mut self.by_target,
            preset,
            targets.into_iter().map(|(key, delta)| (key.clone(), delta)),
        );
    }
}

fn update_counts<K: Eq + Hash>(
    index: &mut HashMap<K, PresetCounts>,
    preset: NodeUuid,
    changes: impl IntoIterator<Item = (K, isize)>,
) {
    for (key, change) in changes {
        if change == 0 {
            continue;
        }
        let mut entry = match index.entry(key) {
            Entry::Occupied(entry) => entry,
            Entry::Vacant(entry) => entry.insert_entry(BTreeMap::new()),
        };
        let presets = entry.get_mut();
        let count = presets.entry(preset).or_default();
        *count = count
            .checked_add_signed(change)
            .expect("preset index tracks all stored keys");
        if *count == 0 {
            presets.remove(&preset);
        }
        if presets.is_empty() {
            entry.remove();
        }
    }
}

fn page(index: Option<&PresetCounts>, after: Option<NodeUuid>, limit: usize) -> impl Iterator<Item = NodeUuid> + '_ {
    let bounds = (after.map_or(Unbounded, Excluded), Unbounded);
    index
        .into_iter()
        .flat_map(move |presets| presets.range(bounds).take(limit).map(|(&id, _)| id))
}

impl<T: Node> Engine<T> {
    pub(crate) fn update_preset_state_index(&mut self, node: NodeId) {
        let Some(preset) = self.nodes.get(node).filter(|node| node.get_type() == PRESET_TYPE) else {
            return;
        };
        if let Some(states) = capture_states(preset) {
            self.preset_state_index
                .update(node, preset.node_data().meta.uuid, states);
        } else {
            self.preset_state_index.remove(node);
        }
    }

    /// Reads a bounded page of presets with local cells owned by the membership.
    /// The inclusive set of stored states includes pins and exclusions.
    pub fn presets_storing_member(
        &self,
        member: NodeUuid,
        after: Option<NodeUuid>,
        limit: usize,
    ) -> impl Iterator<Item = NodeUuid> + '_ {
        page(self.preset_state_index.by_member.get(&member), after, limit)
    }

    /// Reads a bounded page of presets that store this capture address.
    /// Provider expansion and inherited winners are available through branch resolution.
    pub fn presets_storing_target(
        &self,
        target: &PresetTarget,
        after: Option<NodeUuid>,
        limit: usize,
    ) -> impl Iterator<Item = NodeUuid> + '_ {
        page(self.preset_state_index.by_target.get(target), after, limit)
    }
}
