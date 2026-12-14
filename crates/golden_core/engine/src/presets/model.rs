use std::{any::Any, collections::HashMap, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::{
    edit::{Edit, NodeMutationScope, NodeTree},
    engine::Engine,
    events::{CustomEvent, Event, EventFrame, EventKind},
    node::{
        CurveNode, DeclId, EventPropagation, Folder, Node, NodeAuthoredData, NodeData, NodeId, NodeUserPermissions,
        NodeUuid, ParameterValidationContext, UserContainerRules, UserCreatableItem,
    },
    parameter::{NodeReference, ParamValue, Parameter, ParameterChangeCheck, RangeConstraint},
    process_ctx::ProcessCtx,
    script::{ScriptAppOperationRequest, app_operations::APP_OPERATION_RESULT_TOPIC},
};

use super::{
    PRESET_COMMAND_TYPE, PresetCommandNode, PresetStates,
    options::{MEMBER, OVERRIDES, RECALL_MODE, default_load_mode, load_mode_options, validate_load_mode},
};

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
    load: Option<NodeId>,
    direct_load: Option<NodeId>,
    trigger_sequence: u64,
    request_owner: Arc<()>,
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
                can_edit_color: matches!(kind, Kind::Group | Kind::Preset),
                can_remove_and_duplicate: true,
                ..NodeUserPermissions::none()
            };
        }
        Self {
            data,
            kind,
            states: (kind == Kind::Preset).then(PresetStates::default),
            load: None,
            direct_load: None,
            trigger_sequence: 0,
            request_owner: Arc::new(()),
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
            Kind::Preset => {
                tree.children.extend(load_triggers());
                tree.push_child(super::options::settings_folder("Members", super::options::OVERRIDES));

                tree.push_child(transition(true));
            }
            Kind::Member => {
                tree.push_child(NodeTree::new(parameter(
                    "Source",
                    SOURCE,
                    ParamValue::Reference(NodeReference::empty()),
                )));
                let mut mode = parameter("Load Mode", RECALL_MODE, ParamValue::Enum("interpolate".into()));
                mode.constraints.enum_options = load_mode_options(false);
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

pub(super) fn load_triggers() -> [NodeTree; 2] {
    [
        NodeTree::new(parameter("Load", "load", ParamValue::Trigger())),
        NodeTree::new(parameter("Direct Load", "direct_load", ParamValue::Trigger())),
    ]
}

fn transition(overrides: bool) -> NodeTree {
    use crate::node::curve::CurveRangeConstraint;

    let mut folder = Folder::new_schema_owned("Transition");
    folder.node_data_mut().meta.decl_id = DeclId("transition".into());
    let mut tree = NodeTree::new(folder);
    let mut duration = parameter("Duration", "duration", ParamValue::Float(0.0));
    duration.constraints.range = Some(RangeConstraint::Uniform {
        min: Some(0.0),
        max: None,
    });
    duration.node_data_mut().meta.can_be_disabled = overrides;
    duration.node_data_mut().meta.enabled = !overrides;
    tree.push_child(NodeTree::new(duration));
    let mut curve = CurveNode::new_with_label("Interpolation Curve")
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
        let Some(source) = change.node(change.parameter) else {
            return Ok(());
        };
        if source.node_data().meta.decl_id.0 == RECALL_MODE
            && let ParamValue::Enum(mode) = change.value
        {
            let membership = match self.kind {
                Kind::Member if source.node_data().parent == Some(self.id()) => Some(self.id()),
                Kind::Preset => source.node_data().parent.and_then(|row| {
                    let collection = change.node(change.node(row)?.node_data().parent?)?;
                    if collection.node_data().parent != Some(self.id())
                        || collection.node_data().meta.decl_id.0 != OVERRIDES
                    {
                        return None;
                    }
                    validation_reference(change, row, MEMBER)
                }),
                _ => None,
            };
            if let Some(member) = membership {
                let source = validation_reference(change, member, SOURCE).and_then(|id| change.parameter_value(id));
                return validate_load_mode(mode, self.kind == Kind::Preset, default_load_mode(source.as_ref()));
            }
        }
        if self.kind != Kind::Member {
            return Ok(());
        }
        let ParamValue::Reference(reference) = change.value else {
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

    fn ready_requires_tree_snapshot(&self) -> bool {
        self.kind == Kind::Preset
    }
    fn on_node_ready(&mut self, ctx: &mut ProcessCtx, _: crate::node::NodeCreationContext) {
        if self.kind == Kind::Preset
            && let Some(tree) = ctx.tree_snapshot()
        {
            self.load = tree.find_child_by_decl_id(self.id(), "load");
            self.direct_load = tree.find_child_by_decl_id(self.id(), "direct_load");
        }
    }
    fn destroy(&mut self, _: &mut ProcessCtx) {
        self.request_owner = Arc::new(());
    }
    fn on_param_change(&mut self, ctx: &mut ProcessCtx, parameter: NodeId, value: ParamValue) {
        if !matches!(value, ParamValue::Trigger()) {
            return;
        }
        let mode = if Some(parameter) == self.load {
            "timed"
        } else if Some(parameter) == self.direct_load {
            "immediate"
        } else {
            return;
        };
        self.trigger_sequence = self.trigger_sequence.wrapping_add(1);
        let id = format!("preset-load-{}-{}", self.data.meta.uuid.0, self.trigger_sequence);
        let payload =
            serde_json::json!({"kind":"recall","preset":self.data.meta.uuid,"mode":mode,"scope":{"kind":"all"}});
        match ScriptAppOperationRequest::reserve(&id, golden_protocol::PRESET_OPERATION_NAMESPACE, "edit")
            .and_then(|reservation| reservation.finish(payload).map_err(|error| error.to_string()))
        {
            Ok(request) => ctx.enqueue_app_operation(self.id(), Arc::downgrade(&self.request_owner), request),
            Err(error) => ctx.set_node_warning_with(self.id(), Some("preset_load"), error, None),
        }
    }
    fn on_custom_event(&mut self, ctx: &mut ProcessCtx, event: CustomEvent) {
        if self.kind != Kind::Preset || event.topic != APP_OPERATION_RESULT_TOPIC || event.origin != Some(self.id()) {
            return;
        }
        let reply = &event.payload["args"][0];
        if reply["status"] == "rejected" {
            let message = reply["message"].as_str().unwrap_or("Preset load was rejected");
            ctx.set_node_warning_with(self.id(), Some("preset_load"), message, None);
        } else {
            ctx.clear_node_warning(self.id(), Some("preset_load"));
        }
    }

    fn child_event_interest_depth(&self, event: &Event) -> u32 {
        u32::from(matches!(&event.kind, EventKind::ParamChanged { param, .. }
            if self.load == Some(*param) || self.direct_load == Some(*param)))
    }
    fn event_propagation(&self, event: &Event, _: u32) -> EventPropagation {
        if self.child_event_interest_depth(event) > 0
            || matches!(&event.kind, EventKind::Custom(event)
                if self.kind == Kind::Preset && event.topic == APP_OPERATION_RESULT_TOPIC && event.origin == Some(self.id()))
        {
            EventPropagation::Notify
        } else {
            EventPropagation::PassOn
        }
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

fn validation_reference(change: &ParameterValidationContext<'_>, parent: NodeId, declaration: &str) -> Option<NodeId> {
    let mut current = change.node(parent)?.node_data().first_child;
    while let Some(node) = current.and_then(|id| change.node(id)) {
        if node.node_data().meta.decl_id.0 == declaration {
            return match change.parameter_value(node.id())? {
                ParamValue::Reference(reference) => change.resolve(reference.uuid()),
                _ => None,
            };
        }
        current = node.node_data().next_sibling;
    }
    None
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
