use crate::{
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
};

use super::{
    PRESET_GROUP_TYPE, PRESET_TYPE, PresetStates,
    tree::{PresetBranch, children, collection_folder, members, siblings, source_uuid},
};

/// One membership row in a group's authored order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetMemberSummary {
    /// Persistent membership identity.
    pub member: NodeUuid,
    /// Authored membership name.
    pub label: String,
    /// Source identity, even when its node has been deleted.
    pub source: Option<NodeUuid>,
    /// Whether the source is currently present.
    pub source_present: bool,
}

/// One preset column or hierarchy item in its parent's authored order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetColumnSummary {
    /// Persistent preset identity.
    pub preset: NodeUuid,
    /// Authored preset name.
    pub label: String,
    /// Whether this node has more preset columns beneath it.
    pub has_children: bool,
}

impl<T: Node> Engine<T> {
    /// Reads a bounded page of group members. The cursor identifies the last
    /// member in the previous page and must still belong to this group.
    pub fn preset_members_page(
        &self,
        group: NodeId,
        after: Option<NodeUuid>,
        limit: usize,
    ) -> Result<Vec<PresetMemberSummary>, String> {
        let parent = collection_folder(self, group, "members").ok_or("invalid preset group")?;
        let mut rows = members(self, parent);
        if let Some(after) = after {
            rows.find(|node| node.node_data().meta.uuid == after)
                .ok_or("preset page cursor is no longer in this collection")?;
        }
        Ok(rows
            .take(limit)
            .map(|node| {
                let source = source_uuid(self, node);
                PresetMemberSummary {
                    member: node.node_data().meta.uuid,
                    label: node.node_data().meta.label.clone(),
                    source,
                    source_present: source.and_then(|id| self.node_id_by_uuid(id)).is_some(),
                }
            })
            .collect())
    }

    /// Reads one level of a group's preset hierarchy. Pass a group for the
    /// first level or a specific preset for its children.
    pub fn preset_children_page(
        &self,
        parent: NodeId,
        after: Option<NodeUuid>,
        limit: usize,
    ) -> Result<Vec<PresetColumnSummary>, String> {
        let parent = match self.nodes.get(parent).map(Node::get_type) {
            Some(PRESET_GROUP_TYPE) => collection_folder(self, parent, "presets").ok_or("invalid preset group")?,
            Some(PRESET_TYPE) => {
                PresetBranch::read(self, parent)?;
                parent
            }
            _ => return Err("invalid parent for a preset hierarchy query".into()),
        };
        let first = first_after(self, parent, PRESET_TYPE, after)?;
        Ok(siblings(self, first)
            .filter(|node| node.get_type() == PRESET_TYPE)
            .take(limit)
            .map(|node| PresetColumnSummary {
                preset: node.node_data().meta.uuid,
                label: node.node_data().meta.label.clone(),
                has_children: children(self, node.id()).any(|child| child.get_type() == PRESET_TYPE),
            })
            .collect())
    }

    /// Borrows authored cells of one preset so callers can page or look up
    /// stored values without resolving the rest of the group.
    pub fn preset_local_states(&self, preset: NodeId) -> Result<&PresetStates, String> {
        let branch = PresetBranch::read(self, preset)?;
        Ok(branch
            .levels
            .last()
            .expect("a validated preset branch has a selected preset")
            .states)
    }
}

fn first_after<T: Node>(
    engine: &Engine<T>,
    parent: NodeId,
    item_type: &str,
    after: Option<NodeUuid>,
) -> Result<Option<NodeId>, String> {
    let Some(after) = after else {
        return Ok(engine.nodes.get(parent).and_then(|node| node.node_data().first_child));
    };
    let cursor = engine
        .node_id_by_uuid(after)
        .and_then(|id| engine.nodes.get(id))
        .filter(|node| node.get_type() == item_type && node.node_data().parent == Some(parent))
        .ok_or("preset page cursor is no longer in this collection")?;
    Ok(cursor.node_data().next_sibling)
}
