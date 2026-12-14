use std::collections::HashMap;

use crate::{
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
    parameter::{ParamValue, Parameter},
};

use super::{
    PRESET_GROUP_TYPE, PRESET_MANAGER_TYPE, PRESET_MEMBER_TYPE, PRESET_TYPE, PresetContext, PresetDependency,
    PresetProvider, PresetStates, PresetUnresolvedReason, cache::PresetDependencies, states,
};

pub(super) struct PresetRead<'a, T: Node> {
    pub(super) engine: &'a Engine<T>,
    pub(super) dependencies: Option<&'a PresetDependencies>,
}

impl<T: Node> Copy for PresetRead<'_, T> {}

impl<T: Node> Clone for PresetRead<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T: Node> PresetRead<'a, T> {
    pub(super) fn untracked(engine: &'a Engine<T>) -> Self {
        Self {
            engine,
            dependencies: None,
        }
    }

    fn record(&self, dependency: PresetDependency) {
        if let Some(dependencies) = self.dependencies {
            dependencies.record(dependency);
        }
    }

    pub(super) fn node(&self, id: NodeId) -> Option<&'a T> {
        self.record(PresetDependency::Node(id));
        self.engine.nodes.get(id)
    }

    fn structure(&self, id: NodeId) -> Option<&'a T> {
        self.record(PresetDependency::Structure(id));
        self.engine.nodes.get(id)
    }

    fn placement(&self, id: NodeId) -> Option<&'a T> {
        self.record(PresetDependency::Placement(id));
        self.engine.nodes.get(id)
    }

    pub(super) fn resolve(&self, uuid: NodeUuid) -> Option<NodeId> {
        self.record(PresetDependency::Identity(uuid));
        self.engine.node_id_by_uuid(uuid)
    }

    pub(super) fn children(self, parent: NodeId) -> impl Iterator<Item = &'a T> {
        let mut next = self.structure(parent).and_then(|node| node.node_data().first_child);
        std::iter::from_fn(move || {
            let node = self.structure(next?)?;
            next = node.node_data().next_sibling;
            Some(node)
        })
    }

    pub(super) fn child_by_decl(self, parent: NodeId, declaration: &str) -> Option<&'a T> {
        self.children(parent)
            .find(|node| node.node_data().meta.decl_id.0 == declaration)
    }

    pub(super) fn folder_by_decl(self, parent: NodeId, declaration: &str) -> Option<NodeId> {
        let first = self.structure(parent)?.node_data().first_child;
        siblings(self.engine, first)
            .filter(|node| node.get_type() == "folder")
            .filter_map(|node| self.structure(node.id()))
            .find(|node| node.node_data().meta.decl_id.0 == declaration)
            .map(Node::id)
    }

    pub(super) fn in_preset_tree(&self, mut current: Option<NodeId>) -> bool {
        while let Some(node) = current.and_then(|id| self.placement(id)) {
            if node.get_type() == PRESET_MANAGER_TYPE {
                return true;
            }
            current = node.node_data().parent;
        }
        false
    }

    pub(super) fn members(self, root: NodeId) -> impl Iterator<Item = &'a T> {
        let mut pending = vec![self.structure(root).and_then(|node| node.node_data().first_child)];
        std::iter::from_fn(move || {
            while let Some(next) = pending.last_mut() {
                let Some(node) = next.and_then(|id| self.structure(id)) else {
                    pending.pop();
                    continue;
                };
                *next = node.node_data().next_sibling;
                match node.get_type() {
                    PRESET_MEMBER_TYPE => return Some(node),
                    "folder" => pending.push(node.node_data().first_child),
                    _ => {}
                }
            }
            None
        })
    }

    fn collection_folder(self, group: NodeId, declaration: &str) -> Option<NodeId> {
        let group = self.placement(group)?;
        let manager = group.node_data().parent.and_then(|id| self.placement(id))?;
        if group.get_type() != PRESET_GROUP_TYPE || manager.get_type() != PRESET_MANAGER_TYPE {
            return None;
        }
        self.folder_by_decl(group.id(), declaration)
    }
}

pub(super) struct BranchLevel<'a> {
    pub(super) id: NodeId,
    pub(super) preset: NodeUuid,
    pub(super) states: &'a PresetStates,
}

pub(super) struct PresetBranch<'a> {
    pub(super) group: NodeId,
    pub(super) members: NodeId,
    pub(super) levels: Vec<BranchLevel<'a>>,
}

impl<'a> PresetBranch<'a> {
    pub(super) fn read<T: Node>(engine: &'a Engine<T>, selected: NodeId) -> Result<Self, String> {
        Self::read_from(PresetRead::untracked(engine), selected)
    }

