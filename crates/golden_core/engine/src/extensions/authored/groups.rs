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

    /// True when this typed row may contain other rows of its owning collection.
    pub fn can_parent_authored_rows(&self) -> bool {
        matches!(
            self.authored_rows(),
            Some(AuthoredRows::Row {
                can_parent_rows: true,
                ..
            })
        )
    }
}

impl<T: Node> Engine<T> {
    // Moving a branch keeps its descendants and the collection's total count.
    pub(crate) fn validate_authored_branch_move(
        &self,
        index: usize,
        node: NodeId,
        parent: NodeId,
        same_collection: bool,
    ) -> Result<bool, EngineEditError> {
        if self.authored_folder(node).is_some_and(Folder::can_parent_authored_rows) {
            let depth = self.collection_row_parent_depth(parent).ok_or_else(|| {
                collection_error(
                    index,
                    "MoveNode",
                    parent,
                    "nested rows must stay within their authored collection",
                )
            })?;
            let descendants = self
                .collection_nodes(node)
                .map(|(_, level)| usize::from(level) + 1)
                .max()
                .unwrap_or(0);
            self.validate_row_depth(index, "MoveNode", parent, depth + descendants)?;
            if same_collection {
                return Ok(true);
            }
            return Err(collection_error(
                index,
                "MoveNode",
                parent,
                "nested rows must stay within their authored collection",
            ));
        }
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
        while let Some(folder) = self
            .authored_folder(parent)
            .filter(|f| f.is_authored_row_folder() || f.can_parent_authored_rows())
        {
            let Some(up) = folder.node_data().parent else {
                break;
            };
            parent = up;
        }
        parent
    }

    pub(super) fn collection_row_parent_depth(&self, mut parent: NodeId) -> Option<usize> {
        let mut depth = 0;
        while let Some(folder) = self.authored_folder(parent).filter(|f| f.can_parent_authored_rows()) {
            depth += 1;
            parent = folder.node_data().parent?;
        }
        matches!(
            self.authored_folder(parent)?.authored_rows(),
            Some(AuthoredRows::Collection { row_depth: Some(_), .. })
        )
        .then_some(depth)
    }

    pub(super) fn validate_row_depth(
        &self,
        index: usize,
        op: &'static str,
        parent: NodeId,
        depth: usize,
    ) -> Result<(), EngineEditError> {
        let owner = self.authored_collection_owner(parent);
        if let Some(AuthoredRows::Collection {
            row_depth: Some(limit), ..
        }) = self.authored_folder(owner).and_then(Folder::authored_rows)
            && depth <= usize::from(*limit)
        {
            return Ok(());
        }
        Err(collection_error(
            index,
            op,
            parent,
            "nested authored rows exceed the collection depth",
        ))
    }

    pub(super) fn collection_nodes(&self, parent: NodeId) -> impl Iterator<Item = (&T, u8)> {
        let mut pending = vec![(
            self.nodes.get(parent).and_then(|n| n.node_data().first_child),
            0u8,
            self.authored_folder(parent)
                .is_some_and(Folder::can_parent_authored_rows),
        )];
        std::iter::from_fn(move || {
            while let Some((next, level, rows_only)) = pending.pop() {
                let Some(item) = next.and_then(|id| self.nodes.get(id)) else {
                    continue;
                };
                let folder = self.authored_folder(item.id());
                let data = item.node_data();
                if data.next_sibling.is_some() {
                    pending.push((data.next_sibling, level, rows_only));
                }
                if rows_only && !folder.is_some_and(Folder::is_authored_row) {
                    continue;
                }
                let can_parent = folder.is_some_and(Folder::can_parent_authored_rows);
                if (can_parent || folder.is_some_and(Folder::is_authored_row_folder)) && data.first_child.is_some() {
                    pending.push((data.first_child, level.saturating_add(1), can_parent));
                }
                return Some((item, level));
            }
            None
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

    pub(crate) fn nested_authored_row_count<'a, Branch: 'a>(
        &self,
        index: usize,
        op: &'static str,
        parent: NodeId,
        tree: &'a Branch,
        node: impl Fn(&'a Branch) -> (&'a dyn Node, UserNodeRole),
        children: impl Fn(&'a Branch) -> &'a [Branch],
    ) -> Result<Option<usize>, EngineEditError> {
        let role = |branch| {
            node(branch)
                .0
                .as_any()
                .downcast_ref::<Folder>()
                .and_then(Folder::authored_rows)
        };
        let expected = role(tree);
        if !matches!(
            expected,
            Some(AuthoredRows::Row {
                can_parent_rows: true,
                ..
            })
        ) {
            return Ok(None);
        }
        let start = self.collection_row_parent_depth(parent).ok_or_else(|| {
            collection_error(
                index,
                op,
                parent,
                "nested rows must stay within their authored collection",
            )
        })?;
        let mut pending = vec![(tree, start)];
        let mut rows = 0;
        while let Some((branch, depth)) = pending.pop() {
            if role(branch) != expected || node(branch).1 != UserNodeRole::ItemRoot {
                return Err(collection_error(
                    index,
                    op,
                    parent,
                    "unexpected row scope in nested authored rows",
                ));
            }
            self.validate_row_depth(index, op, parent, depth)?;
            rows += 1;
            pending.extend(
                children(branch)
                    .iter()
                    .filter(|child| matches!(role(child), Some(AuthoredRows::Row { .. })))
                    .map(|child| (child, depth + 1)),
            );
        }
        Ok(Some(rows))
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
    ) -> Result<usize, EngineEditError> {
        fn role(tree: &NodeTree) -> Option<&AuthoredRows> {
            tree.node.as_any().downcast_ref::<Folder>()?.authored_rows()
        }
        if let Some(rows) = self.nested_authored_row_count(
            index,
            op,
            parent,
            tree,
            |branch| (&*branch.node, branch.user_role),
            |branch| &branch.children,
        )? {
            self.validate_authored_child(index, op, parent, &*tree.node, rows)?;
            return Ok(rows);
        }
        if !matches!(role(tree), Some(AuthoredRows::Group { .. })) {
            if self.is_compatible_folder_insertion(parent, tree) {
                return Ok(0);
            }
            self.validate_authored_child(index, op, parent, &*tree.node, 1)?;
            return Ok(1);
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
                Some(AuthoredRows::Row {
                    scope: actual,
                    can_parent_rows: false,
                }) if actual == scope && branch.user_role == UserNodeRole::ItemRoot => {
                    rows = rows.checked_sub(1).ok_or_else(reject)?;
                }
                _ => return Err(reject()),
            }
        }
        Ok(0)
    }
}
