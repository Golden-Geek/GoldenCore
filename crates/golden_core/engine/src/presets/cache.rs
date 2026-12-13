use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::{
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
};

use super::PresetResolution;

// Bound both the number of open branches and the retained rows and reverse links.
const BRANCH_LIMIT: usize = 16;
const CACHE_BUDGET: usize = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PresetDependency {
    Node(NodeId),
    Structure(NodeId),
    Placement(NodeId),
    Identity(NodeUuid),
    Provider(String),
}

#[derive(Default)]
pub(super) struct PresetDependencies(RefCell<HashSet<PresetDependency>>);

impl PresetDependencies {
    pub(super) fn record(&self, dependency: PresetDependency) {
        self.0.borrow_mut().insert(dependency);
    }
}

struct BranchEntry {
    resolution: Arc<PresetResolution>,
    reads: HashSet<PresetDependency>,
    cost: usize,
    last_used: u64,
}

#[derive(Default)]
pub(crate) struct PresetResolutionCache {
    branches: HashMap<NodeId, BranchEntry>,
    dependents: HashMap<PresetDependency, HashSet<NodeId>>,
    cost: usize,
    access: u64,
}

impl PresetResolutionCache {
    pub(super) fn get(&mut self, preset: NodeId) -> Option<Arc<PresetResolution>> {
        let entry = self.branches.get_mut(&preset)?;
        self.access += 1;
        entry.last_used = self.access;
        Some(entry.resolution.clone())
    }

    pub(super) fn insert(&mut self, preset: NodeId, resolution: Arc<PresetResolution>, reads: PresetDependencies) {
        let reads = reads.0.into_inner();
        let cost = reads.len() + resolution.row_cost();
        if cost > CACHE_BUDGET {
            return;
        }
        self.remove(preset);
        while self.branches.len() >= BRANCH_LIMIT || self.cost + cost > CACHE_BUDGET {
            let (&oldest, _) = self
                .branches
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .expect("an eligible entry only exceeds the cache budget while other entries exist");
            self.remove(oldest);
        }
        for read in &reads {
            self.dependents.entry(read.clone()).or_default().insert(preset);
        }
        self.access += 1;
        self.cost += cost;
        self.branches.insert(
            preset,
            BranchEntry {
                resolution,
                reads,
                cost,
                last_used: self.access,
            },
        );
    }

    pub(crate) fn invalidate(&mut self, dependency: PresetDependency) {
        if let Some(presets) = self.dependents.remove(&dependency) {
            for preset in presets {
                self.remove(preset);
            }
        }
    }

    fn remove(&mut self, preset: NodeId) {
        let Some(entry) = self.branches.remove(&preset) else {
            return;
        };
        self.cost -= entry.cost;
        for read in entry.reads {
            if let std::collections::hash_map::Entry::Occupied(mut found) = self.dependents.entry(read) {
                found.get_mut().remove(&preset);
                if found.get().is_empty() {
                    found.remove();
                }
            }
        }
    }
}

impl<T: Node> Engine<T> {
    pub(crate) fn invalidate_preset_dependency(&mut self, dependency: PresetDependency) {
        self.preset_resolution_cache
            .get_mut()
            .expect("preset resolution cache")
            .invalidate(dependency);
    }
}
