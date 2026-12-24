//! Prepared, host-scoped changes to installed authored types.
//!
//! The application supplies the root identities, permissions and existing handles.
//! A proposal can name only those handles and the new local IDs it defines.
//! Structure is staged in order. All field assignments, including forward
//! references, are checked together against the final topology.
use super::*;
use crate::{
    app::ProjectLifecycle,
    engine::SubtreeRevision,
    node::{NodeMetaPatch, NodeReference, NodeUuid, PARAMETER_CONTROL_REFERENCE_DECL_ID},
    parameter::ParameterEventBehaviour,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Weak,
};

mod apply;
mod plan;

/// Authority for one exact installed type in the current project.
pub struct Root {
    /// Persistent identity of the authored instance.
    pub uuid: NodeUuid,
    /// Expected package, type and schema fingerprint.
    pub identity: AuthoredTypeIdentity,
    /// A read-only root may supply reference targets.
    pub writable: bool,
}

/// Trusted application input. Keep separate from the proposed changes.
pub struct Scope {
    /// Non-overlapping roots visible to the domain validator.
    pub roots: Vec<Root>,
    /// Short aliases for existing roots, rows and organizational folders.
    pub handles: BTreeMap<LocalId, NodeUuid>,
}

/// A handle followed by declared field IDs. Collection indices and labels
/// never participate in identity resolution.
#[derive(Clone, Debug)]
pub struct Path {
    /// Existing alias or an ID allocated by a create operation.
    pub handle: LocalId,
    /// Fixed schema path, empty for the item itself.
    pub fields: Vec<LocalId>,
}

/// Kind of branch to append to an authorized collection or group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Branch {
    /// A typed row initialized from the published schema.
    Row,
    /// An organizational folder in a collection that allows grouping.
    Folder,
}

/// Host-decoded proposal operations. This is a local Rust API, not a wire format.
#[derive(Clone, Debug)]
pub enum Change {
    /// Append a new item. Subsequent structural operations may use its handle.
    Create {
        /// Fresh request-local identifier.
        handle: LocalId,
        /// Owning collection or organizational folder.
        parent: Path,
        /// Branch type.
        kind: Branch,
        /// User-visible label.
        label: String,
    },
    /// Set an exact, non-reference parameter value.
    Set(Path, ParamValue),
    /// Assign a typed link or clear it. No arbitrary UUID or cache hints.
    Reference(Path, Option<Path>),
    /// Synchronize two writable authored parameters using a Golden Binding.
    /// The anchor supplies the initial value after explicit field assignments.
    Bind {
        /// Parameter whose final authored value initializes the pair.
        anchor: Path,
        /// Parameter linked bidirectionally to the anchor.
        member: Path,
    },
    /// Move or reorder a row or folder. Omit the predecessor to prepend.
    Move {
        /// Row or group to move.
        handle: LocalId,
        /// Destination within the same collection.
        parent: Path,
        /// Immediate preceding sibling.
        after: Option<LocalId>,
    },
    /// Change the visible label of an existing row or organizational folder.
    Rename(LocalId, String),
    /// Change the built-in enabled state of a disableable node.
    Enable(Path, bool),
    /// Remove a row or group and its descendants.
    Delete(LocalId),
}

/// Immutable record of the reviewed changes, keyed by persistent identity.
#[derive(Default, Debug)]
pub struct Summary {
    /// IDs allocated once for the new handles.
    pub created: BTreeMap<LocalId, NodeUuid>,
    /// Explicit parameter assignments, including reference UUIDs without runtime IDs.
    pub values: BTreeMap<NodeUuid, ParamValue>,
    /// Reviewed bindings and the initial value that each pair synchronizes.
    pub bindings: Vec<Binding>,
    /// Node, destination parent and preceding sibling in command order.
    pub moved: Vec<(NodeUuid, NodeUuid, Option<NodeUuid>)>,
    /// Reviewed labels of renamed rows and folders.
    pub renamed: BTreeMap<NodeUuid, String>,
    /// Local enabled state changes.
    pub enabled: BTreeMap<NodeUuid, bool>,
    /// All removed identities, including descendants.
    pub deleted: BTreeSet<NodeUuid>,
}

/// One binding installed by a reviewed authored edit.
#[derive(Clone, Debug)]
pub struct Binding {
    /// Persistent identity of the parameter supplying the initial value.
    pub anchor: NodeUuid,
    /// Persistent identity of the parameter pointing at the anchor.
    pub member: NodeUuid,
    /// Persistent identity of the member's Golden control reference.
    pub reference: NodeUuid,
    /// The exact value of both parameters immediately after binding.
    pub value: ParamValue,
}

