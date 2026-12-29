//! Ordinary parameter nodes for value slots. Preset pages retain the complete captured
//! state, including control mode and provider state, while these leaves expose its value.
use std::collections::{BTreeMap, HashMap};

use crate::{
    edit::{Edit, NodeTree},
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
    parameter::{NodeReference, ParamValue, Parameter},
};

use super::{
    PRESET_TYPE, PresetEntry, PresetStateKey, PresetStates, PresetTarget, PresetValue, edit_states,
    matrix::{editable_enablement, editable_parameter},
    model::parameter,
    options::{MEMBER, OVERRIDES, add_tree, folder, leaf, override_rows, set_param, settings_folder},
    tree::children,
};

const STATE_PREFIX: &str = "state_";
const ENABLED_PREFIX: &str = "state_enabled_";

fn declaration(target: &PresetTarget) -> String {
    let prefix = if target.is_node_enablement() {
        ENABLED_PREFIX
    } else {
        STATE_PREFIX
    };
    format!("{prefix}{}", target.node.0.simple())
}

fn target(declaration: &str) -> Option<PresetTarget> {
    if let Some(uuid) = declaration.strip_prefix(ENABLED_PREFIX) {
        return Some(PresetTarget::node_enablement(NodeUuid(
            uuid::Uuid::parse_str(uuid).ok()?,
        )));
    }
    let node = NodeUuid(uuid::Uuid::parse_str(declaration.strip_prefix(STATE_PREFIX)?).ok()?);
    Some(PresetTarget { node, aspect: None })
}

pub(super) fn edits<T: Node>(engine: &Engine<T>, preset: NodeId, states: &PresetStates) -> Vec<Edit> {
    let rows: HashMap<_, _> = override_rows(engine, preset).collect();
    let mut existing = HashMap::new();
    for (&member, &row) in &rows {
        for node in children(engine, row) {
            if let Some(target) = target(&node.node_data().meta.decl_id.0)
                && let Some(parameter) = node.as_any().downcast_ref::<Parameter>()
            {
                existing.insert((member, target), parameter);
            }
        }
    }

    let mut edits = Vec::new();
    let mut detached = BTreeMap::<_, Vec<NodeTree>>::new();
    for (slot, entry) in states.iter() {
        if !rows.contains_key(&slot.member) {
            detached.entry(slot.member).or_default();
        }
        let Some(value) = entry.value() else { continue };
        if slot.target.aspect.is_some() && !slot.target.is_node_enablement() {
            continue;
        }
        let value = value.value();
        if let Some(parameter) = existing.remove(&(slot.member, slot.target.clone())) {
            if parameter.value != *value {
                edits.push(set_param(parameter.id(), value.clone()));
            }
            continue;
        }
        let declaration = declaration(&slot.target);
        let parameter = if let Some(source) = editable_parameter(engine, &slot.target) {
            let mut parameter = parameter(&source.node_data().meta.label, &declaration, value.clone());
            parameter.constraints = source.constraints.clone();
            parameter.ui_hints = source.ui_hints.clone();
            parameter
        } else if matches!(value, ParamValue::Bool(_)) && editable_enablement(engine, &slot.target).is_some() {
            parameter("Enabled", &declaration, value.clone())
        } else {
            continue;
        };
        let tree = NodeTree::new(parameter);
        if let Some(&row) = rows.get(&slot.member) {
            edits.push(add_tree(engine, row, tree));
        } else {
            detached.entry(slot.member).or_default().push(tree);
        }
    }
    for parameter in existing.values() {
        edits.push(Edit::RemoveNode { node: parameter.id() });
    }

    let mut missing = detached
        .into_iter()
        .map(|(member, values)| {
            let name = engine
                .node_id_by_uuid(member)
                .and_then(|id| engine.nodes.get(id))
                .map_or("Member", |node| node.node_data().meta.label.as_str());
            let mut reference = parameter("Membership", MEMBER, ParamValue::Reference(NodeReference::new(member)));
            reference.read_only = true;
            reference.persist_read_only_value = true;
            let mut row =
                settings_folder(name, &format!("member_{}", member.0.simple())).with_child(NodeTree::new(reference));
            row.children.extend(values);
            row
        })
        .peekable();
    if let Some(parent) = folder(engine, preset, OVERRIDES) {
        for row in missing {
            edits.push(add_tree(engine, parent, row));
        }
    } else if missing.peek().is_some() {
        let mut collection = settings_folder("Members", OVERRIDES);
        collection.children.extend(missing);
        edits.push(add_tree(engine, preset, collection));
    }
    edits
}

impl<T: Node> Engine<T> {
    pub(crate) fn update_stored_preset_parameter(&mut self, node: NodeId, value: &ParamValue) {
        let Some(node) = self.nodes.get(node) else { return };
        let Some(target) = target(&node.node_data().meta.decl_id.0) else {
            return;
        };
        let Some(row) = node.node_data().parent else { return };
        let Some(parent) = self
            .nodes
            .get(row)
            .and_then(|node| node.node_data().parent)
            .and_then(|id| self.nodes.get(id))
            .filter(|node| node.node_data().meta.decl_id.0 == OVERRIDES && node.get_type() == "folder")
            .and_then(|node| node.node_data().parent)
            .and_then(|id| self.nodes.get(id))
            .filter(|node| node.get_type() == PRESET_TYPE)
        else {
            return;
        };
        let Some(ParamValue::Reference(member)) = leaf(self, row, MEMBER).map(|param| &param.value) else {
            return;
        };
        let slot = PresetStateKey {
            member: member.uuid(),
            target,
        };
        let Some(entry) = super::states(parent).and_then(|states| states.get(&slot)) else {
            return;
        };
        let Some(prior) = entry.value() else { return };
        if value == prior.value() {
            return;
        }
        let next = if slot.target.is_node_enablement() {
            PresetValue::from(value.clone())
        } else {
            let mut state = prior.clone().parameter_state();
            state.value = value.clone();
            PresetValue::from(state)
        };
        let next = if matches!(entry, PresetEntry::Pinned(_)) {
            PresetEntry::pinned(next)
        } else {
            PresetEntry::local(next)
        };
        self.edits.push(edit_states(parent.id(), move |states| {
            states.insert(slot, next)?;
            Ok(())
        }));
    }
}