    pub(super) fn read_from<T: Node>(read: PresetRead<'a, T>, selected: NodeId) -> Result<Self, String> {
        let invalid_branch = || format!("node {} does not identify a preset in a group", selected.0);
        let mut current = read.placement(selected).ok_or_else(invalid_branch)?;
        let mut levels = Vec::new();
        while current.get_type() == PRESET_TYPE {
            let current_preset = read.node(current.id()).ok_or_else(invalid_branch)?;
            levels.push(BranchLevel {
                id: current.id(),
                preset: current.node_data().meta.uuid,
                states: states(current_preset).ok_or_else(invalid_branch)?,
            });
            current = current
                .node_data()
                .parent
                .and_then(|id| read.placement(id))
                .ok_or_else(invalid_branch)?;
        }
        let group = current.node_data().parent.ok_or_else(invalid_branch)?;
        if levels.is_empty() || read.collection_folder(group, "presets") != Some(current.id()) {
            return Err(invalid_branch());
        }
        let members = read.collection_folder(group, "members").ok_or_else(invalid_branch)?;
        levels.reverse();
        Ok(Self { group, members, levels })
    }

    pub(super) fn selected(&self) -> NodeUuid {
        self.levels
            .last()
            .expect("a validated preset branch has a selected preset")
            .preset
    }
}

pub(super) fn collection_folder<T: Node>(engine: &Engine<T>, group: NodeId, declaration: &str) -> Option<NodeId> {
    PresetRead::untracked(engine).collection_folder(group, declaration)
}

pub(super) fn members<T: Node>(engine: &Engine<T>, root: NodeId) -> impl Iterator<Item = &T> {
    PresetRead::untracked(engine).members(root)
}

pub(crate) fn member_group<T: Node>(engine: &Engine<T>, mut folder: NodeId) -> Option<NodeId> {
    loop {
        let node = engine.nodes.get(folder)?;
        if node.get_type() != "folder" {
            return None;
        }
        let parent = node.node_data().parent?;
        if collection_folder(engine, parent, "members") == Some(folder) {
            return Some(parent);
        }
        folder = parent;
    }
}

pub(super) fn children<T: Node>(engine: &Engine<T>, parent: NodeId) -> impl Iterator<Item = &T> {
    PresetRead::untracked(engine).children(parent)
}

pub(super) fn siblings<T: Node>(engine: &Engine<T>, mut next: Option<NodeId>) -> impl Iterator<Item = &T> {
    std::iter::from_fn(move || {
        let node = engine.nodes.get(next?)?;
        next = node.node_data().next_sibling;
        Some(node)
    })
}

pub(super) fn child_by_decl<'a, T: Node>(engine: &'a Engine<T>, parent: NodeId, declaration: &str) -> Option<&'a T> {
    PresetRead::untracked(engine).child_by_decl(parent, declaration)
}

pub(super) fn source_uuid<T: Node>(engine: &Engine<T>, member: &T) -> Option<NodeUuid> {
    read_source_uuid(PresetRead::untracked(engine), member)
}

fn read_source_uuid<T: Node>(read: PresetRead<'_, T>, member: &T) -> Option<NodeUuid> {
    if member.get_type() != PRESET_MEMBER_TYPE {
        return None;
    }
    let source_id = read.child_by_decl(member.id(), "source")?.id();
    let source = read.node(source_id)?.as_any().downcast_ref::<Parameter>()?;
    match &source.value {
        ParamValue::Reference(reference) if !reference.uuid().is_nil() => Some(reference.uuid()),
        _ => None,
    }
}

pub(super) fn member_provider<'a, T: Node>(
    engine: &'a Engine<T>,
    member: &T,
    options: &'a HashMap<String, ParamValue>,
) -> Result<(&'a dyn PresetProvider, PresetContext<'a>), PresetUnresolvedReason> {
    read_member_provider(PresetRead::untracked(engine), member, options)
}

pub(super) fn read_member_provider<'a, T: Node>(
    read: PresetRead<'a, T>,
    member: &T,
    options: &'a HashMap<String, ParamValue>,
) -> Result<(&'a dyn PresetProvider, PresetContext<'a>), PresetUnresolvedReason> {
    let source = read_source_uuid(read, member).ok_or(PresetUnresolvedReason::UnassignedSource)?;
    let id = read
        .resolve(source)
        .ok_or(PresetUnresolvedReason::MissingSource(source))?;
    read.engine
        .read_preset_provider(id, options, read.dependencies)
        .ok_or(PresetUnresolvedReason::UnavailableProvider(source))
}

pub(super) fn in_preset_tree<T: Node>(engine: &Engine<T>, current: Option<NodeId>) -> bool {
    PresetRead::untracked(engine).in_preset_tree(current)
}
