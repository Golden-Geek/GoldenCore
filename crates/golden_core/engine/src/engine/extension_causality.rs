use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
};

use super::{Engine, EngineEditError, EngineTime};
use crate::edit::Edit;
use crate::events::Event;
use crate::extensions::{Diagnostic, DiagnosticCode, DiagnosticPhase, LocalId, PackageId};
use crate::node::{Node, NodeUuid};

const MAX_HOPS: usize = 8;
const MAX_EDITS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ReactionRoute {
    pub(crate) package: PackageId,
    pub(crate) scope: LocalId,
    pub(crate) target: NodeUuid,
}

struct CausalRoot {
    event: EngineTime,
    usage: Mutex<RootUsage>,
}

#[derive(Default)]
struct RootUsage {
    routes: HashSet<ReactionRoute>,
    edits: usize,
    changes: usize,
}

/// Runtime-only cause shared by all branches of one committed event.
#[derive(Clone)]
pub(crate) struct CausalBranch {
    root: Arc<CausalRoot>,
    path: Arc<[ReactionRoute]>,
}

impl CausalBranch {
    fn new(event: EngineTime) -> Self {
        Self {
            root: Arc::new(CausalRoot {
                event,
                usage: Mutex::new(RootUsage::default()),
            }),
            path: Arc::from([]),
        }
    }

    pub(crate) fn root_event(&self) -> EngineTime {
        self.root.event
    }

    pub(crate) fn hops(&self) -> usize {
        self.path.len()
    }

    pub(crate) fn admit(&self, route: ReactionRoute) -> Result<Self, Box<Diagnostic>> {
        let mut usage = self.root.usage.lock().expect("causal usage poisoned");
        let rejection = if usage.routes.contains(&route) {
            Some((DiagnosticCode::Cycle, "reaction route was already used by this event"))
        } else if self.path.len() == MAX_HOPS {
            Some((DiagnosticCode::Rejected, "reaction exceeds the causal hop limit"))
        } else if usage.routes.len() == MAX_EDITS || usage.edits == MAX_EDITS {
            Some((
                DiagnosticCode::Rejected,
                "reaction exceeds the work limit for this event",
            ))
        } else {
            None
        };
        if let Some((code, message)) = rejection {
            let mut diagnostic = Diagnostic::new(DiagnosticPhase::Invoke, code, message);
            diagnostic.package = Some(route.package.clone());
            diagnostic.declaration = Some(route.scope.to_string());
            diagnostic.details.dependency_chain = self.path.iter().map(|hop| hop.package.clone()).collect();
            diagnostic.details.dependency_chain.push(route.package);
            return Err(Box::new(diagnostic));
        }
        usage.routes.insert(route.clone());
        let mut path = self.path.to_vec();
        path.push(route);
        Ok(Self {
            root: self.root.clone(),
            path: path.into(),
        })
    }

    fn charge_edits(&self, count: usize) -> bool {
        let mut usage = self.root.usage.lock().expect("causal usage poisoned");
        charge(&mut usage.edits, count)
    }

    fn charge_changes(&self, count: usize) -> bool {
        let mut usage = self.root.usage.lock().expect("causal usage poisoned");
        charge(&mut usage.changes, count)
    }
}

fn charge(used: &mut usize, count: usize) -> bool {
    if count > MAX_EDITS - *used {
        return false;
    }
    *used += count;
    true
}

/// Staged event attribution is released only after the enclosing atomic edit commits.
pub(crate) struct CausalChanges {
    branch: CausalBranch,
    times: Vec<EngineTime>,
    overflow: bool,
}

#[derive(Default)]
pub(crate) struct CausalReplay {
    events: BTreeMap<EngineTime, CausalBranch>,
    staged: Option<CausalChanges>,
}

impl CausalReplay {
    pub(crate) fn produced_by(&self, event: EngineTime, package: &PackageId) -> bool {
        self.events
            .get(&event)
            .and_then(|branch| branch.path.last())
            .is_some_and(|route| &route.package == package)
    }

    pub(crate) fn cause_at(&mut self, time: EngineTime) -> CausalBranch {
        self.events
            .entry(time)
            .or_insert_with(|| CausalBranch::new(time))
            .clone()
    }

    pub(super) fn record_param_change(&mut self, time: EngineTime) {
        if let Some(staged) = &mut self.staged {
            if staged.times.len() == MAX_EDITS {
                staged.overflow = true;
            } else {
                staged.times.push(time);
            }
        }
    }

    pub(super) fn retain_from(&mut self, first: Option<EngineTime>) {
        if let Some(first) = first {
            if self.events.first_key_value().is_some_and(|(time, _)| *time < first) {
                self.events = self.events.split_off(&first);
            }
        } else {
            self.events.clear();
        }
    }
}

impl<T: Node> Engine<T> {
    pub(crate) fn extension_replay(&mut self, from: Option<EngineTime>) -> (&[Event], &mut CausalReplay) {
        let start = self.ui_event_log_start + self.ui_event_log_start_index(from);
        (&self.ui_event_log[start..], &mut self.causal_replay)
    }

    pub(crate) fn stage_causal_changes(
        &mut self,
        branch: CausalBranch,
        operation: impl FnOnce(&mut Self) -> Result<(), EngineEditError>,
    ) -> Result<CausalChanges, EngineEditError> {
        assert!(
            self.has_atomic_journal(),
            "causal writes require an atomic edit journal"
        );
        assert!(
            self.causal_replay.staged.is_none(),
            "causal transactions cannot be nested"
        );
        self.causal_replay.staged = Some(CausalChanges {
            branch,
            times: Vec::new(),
            overflow: false,
        });
        let outcome = operation(self);
        let changes = self.causal_replay.staged.take().expect("causal changes are staged");
        outcome?;
        if changes.overflow || !changes.branch.charge_changes(changes.times.len()) {
            return Err(self.causal_work_error());
        }
        Ok(changes)
    }

    pub(crate) fn publish_causal_changes(&mut self, changes: CausalChanges) {
        for time in changes.times {
            let retained = self.ui_event_log();
            let position = retained.partition_point(|event| event.time < time);
            if retained.get(position).is_some_and(|event| event.time == time) {
                self.causal_replay.events.insert(time, changes.branch.clone());
            }
        }
    }

    pub(super) fn charge_causal_edits(&self) -> Result<(), EngineEditError> {
        let Some(staged) = &self.causal_replay.staged else {
            return Ok(());
        };
        let count = self.edits.pending.iter().fold(0usize, |total, request| {
            let weight = match &request.edit {
                Edit::SetParamsAtomic { values, .. } => values.len().max(1),
                _ => 1,
            };
            total.saturating_add(weight)
        });
        if !staged.branch.charge_edits(count) {
            return Err(self.causal_work_error());
        }
        Ok(())
    }

    fn causal_work_error(&self) -> EngineEditError {
        EngineEditError::NodeMutationRejected {
            edit_index: 0,
            operation: "ApplyExtensionReaction",
            node: self.root,
            node_type: "application".into(),
            message: "reaction exceeds the edit budget for this event".into(),
        }
    }
}
