//! Organizational folders are transparent to collection consumers. They never
//! introduce another schema level or an independent row allowance.
use super::*;

impl Folder {
    /// True for a typed item in an authored collection, including grouped rows.
    pub fn is_authored_row(&self) -> bool {
        matches!(self.authored_rows(), Some(AuthoredRows::Row { .. }))
    }

    /// True for organizational folders inside an extension's ordered collection.
    pub fn is_authored_row_folder(&self) -> bool {
        matches!(self.authored_rows(), Some(AuthoredRows::Group { .. }))
    }
}

impl<T: Node> Engine<T> {
    // A folder move keeps every descendant and the collection's total counts.
    // Check the deepest folder, including empty branches, at its new location.
    pub(crate) fn validate_authored_group_move(
        &self,
        index: usize,
        node: NodeId,
        parent: NodeId,
        same_collection: bool,
    ) -> Result<bool, EngineEditError> {
        let is_group = |id| self.authored_folder(id).is_some_and(Folder::is_authored_row_folder);
        if !is_group(node) {
            return Ok(false);
        }
        let owner = self.authored_collection_owner(parent);
        let reject = || {
            collection_error(
                index,
                "MoveNode",
                parent,
                "folder must stay within its authored collection and depth",
            )
        };
        let Some(AuthoredRows::Collection {
            folder_depth: Some(limit),
            ..
        }) = self.authored_folder(owner).and_then(Folder::authored_rows)
        else {
            return Err(reject());
        };
        if !same_collection {
            return Err(reject());
        }
        let mut depth = 1usize;
        let mut cursor = parent;
        while cursor != owner {
            depth += 1;
            cursor = self
                .nodes
                .get(cursor)
                .and_then(|n| n.node_data().parent)
                .ok_or_else(reject)?;
        }
        let nested = self
            .collection_nodes(node)
            .filter(|(n, _)| is_group(n.id()))
            .map(|(_, level)| usize::from(level) + 1)
            .max()
            .unwrap_or(0);
        if depth + nested > usize::from(*limit) {
            return Err(reject());
        }
        Ok(true)
    }

    pub(crate) fn authored_collection_owner(&self, mut parent: NodeId) -> NodeId {
        while let Some(folder) = self.authored_folder(parent).filter(|f| f.is_authored_row_folder()) {
            let Some(up) = folder.node_data().parent else {
                break;
            };
            parent = up;
        }
        parent
    }

    // Follow sibling links, descending only through typed organizational folders.
    pub(super) fn collection_nodes(&self, parent: NodeId) -> impl Iterator<Item = (&T, u8)> {
        let mut next = self.nodes.get(parent).and_then(|n| n.node_data().first_child);
        let mut depth = 0u8;
        std::iter::from_fn(move || {
            let item = self.nodes.get(next.take()?)?;
            let level = depth;
            let mut cursor = item.node_data();
            if item
                .as_any()
                .downcast_ref::<Folder>()
                .is_some_and(Folder::is_authored_row_folder)
                && let Some(child) = cursor.first_child
            {
                depth = depth.saturating_add(1);
                next = Some(child);
            } else {
                while cursor.next_sibling.is_none() && cursor.parent != Some(parent) {
                    cursor = self.nodes.get(cursor.parent?)?.node_data();
                    depth = depth.saturating_sub(1);
                }
                next = cursor.next_sibling;
            }
            Some((item, level))
        })
    }

    /// The collection's typed rows, in depth-first authored order, including disabled rows.
    /// Fixed folders and nested collections within each row stay part of that row.
    pub fn authored_collection_rows(&self, parent: NodeId) -> impl Iterator<Item = &T> {
        self.collection_nodes(parent).filter_map(|(n, _)| {
            (!n.as_any()
                .downcast_ref::<Folder>()
                .is_some_and(Folder::is_authored_row_folder))
            .then_some(n)
        })
    }

    /// A grouped insertion must stay within the owning collection and fit its
    /// remaining row and folder budgets. Paste and move cannot import a whole
    /// branch via the single-row admission path.
    pub(crate) fn validate_authored_tree(
        &self,
        index: usize,
        op: &'static str,
        parent: NodeId,
        tree: &NodeTree,
    ) -> Result<(), EngineEditError> {
        fn role(tree: &NodeTree) -> Option<&AuthoredRows> {
            tree.node.as_any().downcast_ref::<Folder>()?.authored_rows()
        }
        if !matches!(role(tree), Some(AuthoredRows::Group { .. })) {
            if self.is_compatible_folder_insertion(parent, tree) {
                return Ok(());
            }
            return self.validate_authored_child(index, op, parent, &*tree.node, 1);
        }
        let reject = || collection_error(index, op, parent, "invalid or over-capacity authored row folder");
        let owner = self.authored_collection_owner(parent);
        let Some(AuthoredRows::Collection {
            scope,
            folder_depth: Some(depth),
            max,
            ..
        }) = self.authored_folder(owner).and_then(Folder::authored_rows)
        else {
            return Err(reject());
        };
        let mut folders = usize::from(*depth) * (*max as usize);
        let mut rows = *max as usize;
        let mut start = 0;
        for (n, level) in self.collection_nodes(owner) {
            if n.id() == parent {
                start = level + 1;
            }
            let budget = if self.authored_folder(n.id()).is_some_and(Folder::is_authored_row_folder) {
                &mut folders
            } else {
                &mut rows
            };
            *budget = budget.checked_sub(1).ok_or_else(reject)?;
        }
        let mut pending = vec![(tree, start)];
        while let Some((branch, level)) = pending.pop() {
            match role(branch) {
                Some(AuthoredRows::Group { scope: actual })
                    if actual == scope
                        && level < *depth
                        && !branch.node.node_data().meta.can_be_disabled
                        && branch.user_role == UserNodeRole::Regular =>
                {
                    folders = folders.checked_sub(1).ok_or_else(reject)?;
                    pending.extend(branch.children.iter().map(|n| (n, level + 1)));
                }
                Some(AuthoredRows::Row { scope: actual })
                    if actual == scope && branch.user_role == UserNodeRole::ItemRoot =>
                {
                    rows = rows.checked_sub(1).ok_or_else(reject)?;
                }
                _ => return Err(reject()),
            }
        }
        Ok(())
    }
}
