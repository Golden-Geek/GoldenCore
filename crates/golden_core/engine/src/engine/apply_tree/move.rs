use super::*;

impl<T: Node> Engine<T> {
    /// Applies a move-node edit and returns history data required for undo/redo.
    pub(crate) fn apply_move_node(
        &mut self,
        edit_index: usize,
        node: NodeId,
        new_parent: NodeId,
        new_prev_sibling: Option<NodeId>,
    ) -> Result<AppliedEdit<MoveNodeEffect>, EngineEditError> {
        const OP: &str = "MoveNode";

        if node == self.root {
            return Err(EngineEditError::CannotMutateRoot {
                edit_index,
                operation: OP,
                node,
            });
        }

        if !self.nodes.contains(node) {
            return Err(EngineEditError::NodeNotFound {
                edit_index,
                operation: OP,
                node,
            });
        }

        if !self.nodes.contains(new_parent) {
            return Err(EngineEditError::ParentNotFound {
                edit_index,
                operation: OP,
                parent: new_parent,
            });
        }

        if node == new_parent || self.is_descendant_of(new_parent, node) {
            return Err(EngineEditError::CycleDetected {
                edit_index,
                operation: OP,
                node,
                new_parent,
            });
        }

        if let Some(sibling) = new_prev_sibling
            && sibling == node
        {
            return Err(EngineEditError::InvalidSiblingReference {
                edit_index,
                operation: OP,
                node,
                sibling,
            });
        }

        let item = self.nodes.get(node).expect("validated move source");
        let old_group = item
            .node_data()
            .parent
            .and_then(|parent| crate::presets::member_group(self, parent));
        if old_group.is_some_and(|group| crate::presets::member_group(self, new_parent) != Some(group))
            && matches!(item.get_type(), "folder" | crate::presets::PRESET_MEMBER_TYPE)
        {
            return Err(EngineEditError::UserItemKindRejected {
                edit_index,
                operation: OP,
                container: new_parent,
                container_type: self
                    .nodes
                    .get(new_parent)
                    .expect("validated move parent")
                    .get_type()
                    .to_string(),
                item_type: item.get_type().to_string(),
                item_kind: item.user_item_kind().to_string(),
            });
        }
        self.validate_item_roots_for_move(edit_index, OP, node, new_parent)?;
        self.validate_previous_sibling(edit_index, OP, Some(node), new_parent, new_prev_sibling)?;

        let (old_parent, old_prev_sibling, old_next_sibling) = self.node_position(edit_index, OP, node)?;

        let reparenting = old_parent != new_parent;
        self.validate_authored_removal(edit_index, OP, node, old_parent, usize::from(reparenting))?;
        if reparenting {
            let same_collection =
                self.authored_collection_owner(old_parent) == self.authored_collection_owner(new_parent);
            if !self.validate_authored_branch_move(edit_index, node, new_parent, same_collection)? {
                self.validate_authored_child(edit_index, OP, new_parent, item, usize::from(!same_collection))?;
            }
        }
        let detached_parent = self.detach_node(edit_index, OP, node)?;
        if let Some(new_prev_sibling) = new_prev_sibling {
            self.attach_node(edit_index, OP, node, new_parent, Some(new_prev_sibling))?;
        } else {
            // MoveNode uses previous-sibling semantics: None means "become first child".
            let new_next_sibling = self
                .nodes
                .get(new_parent)
                .and_then(|entry| entry.node_data().first_child);
            self.attach_node_between(edit_index, OP, node, new_parent, None, new_next_sibling)?;
        }

        let new_node_data = self
            .nodes
            .get(node)
            .ok_or(EngineEditError::NodeNotFound {
                edit_index,
                operation: OP,
                node,
            })?
            .node_data();
        let new_prev_sibling = new_node_data.prev_sibling;
        let new_next_sibling = new_node_data.next_sibling;

        if detached_parent == new_parent {
            self.emit_inbox_event(EventKind::ChildReordered {
                parent: new_parent,
                child: node,
            });
            if let Some(children) = self.ui_direct_children(new_parent) {
                self.push_ui_graph_transaction(vec![UiGraphOp::ChildrenReordered {
                    parent: new_parent,
                    children,
                }]);
            }
        } else {
            self.emit_inbox_event(EventKind::ChildMoved {
                child: node,
                old_parent: detached_parent,
                new_parent,
            });
            self.push_ui_graph_transaction(vec![UiGraphOp::NodeMoved {
                node,
                old_parent: Some(detached_parent),
                new_parent: Some(new_parent),
                old_parent_after: self.ui_children_order_patch(detached_parent),
                new_parent_after: self.ui_children_order_patch(new_parent),
            }]);
        }

        // When the parent changed the effective_enabled of the whole subtree may have changed.
        let completion = if detached_parent != new_parent {
            let changes = self.subtree_effective_enabled_changes(node);
            self.queue_effective_enabled_callbacks(&changes)
        } else {
            Ok(())
        };

        Ok(AppliedEdit {
            effect: MoveNodeEffect {
                node,
                old_parent,
                old_prev_sibling,
                old_next_sibling,
                new_parent,
                new_prev_sibling,
                new_next_sibling,
            },
            completion,
        })
    }
}
