use std::{any::Any, collections::HashMap};

use serde::{Deserialize, Serialize};

use crate::{
    edit::{Edit, NodeMutationScope, NodeTree},
    engine::Engine,
    events::{Event, EventFrame},
    node::{
        CurveNode, DeclId, EventPropagation, Folder, Node, NodeAuthoredData, NodeData, NodeId, NodeUserPermissions,
        NodeUuid, ParameterValidationContext, UserContainerRules, UserCreatableItem,
    },
    parameter::{NodeReference, ParamValue, Parameter, ParameterChangeCheck, ParameterEnumOption, RangeConstraint},
};

use super::{PRESET_COMMAND_TYPE, PresetCommandNode, PresetStates};

/// Runtime node type for the project's preset manager.
pub const PRESET_MANAGER_TYPE: &str = "preset_manager";
/// Runtime node type for an authored preset group.
pub const PRESET_GROUP_TYPE: &str = "preset_group";
/// Runtime node type for an authored membership.
pub const PRESET_MEMBER_TYPE: &str = "preset_member";
/// Runtime node type for an authored preset.
pub const PRESET_TYPE: &str = "preset";

const SOURCE: &str = "source";

pub(super) fn project_manager<T: Node>(engine: &Engine<T>) -> Option<NodeId> {
    super::tree::children(engine, engine.root)
        .find(|node| node.get_type() == PRESET_MANAGER_TYPE)
        .map(Node::id)
}

