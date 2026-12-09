//! Golden document nodes. Products may supply their own catalog of layer factories
//! and embed the same timing nodes in specialized block types.

use golden_core::{
    node,
    node::{Node, NodeReference, NodeUserPermissions, UserContainerRules, UserCreatableItem},
    parameter::{Enum, ParamValue, ParameterEnumOption, ReferenceTargetKind},
};

use crate::{Block, Cue, CueAction, Sequence};
use golden_core::node::curve::CurveNode;

fn editable() -> NodeUserPermissions {
    NodeUserPermissions {
        can_edit_name: true,
        can_edit_color: true,
        can_remove_and_duplicate: true,
        ..Default::default()
    }
}

fn options(names: &[&str]) -> Vec<ParameterEnumOption> {
    names
        .iter()
        .enumerate()
        .map(|(index, name)| ParameterEnumOption {
            variant_id: (*name).into(),
            value: ParamValue::Enum((*name).into()),
            label: (*name).into(),
            tags: Vec::new(),
            ordering: Some(index as i32),
        })
        .collect()
}

fn nanos(ms: f64) -> u64 {
    (ms * 1_000_000.0).round() as u64
}

/// A product supplies these alongside the generic factories it wants to expose.
#[derive(Clone, Copy)]
pub struct LayerFactory {
    pub node_type: &'static str,
    pub label: &'static str,
    pub create: fn() -> Box<dyn Node>,
}

pub const LAYER_KIND: &str = "golden.timeline.layer";
const CUE: &str = "golden.timeline.cue";
const GROUP: &str = "golden.timeline.group";
const BLOCK: &str = "golden.timeline.block";

fn layer_choices(catalog: &[LayerFactory]) -> Vec<UserCreatableItem> {
    std::iter::once(UserCreatableItem::new(GROUP, GROUP, "Layer Group"))
        .chain(
            catalog
                .iter()
                .map(|entry| UserCreatableItem::new(entry.node_type, LAYER_KIND, entry.label)),
        )
        .collect()
}

fn make_layer(catalog: &'static [LayerFactory], kind: &str) -> Option<Box<dyn Node>> {
    if kind == GROUP {
        let mut group = GroupNode::new();
        group.catalog = catalog;
        return Some(Box::new(group));
    }
    catalog
        .iter()
        .find(|entry| entry.node_type == kind)
        .map(|entry| (entry.create)())
}

#[node("golden.timeline.sequence", label = "Sequence", user_permissions = editable())]
#[children(
    duration_ms: f64 = 30000.0 [0.000001..9000000000000.0] (label = "Duration", widget = "time", unit = "ms", constraint_policy = "reject");
    looping: bool = false (label = "Loop");
)]
pub struct SequenceNode {
    #[state(default = GENERIC_LAYERS)]
    catalog: &'static [LayerFactory],
}

impl SequenceNode {
    pub fn with_layers(catalog: &'static [LayerFactory]) -> Self {
        let mut node = Self::new();
        node.catalog = catalog;
        node
    }

    pub fn compile(&self, cues: Vec<Cue>) -> Result<Sequence, &'static str> {
        Sequence::new(nanos(self.duration_ms.get()), self.looping.get(), cues)
    }
}

#[node("golden.timeline.sequence", from_struct)]
impl Node for SequenceNode {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[GROUP, LAYER_KIND, CUE]))
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        let mut items = layer_choices(self.catalog);
        items.push(UserCreatableItem::new(CUE, CUE, "Cue"));
        items
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        if kind == CUE {
            Some(Box::new(CueNode::new()))
        } else {
            make_layer(self.catalog, kind)
        }
    }
}

#[node("golden.timeline.group", label = "Layer Group", user_permissions = editable())]
pub struct GroupNode {
    #[state(default = GENERIC_LAYERS)]
    catalog: &'static [LayerFactory],
}
#[node("golden.timeline.group", from_struct)]
impl Node for GroupNode {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[GROUP, LAYER_KIND]))
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        layer_choices(self.catalog)
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        make_layer(self.catalog, kind)
    }
}

#[node("golden.timeline.cue", label = "Cue", user_permissions = editable())]
#[children(
    time_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Time", widget = "time", unit = "ms", constraint_policy = "reject");
    action: Enum = "Marker" (label = "Action", enum_options = options(&["Marker","Pause","Jump"]), constraint_policy = "reject");
    target: NodeReference = NodeReference::empty() (label = "Jump to Cue", reference_target_kind = ReferenceTargetKind::AnyNode,
        reference_allowed_node_types = vec![CUE.into()], dependency = |node: &Self| node.action.get_ref().as_str() == "Jump");
)]
pub struct CueNode {}
#[node("golden.timeline.cue", from_struct)]
impl Node for CueNode {}
impl CueNode {
    pub fn cue(&self) -> Cue {
        let action = match self.action.get_ref().as_str() {
            "Pause" => CueAction::Pause,
            "Jump" => CueAction::Jump(self.target.get_ref().uuid.0),
            _ => CueAction::Marker,
        };
        Cue {
            id: self.node_data().meta.uuid.0,
            time: nanos(self.time_ms.get()),
            action,
        }
    }
}

