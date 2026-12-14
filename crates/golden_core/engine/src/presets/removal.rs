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
    tree::{children, collection_folder, member_group, members},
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
            return parent
                .and_then(|parent| member_group(self, parent))
                .map(|group| PresetMembershipRemoval {
                    group,
                    member: node.node_data().meta.uuid,
                })
                .into_iter()
                .collect();
        }
        if node.get_type() == "folder"
            && let Some(group) = member_group(self, root)
        {
            return members(self, root)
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