pub(crate) fn ensure_project_preset_manager<T: Node>(engine: &mut Engine<T>) {
    let queued = engine.edits.pending.iter().any(|request| {
        matches!(&request.edit, Edit::AddNodeTree { tree, parent, .. }
            if *parent == engine.root && tree.node.get_type() == PRESET_MANAGER_TYPE)
    });
    if project_manager(engine).is_none() && !queued {
        engine.edits.push(Edit::AddNodeTree {
            tree: NodeTree::new(PresetNode::manager()),
            parent: engine.root,
            prev_sibling: None,
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Manager,
    Group,
    Member,
    Preset,
}

impl Kind {
    fn node_type(self) -> &'static str {
        match self {
            Self::Manager => PRESET_MANAGER_TYPE,
            Self::Group => PRESET_GROUP_TYPE,
            Self::Member => PRESET_MEMBER_TYPE,
            Self::Preset => PRESET_TYPE,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Manager => "Preset Manager",
            Self::Group => "Preset Group",
            Self::Member => "Member",
            Self::Preset => "Preset",
        }
    }

    fn catalog_item(self) -> UserCreatableItem {
        UserCreatableItem::new(self.node_type(), self.node_type(), self.label())
    }
}

/// An authored node in the shared preset hierarchy.
pub struct PresetNode {
    data: NodeData,
    kind: Kind,
    states: Option<PresetStates>,
}

impl PresetNode {
    /// Constructs the project-owned root for preset group authoring.
    pub fn manager() -> Self {
        Self::new(Kind::Manager)
    }

    fn new(kind: Kind) -> Self {
        let mut data = NodeData::new(kind.label().to_string());
        data.meta.can_be_disabled = false;
        if kind != Kind::Manager {
            data.meta.user_permissions = NodeUserPermissions {
                can_edit_name: true,
                can_remove_and_duplicate: true,
                ..NodeUserPermissions::none()
            };
        }
        Self {
            data,
            kind,
            states: (kind == Kind::Preset).then(PresetStates::default),
        }
    }

    /// Returns the local authored states when this is an individual preset.
    pub fn states(&self) -> Option<&PresetStates> {
        self.states.as_ref()
    }

    fn state_tree(kind: Kind) -> NodeTree {
        let mut tree = NodeTree::new(Self::new(kind));
        match kind {
            Kind::Group => {
                tree.push_child(transition(false));
                tree.push_child(collection("Members", "members", PresetCollection::Members));
                tree.push_child(collection("Presets", "presets", PresetCollection::Presets));
            }
            Kind::Preset => tree.push_child(transition(true)),
            Kind::Member => {
                tree.push_child(NodeTree::new(parameter(
                    "Source",
                    SOURCE,
                    ParamValue::Reference(NodeReference::empty()),
                )));
                let mut mode = parameter("Load Mode", "recall_mode", ParamValue::Enum("automatic".into()));
                mode.constraints.enum_options = [
                    ("automatic", "Inherit"),
                    ("disabled", "Disabled"),
                    ("start", "Set at Start"),
                    ("interpolate", "Interpolate"),
                    ("end", "Set at End"),
                    ("percentage", "Set at %"),
                ]
                .into_iter()
                .map(|(id, label)| ParameterEnumOption {
                    variant_id: id.into(),
                    value: ParamValue::Str(id.into()),
                    label: label.into(),
                    tags: Vec::new(),
                    ordering: None,
                })
                .collect::<Vec<_>>()
                .into();
                tree.push_child(NodeTree::new(mode));
                let mut percentage = parameter("Set at %", "recall_percentage", ParamValue::Float(50.0));
                percentage.constraints.range = Some(RangeConstraint::Uniform {
                    min: Some(0.0),
                    max: Some(100.0),
                });
                tree.push_child(NodeTree::new(percentage));
            }
            Kind::Manager => {}
        }
        tree
    }

    fn child_kind(&self) -> Option<Kind> {
        match self.kind {
            Kind::Manager => Some(Kind::Group),
            Kind::Preset => Some(Kind::Preset),
            _ => None,
        }
    }
}

pub(super) fn parameter(label: &str, declaration: &str, value: ParamValue) -> Parameter {
    let mut node = Parameter::new(label, value, ParameterChangeCheck::ValueChange);
    node.node_data_mut().meta.decl_id = DeclId(declaration.to_string());
    node.control_modes_enabled = false;
    node
}

fn transition(overrides: bool) -> NodeTree {
    use crate::node::curve::CurveRangeConstraint;

    let mut folder = Folder::new_schema_owned("Transition");
    folder.node_data_mut().meta.decl_id = DeclId("transition".into());
    let mut tree = NodeTree::new(folder);
    if overrides {
        tree.push_child(NodeTree::new(parameter(
            "Override Duration",
            "override_duration",
            ParamValue::Bool(false),
        )));
    }
    let mut duration = parameter("Duration", "duration", ParamValue::Float(0.0));
    duration.constraints.range = Some(RangeConstraint::Uniform {
        min: Some(0.0),
        max: None,
    });
    tree.push_child(NodeTree::new(duration));
    if overrides {
        tree.push_child(NodeTree::new(parameter(
            "Override Curve",
            "override_curve",
            ParamValue::Bool(false),
        )));
    }
    let mut curve = CurveNode::new_with_label("Custom Curve")
        .with_user_editable_range(false)
        .with_range_constraint(Some(CurveRangeConstraint::DEFAULT));
    curve.node_data_mut().meta.can_be_disabled = true;
    curve.node_data_mut().meta.enabled = false;
    tree.push_child(NodeTree::new(curve));
    tree
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PresetCollection {
    Members,
    Presets,
}

impl PresetCollection {
    fn kind(self) -> Kind {
        match self {
            Self::Members => Kind::Member,
            Self::Presets => Kind::Preset,
        }
    }

    pub(crate) fn rules(self) -> UserContainerRules {
        UserContainerRules::new(match self {
            Self::Members => &[PRESET_MEMBER_TYPE, "folder"],
            Self::Presets => &[PRESET_TYPE],
        })
    }

    pub(crate) fn items(self) -> Vec<UserCreatableItem> {
        let mut items = vec![self.kind().catalog_item()];
        if matches!(self, Self::Members) {
            items.push(UserCreatableItem::new("folder", "folder", "Folder"));
        }
        items
    }

    pub(crate) fn create(self, node_type: &str) -> Option<NodeTree> {
        if matches!(self, Self::Members) && node_type == "folder" {
            return Some(NodeTree::new(Folder::new_preset_collection("Folder", Self::Members)));
        }
        let kind = self.kind();
        (node_type == kind.node_type()).then(|| PresetNode::state_tree(kind))
    }
}

fn collection(label: &str, declaration: &str, contents: PresetCollection) -> NodeTree {
    let mut folder = Folder::new_preset_collection(label, contents);
    folder.node_data_mut().meta.decl_id = DeclId(declaration.to_string());
    NodeTree::new(folder)
}

impl Node for PresetNode {
    fn node_data(&self) -> &NodeData {
        &self.data
    }
    fn node_data_mut(&mut self) -> &mut NodeData {
        &mut self.data
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_type(&self) -> &str {
        self.kind.node_type()
    }

    fn project_create(node_type: &str) -> Option<Self> {
        let kind = match node_type {
            PRESET_MANAGER_TYPE => Kind::Manager,
            PRESET_GROUP_TYPE => Kind::Group,
            PRESET_MEMBER_TYPE => Kind::Member,
            PRESET_TYPE => Kind::Preset,
            _ => return None,
        };
        Some(Self::new(kind))
    }

    fn project_preserve_identity(&self) -> bool {
        true
    }

    fn is_declared_user_item(&self) -> bool {
        self.kind != Kind::Manager
    }

    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(match self.kind {
            Kind::Manager => &[PRESET_GROUP_TYPE, PRESET_COMMAND_TYPE],
            Kind::Preset => &[PRESET_TYPE],
            _ => &[],
        }))
    }

    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        if self.kind == Kind::Manager {
            return vec![
                Kind::Group.catalog_item(),
                UserCreatableItem::new(PRESET_COMMAND_TYPE, PRESET_COMMAND_TYPE, "Preset Command"),
            ];
        }
        self.child_kind().map(Kind::catalog_item).into_iter().collect()
    }

    fn create_user_item_tree(&self, node_type: &str) -> Option<NodeTree> {
        if self.kind == Kind::Manager && node_type == PRESET_COMMAND_TYPE {
            return Some(NodeTree::new(PresetCommandNode::new()));
        }
        let child = self.child_kind()?;
        (node_type == child.node_type()).then(|| Self::state_tree(child))
    }

    fn validate_parameter_change(&self, change: &ParameterValidationContext<'_>) -> Result<(), String> {
        if self.kind != Kind::Member {
            return Ok(());
        }
        let ParamValue::Reference(reference) = change.value else {
            return Ok(());
        };
        let Some(source) = change.node(change.parameter) else {
            return Ok(());
        };
        if source.node_data().meta.decl_id.0 != SOURCE || source.node_data().parent != Some(self.id()) {
            return Ok(());
        }
        let mut cursor = change.resolve(reference.uuid());
        while let Some(node) = cursor.and_then(|id| change.node(id)) {
            if node.get_type() == PRESET_MANAGER_TYPE {
                return Err("a preset member cannot target the Preset Manager or its contents".into());
            }
            cursor = node.node_data().parent;
        }
        Ok(())
    }

    fn engine_capture_authored_data(&self) -> Result<NodeAuthoredData, String> {
        Ok(match &self.states {
            Some(states) => NodeAuthoredData::preset(states.clone()),
            None => NodeAuthoredData::json(serde_json::Value::Null),
        })
    }

    fn engine_restore_authored_data(&mut self, data: NodeAuthoredData) -> Result<(), String> {
        if let Some(states) = &mut self.states {
            *states = data.into_preset()?;
        } else {
            self.project_decode_data(data.as_json()?)?;
        }
        Ok(())
    }

    fn event_propagation(&self, _: &Event, _: u32) -> EventPropagation {
        EventPropagation::PassOn
    }
    fn needs_update(&self) -> bool {
        false
    }
    fn inbox_requires_tree_snapshot(&self, _: &EventFrame) -> bool {
        false
    }
    fn lifecycle_requires_tree_snapshot(&self) -> bool {
        false
    }
}

/// Builds an undoable edit to an individual preset's typed local states.
///
/// The edit is published only if the callback succeeds. It operates on the
/// current state at application time and shares unchanged pages with history.
pub fn edit_states<F>(node: NodeId, edit: F) -> Edit
where
    F: FnOnce(&mut PresetStates) -> Result<(), String> + Send + 'static,
{
    Edit::CallNodeMutationCoalesced {
        node,
        needs_tree_snapshot: false,
        scope: NodeMutationScope::SelfData,
        callback: Box::new(move |node, _| {
            let states = node
                .as_any_mut()
                .downcast_mut::<PresetNode>()
                .and_then(|preset| preset.states.as_mut())
                .ok_or("state edits require a preset")?;
            let mut updated = states.clone();
            edit(&mut updated)?;
            *states = updated;
            Ok(())
        }),
    }
}

pub(crate) fn states(node: &dyn Node) -> Option<&PresetStates> {
    node.as_any().downcast_ref::<PresetNode>()?.states()
}

pub(crate) fn capture_states(node: &dyn Node) -> Option<PresetStates> {
    states(node).filter(|states| !states.is_empty()).cloned()
}

pub(crate) fn attach_states(node: &mut dyn Node, captured: &Option<PresetStates>) -> Result<(), &'static str> {
    let Some(captured) = captured else { return Ok(()) };
    let states = node
        .as_any_mut()
        .downcast_mut::<PresetNode>()
        .and_then(|preset| preset.states.as_mut())
        .ok_or("preset states can only be loaded onto a preset node")?;
    *states = captured.clone();
    Ok(())
}

pub(crate) fn remap_states(node: &mut dyn Node, uuids: &HashMap<NodeUuid, NodeUuid>) {
    if let Some(states) = node
        .as_any_mut()
        .downcast_mut::<PresetNode>()
        .and_then(|preset| preset.states.as_mut())
    {
        states.remap(uuids);
    }
}