#[node("golden.timeline.block", label = "Block", user_permissions = editable())]
#[children(
    start_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Start", widget = "time", unit = "ms", constraint_policy = "reject");
    length_ms: f64 = 1000.0 [0.000001..9000000000000.0] (label = "Length", widget = "time", unit = "ms", constraint_policy = "reject");
    offset_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Source Offset", widget = "time", unit = "ms", constraint_policy = "reject");
    fade_in_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Fade In", widget = "time", unit = "ms", constraint_policy = "reject");
    fade_out_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Fade Out", widget = "time", unit = "ms", constraint_policy = "reject");
)]
pub struct BlockNode {}
#[node("golden.timeline.block", from_struct)]
impl Node for BlockNode {}
impl BlockNode {
    pub fn block(&self) -> Block {
        Block {
            id: self.node_data().meta.uuid.0,
            start: nanos(self.start_ms.get()),
            length: nanos(self.length_ms.get()),
            source_offset: nanos(self.offset_ms.get()),
            fade_in: nanos(self.fade_in_ms.get()),
            fade_out: nanos(self.fade_out_ms.get()),
        }
    }
}

macro_rules! block_layer {
    ($name:ident, $kind:literal, $label:literal) => {
        #[node($kind, label = $label, user_permissions = editable())]
        #[children(
            seek_policy: Enum = "Live" (label = "Seek Behavior", enum_options = options(&["Live","OnCommit","OnPlayback"]), constraint_policy = "reject");
        )]
        pub struct $name {}
        #[node($kind, from_struct)]
        impl Node for $name {
            fn user_item_kind(&self) -> &str { LAYER_KIND }
            fn user_container_rules(&self) -> Option<UserContainerRules> { Some(UserContainerRules::new(&[BLOCK])) }
            fn user_creatable_items(&self) -> Vec<UserCreatableItem> { vec![UserCreatableItem::new(BLOCK, BLOCK, "Block")] }
            fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
                (kind == BLOCK).then(|| Box::new(BlockNode::new()) as Box<dyn Node>)
            }
        }
    }
}

block_layer!(VideoLayerNode, "golden.timeline.video", "Video Layer");
block_layer!(AudioLayerNode, "golden.timeline.audio", "Audio Layer");

#[node("golden.timeline.curve", label = "Curve Layer", user_permissions = editable())]
#[children(
    seek_policy: Enum = "Live" (label = "Seek Behavior", enum_options = options(&["Live","OnCommit","OnPlayback"]), constraint_policy = "reject");
    node curve: CurveNode = CurveNode::new_with_label("Curve") (label = "Curve");
)]
pub struct CurveLayerNode {}
#[node("golden.timeline.curve", from_struct)]
impl Node for CurveLayerNode {
    fn user_item_kind(&self) -> &str {
        LAYER_KIND
    }
}

const TRIGGER: &str = "golden.timeline.trigger";
#[node("golden.timeline.trigger", label = "Timed Trigger", user_permissions = editable())]
#[children(
    time_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Time", widget = "time", unit = "ms", constraint_policy = "reject");
    fired: ParamValue = ParamValue::Trigger() (label = "Triggered", read_only = true);
)]
pub struct TimedTriggerNode {}
#[node("golden.timeline.trigger", from_struct)]
impl Node for TimedTriggerNode {}

#[node("golden.timeline.triggers", label = "Trigger Layer", user_permissions = editable())]
#[children(
    seek_policy: Enum = "OnPlayback" (label = "Seek Behavior", enum_options = options(&["Live","OnCommit","OnPlayback"]), constraint_policy = "reject");
)]
pub struct TriggerLayerNode {}
#[node("golden.timeline.triggers", from_struct)]
impl Node for TriggerLayerNode {
    fn user_item_kind(&self) -> &str {
        LAYER_KIND
    }
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[TRIGGER]))
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        vec![UserCreatableItem::new(TRIGGER, TRIGGER, "Timed Trigger")]
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        (kind == TRIGGER).then(|| Box::new(TimedTriggerNode::new()) as Box<dyn Node>)
    }
}

pub const GENERIC_LAYERS: &[LayerFactory] = &[
    LayerFactory {
        node_type: "golden.timeline.curve",
        label: "Curve Layer",
        create: || Box::new(CurveLayerNode::new()),
    },
    LayerFactory {
        node_type: "golden.timeline.triggers",
        label: "Trigger Layer",
        create: || Box::new(TriggerLayerNode::new()),
    },
    LayerFactory {
        node_type: "golden.timeline.video",
        label: "Video Layer",
        create: || Box::new(VideoLayerNode::new()),
    },
    LayerFactory {
        node_type: "golden.timeline.audio",
        label: "Audio Layer",
        create: || Box::new(AudioLayerNode::new()),
    },
];
