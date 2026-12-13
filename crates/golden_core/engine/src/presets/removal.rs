use std::collections::{BTreeMap, HashSet};

use crate::{
    edit::Edit,
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
};

use super::{
    PRESET_MEMBER_TYPE, PRESET_TYPE, edit_states,
    options::override_removal_roots,
    states,
    tree::{children, collection_folder},
};

pub(crate) struct PresetMembershipRemoval {
    group: NodeId,
    member: NodeUuid,
}

impl<T: Node> Engine<T> {
    pub(crate) fn removed_preset_memberships(&self, root: NodeId) -> Vec<PresetMembershipRemoval> {
        let Some(node) = self.nodes.get(root) else {
            return Vec::new();
        };
        let parent = node.node_data().parent;
        if node.get_type() == PRESET_MEMBER_TYPE {
            let group = parent
                .and_then(|folder| self.nodes.get(folder))
                .and_then(|folder| folder.node_data().parent);
            return group
                .filter(|&group| collection_folder(self, group, "members") == parent)
                .map(|group| PresetMembershipRemoval {
                    group,
                    member: node.node_data().meta.uuid,
                })
                .into_iter()
                .collect();
        }
        // Deleting an entire group or manager already removes its stored states. A
        // direct deletion of just a Members collection leaves the presets attached.
        if node.get_type() == "folder"
            && node.node_data().meta.decl_id.0 == "members"
            && let Some(group) = parent
            && collection_folder(self, group, "members") == Some(root)
        {
            return children(self, root)
                .filter(|child| child.get_type() == PRESET_MEMBER_TYPE)
                .map(|child| PresetMembershipRemoval {
                    group,
                    member: child.node_data().meta.uuid,
                })
                .collect();
        }
        Vec::new()
    }

    pub(crate) fn preset_membership_cleanup_edits(&self, removed: Vec<PresetMembershipRemoval>) -> Vec<Edit> {
        let mut groups = BTreeMap::<u64, HashSet<NodeUuid>>::new();
        for removal in removed {
            groups.entry(removal.group.0).or_default().insert(removal.member);
        }
        let mut edits = Vec::new();
        for (group, members) in groups {
            let Some(root) = collection_folder(self, NodeId(group), "presets") else {
                continue;
            };
            let affected_stores: HashSet<_> = members
                .iter()
                .flat_map(|&member| self.presets_storing_member(member, None, usize::MAX))
                .collect();
            let mut pending = vec![root];
            while let Some(node) = pending.pop() {
                pending.extend(
                    children(self, node)
                        .filter(|child| child.get_type() == PRESET_TYPE)
                        .map(Node::id),
                );
                if let Some(preset) = self.nodes.get(node)
                    && affected_stores.contains(&preset.node_data().meta.uuid)
                    && let Some(store) = states(preset)
                {
                    let keys: Vec<_> = members
                        .iter()
                        .flat_map(|&member| store.member_entries(member))
                        .map(|(key, _)| key.clone())
                        .collect();
                    edits.push(edit_states(node, move |store| {
                        for key in keys {
                            store.remove(&key);
                        }
                        Ok(())
                    }));
                }
                edits.extend(
                    override_removal_roots(self, node, &members)
                        .into_iter()
                        .map(|node| Edit::RemoveNode { node }),
                );
            }
        }
        edits
    }
}
