//! Detached copies for local authoring. Never load an entire project or run
//! project-open hooks to review a set of scoped edits.
use super::*;
use crate::{app::ProjectLifecycle, edit::NodeTree, node::Folder};

impl<T: ProjectLifecycle> Engine<T> {
    pub(crate) fn capture_authored_roots(
        &self,
        roots: &[NodeId],
    ) -> Result<impl FnOnce() -> Result<Self, ProjectPersistenceError> + use<T>, ProjectPersistenceError> {
        let registry = self.extension_registry.clone();
        let filters = self.reference_filters.clone();
        let records = roots
            .iter()
            .map(|&id| {
                let record = self.encode_node_record_with(id, &mut |n| n.project_encode_data())?;
                let inherited = self
                    .nodes
                    .get(id)
                    .and_then(|n| n.node_data().parent)
                    .is_none_or(|parent| self.is_effectively_enabled(parent));
                Ok::<_, ProjectPersistenceError>((record, inherited))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(move || {
            let mut copy = Engine::new(T::from(Folder::new("Review")));
            copy.extension_registry = registry;
            copy.reference_filters = filters;
            for (record, inherited) in records {
                // Preserve the effective state supplied by out-of-scope ancestors
                // without disclosing their fields or changing the root's own flag.
                let mut parent = Folder::new("Scope");
                parent.node_data_mut().meta.can_be_disabled = true;
                parent.node_data_mut().meta.enabled = inherited;
                let last = copy.nodes.get(copy.root).and_then(|n| n.node_data().last_child);
                let id = copy.insert_decoded_project_tree(
                    copy.root,
                    last,
                    DecodedProjectTree {
                        node: T::from(parent),
                        children: Vec::new(),
                    },
                    "StageAuthoredRoots",
                )?;
                copy.load_children_records(id, &[record], &mut T::project_decode_node)?;
            }
            copy.resolve_reference_caches();
            copy.bind_review_handles()?;
            Ok(copy)
        })
    }

    // Reconnect generated child and parameter handles using only declaration
    // hooks. Never run init, ready or app inbox callbacks on a review copy.
    // The captured records are authoritative. Ignore requests to materialize
    // defaults or change presentation while binding the existing children.
    fn bind_review_handles(&mut self) -> Result<(), ProjectPersistenceError> {
        let ids = self.collect_loaded_subtree_node_ids(self.root)?;
        let snapshot = self.build_process_tree_snapshot();
        for &id in &ids {
            let mut ctx = self.callback_context(ExecutionPhase::EngineTick);
            ctx.set_tree_snapshot(snapshot.clone());
            self.nodes
                .get_mut(id)
                .ok_or(ProjectPersistenceError::MissingNode(id))?
                .engine_on_attached(&mut ctx);
        }
        for (id, events) in self.loaded_child_events(&ids)? {
            let mut ctx = self.callback_context(ExecutionPhase::EngineTick);
            ctx.set_tree_snapshot(snapshot.clone());
            ctx.events = events;
            let node = self.nodes.get_mut(id).ok_or(ProjectPersistenceError::MissingNode(id))?;
            node.engine_materialize_declared_inbox(&mut ctx);
            node.engine_sync_bound_param_handles(&mut |param| self.parameter_values_cache.get(&param).cloned());
        }
        Ok(())
    }

    /// Retain the actual generated children (including default curve keys)
    /// and all allocated UUIDs. Runtime links are rebuilt only on attachment.
    pub(crate) fn prepared_node_tree(&self, id: NodeId) -> Result<NodeTree, ProjectPersistenceError> {
        fn decode<T: ProjectLifecycle>(record: &ProjectNodeRecord) -> Result<NodeTree, ProjectPersistenceError> {
            let node = Engine::<T>::decode_node_record_with(None, record, &mut T::project_decode_node)?;
            Ok(NodeTree {
                node: Box::new(node),
                user_role: record.user_role,
                children: record.children.iter().map(decode::<T>).collect::<Result<_, _>>()?,
            })
        }
        let record = self.encode_node_record_with(id, &mut |n| n.project_encode_data())?;
        decode::<T>(&record)
    }
}