/// A surviving reference to a node removed by a staged edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RemovalConflict {
    /// Persistent identity of the referer in the reviewed subtree.
    /// References from outside that subtree are reported without a referer.
    pub referer: Option<NodeUuid>,
    /// Removed node or descendant referenced by the surviving node.
    pub target: NodeUuid,
}

/// A detached authored edit review. Only a prepared result can be committed.
pub enum AuthoredEditReview<R> {
    /// A valid staged change and its single-use token.
    Prepared(PreparedEdit<R>),
    /// Review data for a proposed removal with surviving incoming references.
    Blocked(R),
}

#[derive(Clone)]
struct Guard {
    id: NodeId,
    uuid: NodeUuid,
    revision: SubtreeRevision,
    enabled: bool,
}

/// Opaque application-owned snapshot guard for the smallest enclosing
/// subtree needed by a domain validator. Never accept this from a package.
#[derive(Clone)]
pub struct ReviewContext {
    owner: Guard,
    registry: Weak<RegistrySnapshot>,
    history: u64,
}

enum Step {
    Create(NodeUuid, NodeTree),
    Move(NodeUuid, NodeUuid, Option<NodeUuid>),
    Rename(NodeUuid, String),
    Enable(NodeUuid, bool),
    Delete(NodeUuid),
}

/// Single-use, non-serializable edit token. Dropping it discards the proposal.
/// The application can carry its own prepared timeline or review data in R.
pub struct PreparedEdit<R> {
    registry: Weak<RegistrySnapshot>,
    history: u64,
    guards: Vec<Guard>,
    context: Option<ReviewContext>,
    steps: Vec<Step>,
    summary: Summary,
    review: R,
}

impl<R> PreparedEdit<R> {
    /// Inspect the exact change set without taking ownership of its edits.
    pub fn summary(&self) -> &Summary {
        &self.summary
    }

    /// Inspect app-specific validation or preview data.
    pub fn review(&self) -> &R {
        &self.review
    }
}

fn resolve<T: Node>(engine: &Engine<T>, uuid: NodeUuid) -> Result<NodeId, String> {
    engine
        .node_id_by_uuid(uuid)
        .ok_or_else(|| "Missing or deleted authored target".into())
}

fn uuid<T: Node>(engine: &Engine<T>, id: NodeId) -> NodeUuid {
    engine
        .nodes
        .get(id)
        .expect("resolved authored node")
        .node_data()
        .meta
        .uuid
}

fn apply<T: Node>(engine: &mut Engine<T>, edit: Edit) -> Result<(), String> {
    engine.edits.push(edit);
    engine.apply_edits().map_err(|e| e.to_string())
}

impl<T: ProjectLifecycle> Engine<T> {
    /// Pin an enclosing application subtree without copying its records yet.
    /// Capturing a context does not grant handles or write permissions.
    pub fn authored_review_context(&self, id: NodeId) -> Result<ReviewContext, String> {
        if id == self.root {
            return Err("A review context cannot be the project root".into());
        }
        let revision = self
            .process_tree_snapshot()
            .subtree_revision(id)
            .ok_or("Missing review context")?;
        Ok(ReviewContext {
            owner: Guard {
                id,
                uuid: uuid(self, id),
                revision,
                enabled: self.is_effectively_enabled(id),
            },
            registry: Arc::downgrade(
                self.extension_registry
                    .as_ref()
                    .ok_or("Extension registry unavailable")?,
            ),
            history: self.current_history_state_id(),
        })
    }

    /// Check a captured context before showing or using a staged result.
    pub fn check_authored_review_context(&self, context: &ReviewContext) -> Result<(), String> {
        let owner = &context.owner;
        if self.node_id_by_uuid(owner.uuid) != Some(owner.id)
            || self.current_history_state_id() != context.history
            || self
                .extension_registry
                .as_ref()
                .is_none_or(|r| !Weak::ptr_eq(&context.registry, &Arc::downgrade(r)))
            || self.is_effectively_enabled(owner.id) != owner.enabled
            || self.process_tree_snapshot().subtree_revision(owner.id) != Some(owner.revision)
        {
            return Err("The authored review context changed".into());
        }
        Ok(())
    }

    /// Prepare a detached view containing only the approved roots. Use UUIDs
    /// to look up nodes in this view. Runtime IDs are private to each engine.
    /// The validator must be read-only and can reject the entire proposal.
    pub fn prepare_authored_edits<R>(
        &self,
        scope: Scope,
        changes: Vec<Change>,
        validate: impl FnOnce(&Self, &Summary) -> Result<R, String>,
    ) -> Result<PreparedEdit<R>, String> {
        self.capture_authored_edits(None, scope, changes, validate)?()
    }

