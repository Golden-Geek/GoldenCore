use golden_protocol::UiPresetNavigation;

use crate::{
    engine::Engine,
    node::{Node, NodeId},
};

use super::{
    PRESET_GROUP_TYPE, PRESET_TYPE,
    tree::{PresetBranch, collection_folder},
};

#[derive(Clone, Copy)]
enum Direction {
    Previous,
    Next,
}

impl Direction {
    fn sibling(self, node: &impl Node) -> Option<NodeId> {
        match self {
            Self::Previous => node.node_data().prev_sibling,
            Self::Next => node.node_data().next_sibling,
        }
    }

    fn edge(self, node: &impl Node) -> Option<NodeId> {
        match self {
            Self::Previous => node.node_data().last_child,
            Self::Next => node.node_data().first_child,
        }
    }

    fn siblings<T: Node>(self, engine: &Engine<T>, start: Option<NodeId>) -> impl Iterator<Item = &T> {
        std::iter::successors(start.and_then(|id| engine.nodes.get(id)), move |node| {
            self.sibling(*node).and_then(|id| engine.nodes.get(id))
        })
    }

    fn child_preset<T: Node>(self, engine: &Engine<T>, parent: &T) -> Option<NodeId> {
        self.siblings(engine, self.edge(parent))
            .find(|node| node.get_type() == PRESET_TYPE)
            .map(Node::id)
    }

    fn sibling_preset<T: Node>(self, engine: &Engine<T>, current: &T) -> Option<NodeId> {
        self.siblings(engine, self.sibling(current))
            .find(|node| node.get_type() == PRESET_TYPE)
            .map(Node::id)
    }

    fn adjacent_group_preset<T: Node>(self, engine: &Engine<T>, group: NodeId) -> Option<NodeId> {
        let current = engine.nodes.get(group)?;
        self.siblings(engine, self.sibling(current))
            .filter(|node| node.get_type() == PRESET_GROUP_TYPE)
            .find_map(|node| {
                let folder = engine.nodes.get(collection_folder(engine, node.id(), "presets")?)?;
                self.child_preset(engine, folder)
            })
    }
}

fn last_descendant<T: Node>(engine: &Engine<T>, mut preset: NodeId) -> NodeId {
    while let Some(child) = engine
        .nodes
        .get(preset)
        .and_then(|node| Direction::Previous.child_preset(engine, node))
    {
        preset = child;
    }
    preset
}

pub(super) fn adjacent_preset<T: Node>(engine: &Engine<T>, direction: UiPresetNavigation) -> Option<NodeId> {
    let current_id = engine.node_id_by_uuid(engine.last_loaded_preset()?)?;
    let current = engine.nodes.get(current_id)?;
    let branch = PresetBranch::read(engine, current_id).ok()?;
    let previous = Direction::Previous;
    let next = Direction::Next;
    match direction {
        UiPresetNavigation::PreviousSibling => previous.sibling_preset(engine, current),
        UiPresetNavigation::NextSibling => next.sibling_preset(engine, current),
        UiPresetNavigation::Previous => {
            if let Some(sibling) = previous.sibling_preset(engine, current) {
                return Some(last_descendant(engine, sibling));
            }
            let mut levels = branch.levels.iter().rev();
            levels.next();
            if let Some(parent) = levels.next() {
                return Some(parent.id);
            }
            previous
                .adjacent_group_preset(engine, branch.group)
                .map(|preset| last_descendant(engine, preset))
        }
        UiPresetNavigation::Next => next
            .child_preset(engine, current)
            .or_else(|| {
                branch
                    .levels
                    .iter()
                    .rev()
                    .find_map(|level| next.sibling_preset(engine, engine.nodes.get(level.id)?))
            })
            .or_else(|| next.adjacent_group_preset(engine, branch.group)),
    }
}