    // Capture only persistent records and guards on the actor. Decoding,
    // planning and the application validator run on the requesting thread.
    pub(crate) fn capture_authored_edits<R, F>(
        &self,
        context: Option<ReviewContext>,
        scope: Scope,
        changes: Vec<Change>,
        validate: F,
    ) -> Result<impl FnOnce() -> Result<PreparedEdit<R>, String> + use<T, R, F>, String>
    where
        F: FnOnce(&Self, &Summary) -> Result<R, String>,
    {
        let review = self.capture_authored_review(context, scope, changes, move |view, summary, conflicts| {
            if conflicts.iter().any(|link| link.referer.is_some()) {
                return Err("Removal leaves a dangling authored reference".into());
            }
            if !conflicts.is_empty() {
                return Err("Removal leaves a reference outside the approved roots".into());
            }
            validate(view, summary)
        })?;
        Ok(move || match review()? {
            AuthoredEditReview::Prepared(prepared) => Ok(prepared),
            AuthoredEditReview::Blocked(_) => Err("Removal leaves a dangling authored reference".into()),
        })
    }

    pub(crate) fn capture_authored_review<R, F>(
        &self,
        context: Option<ReviewContext>,
        scope: Scope,
        changes: Vec<Change>,
        review: F,
    ) -> Result<impl FnOnce() -> Result<AuthoredEditReview<R>, String> + use<T, R, F>, String>
    where
        F: FnOnce(&Self, &Summary, &BTreeSet<RemovalConflict>) -> Result<R, String>,
    {
        if scope.roots.is_empty()
            || scope.roots.len() > 32
            || changes.is_empty()
            || changes.len() > 4096
            || scope.handles.len() > 4096
        {
            return Err("Invalid authored edit scope or operation count".into());
        }
        let registry = Arc::downgrade(
            self.extension_registry
                .as_ref()
                .ok_or("Extension registry unavailable")?,
        );
        let history = self.current_history_state_id();
        let snapshot = self.process_tree_snapshot();
        let mut roots = Vec::new();
        let mut guards = Vec::new();
        for root in &scope.roots {
            let id = resolve(self, root.uuid)?;
            self.authored_extension_lease(id).map_err(|e| e.to_string())?;
            if self.authored_extension_type(id) != Some(&root.identity)
                || roots
                    .iter()
                    .any(|&r| r == id || self.is_descendant_of(id, r) || self.is_descendant_of(r, id))
            {
                return Err("Wrong type or overlapping authored roots".into());
            }
            guards.push(Guard {
                id,
                uuid: root.uuid,
                revision: snapshot.subtree_revision(id).ok_or("Missing root revision")?,
                enabled: self.is_effectively_enabled(id),
            });
            roots.push(id);
        }
        let capture = if let Some(context) = &context {
            self.check_authored_review_context(context)?;
            let owner = context.owner.id;
            if roots.iter().any(|&id| id != owner && !self.is_descendant_of(id, owner)) {
                return Err("Authorized root is outside the review context".into());
            }
            std::slice::from_ref(&context.owner.id)
        } else {
            roots.as_slice()
        };
        let build = self.capture_authored_roots(capture).map_err(|e| e.to_string())?;
        let deletes = changes.iter().any(|change| matches!(change, Change::Delete(_)));
        let binds = changes.iter().any(|change| matches!(change, Change::Bind { .. }));
        let mut external_targets = BTreeSet::new();
        let mut external_bindings = BTreeSet::new();
        if deletes || binds {
            for id in self.nodes.keys() {
                if capture.iter().any(|&r| r == id || self.is_descendant_of(id, r)) {
                    continue;
                }
                if deletes {
                    self.nodes
                        .get(id)
                        .expect("live node")
                        .engine_visit_references(&mut |link| {
                            external_targets.insert(link.uuid());
                        });
                }
                if binds && let Some((target, _)) = self.parameter_binding_target(id) {
                    external_bindings.insert(uuid(self, target));
                }
            }
        }
        Ok(move || {
            let mut staged = build().map_err(|e| e.to_string())?;
            let (steps, summary) = plan::build(&mut staged, scope, changes)?;
            if summary.bindings.iter().any(|binding| {
                external_bindings.contains(&binding.anchor) || external_bindings.contains(&binding.member)
            }) {
                return Err("Binding would affect a parameter outside the authored review".into());
            }
            let mut conflicts = summary.removal_conflicts(&staged);
            conflicts.extend(
                external_targets
                    .intersection(&summary.deleted)
                    .map(|&target| RemovalConflict { referer: None, target }),
            );
            let review = review(&staged, &summary, &conflicts)?;
            if !conflicts.is_empty() {
                return Ok(AuthoredEditReview::Blocked(review));
            }
            Ok(AuthoredEditReview::Prepared(PreparedEdit {
                context,
                registry,
                history,
                guards,
                steps,
                summary,
                review,
            }))
        })
    }
}
