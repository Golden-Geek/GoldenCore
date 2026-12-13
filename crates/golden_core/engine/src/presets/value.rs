use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::node::{DeclId, NodeUuid, UserNodeRole};
use crate::parameter::{
    NodeReference, ParamValue, ParamValueProjection, ParameterControlMode, ParameterControlSpec, ParameterControlState,
    authored_value_eq,
};

/// Typed state of one resolved target. Common scalar values are stored inline.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PresetValue {
    /// One ordinary typed value.
    Value(ParamValue),
    /// A parameter with applicable enablement or authored controller settings.
    Parameter(Arc<PresetParameterState>),
}

impl From<ParamValue> for PresetValue {
    fn from(value: ParamValue) -> Self {
        Self::Value(value)
    }
}

impl From<PresetParameterState> for PresetValue {
    fn from(state: PresetParameterState) -> Self {
        if state.enabled.is_none() && state.control == PresetParameterControl::Manual {
            Self::Value(state.value)
        } else {
            Self::Parameter(Arc::new(state))
        }
    }
}

impl PartialEq for PresetValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Value(left), Self::Value(right)) => authored_value_eq(left, right),
            (Self::Parameter(left), Self::Parameter(right)) => Arc::ptr_eq(left, right) || left == right,
            _ => false,
        }
    }
}

impl PresetValue {
    /// Returns the stored typed value, including the authored value for a controlled parameter.
    pub fn value(&self) -> &ParamValue {
        match self {
            Self::Value(value) => value,
            Self::Parameter(parameter) => &parameter.value,
        }
    }

    /// Returns complete authored state, using manual control for an ordinary value.
    pub fn parameter_state(&self) -> PresetParameterState {
        match self {
            Self::Value(value) => PresetParameterState {
                value: value.clone(),
                enabled: None,
                control: PresetParameterControl::Manual,
            },
            Self::Parameter(parameter) => (**parameter).clone(),
        }
    }

    pub(super) fn values_are_finite(&self) -> bool {
        match self {
            Self::Value(value) => value.has_only_finite_numbers(),
            Self::Parameter(parameter) => parameter.values_are_finite(),
        }
    }

    pub(super) fn visit_uuids(&self, visit: &mut dyn FnMut(NodeUuid)) {
        match self {
            Self::Value(value) => visit_value_reference(value, visit),
            Self::Parameter(parameter) => parameter.visit_uuids(visit),
        }
    }

    pub(super) fn clear_runtime_caches(&mut self) {
        match self {
            Self::Value(value) => visit_value_reference_mut(value, &mut NodeReference::clear_cached_id),
            Self::Parameter(parameter) => {
                Arc::make_mut(parameter).visit_references_mut(&mut NodeReference::clear_cached_id)
            }
        }
    }

    pub(super) fn remap(&mut self, uuids: &HashMap<NodeUuid, NodeUuid>) {
        match self {
            Self::Value(value) => visit_value_reference_mut(value, &mut |reference| remap_reference(reference, uuids)),
            Self::Parameter(parameter) => Arc::make_mut(parameter).remap(uuids),
        }
    }
}

/// An ordinary parameter's authored value, enablement and complete controller.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PresetParameterState {
    /// Authored input value independent of the current runtime output.
    pub value: ParamValue,
    /// Authored enablement for an individually disableable parameter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Authored controller and its settings.
    pub control: PresetParameterControl,
}

impl PartialEq for PresetParameterState {
    fn eq(&self, other: &Self) -> bool {
        authored_value_eq(&self.value, &other.value)
            && self.enabled == other.enabled
            && match (&self.control, &other.control) {
                (PresetParameterControl::Binding(left), PresetParameterControl::Binding(right))
                | (PresetParameterControl::Proxy(left), PresetParameterControl::Proxy(right)) => {
                    left == right
                        && left.cached_name == right.cached_name
                        && left.relative_path_from_root == right.relative_path_from_root
                }
                (left, right) => left == right,
            }
    }
}

impl PresetParameterState {
    pub(super) fn values_are_finite(&self) -> bool {
        self.value.has_only_finite_numbers()
            && match &self.control {
                PresetParameterControl::Animation(animation) => animation.values_are_finite(),
                _ => true,
            }
    }

    fn visit_uuids(&self, visit: &mut dyn FnMut(NodeUuid)) {
        visit_value_reference(&self.value, visit);
        match &self.control {
            PresetParameterControl::Proxy(reference) | PresetParameterControl::Binding(reference) => {
                visit(reference.uuid());
            }
            PresetParameterControl::Animation(animation) => animation.visit_uuids(visit),
            _ => {}
        }
    }

    fn visit_references_mut(&mut self, visit: &mut dyn FnMut(&mut NodeReference)) {
        visit_value_reference_mut(&mut self.value, visit);
        match &mut self.control {
            PresetParameterControl::Proxy(reference) | PresetParameterControl::Binding(reference) => visit(reference),
            PresetParameterControl::Animation(animation) => animation.visit_references_mut(visit),
            _ => {}
        }
    }

    fn remap(&mut self, uuids: &HashMap<NodeUuid, NodeUuid>) {
        visit_value_reference_mut(&mut self.value, &mut |reference| remap_reference(reference, uuids));
        match &mut self.control {
            PresetParameterControl::Proxy(reference) | PresetParameterControl::Binding(reference) => {
                remap_reference(reference, uuids);
            }
            PresetParameterControl::Animation(animation) => animation.remap(uuids),
            _ => {}
        }
    }

    pub(super) fn equivalent(&self, other: &Self) -> bool {
        if self.value != other.value || self.enabled != other.enabled {
            return false;
        }
        match (&self.control, &other.control) {
            (PresetParameterControl::Animation(left), PresetParameterControl::Animation(right)) => {
                left.equivalent(right)
            }
            (left, right) => left == right,
        }
    }
}

/// Authored configuration of a Golden parameter controller.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresetParameterControl {
    /// Use the manually authored value.
    Manual,
    /// Read a lexical context value.
    ContextLink {
        /// Symbol resolved in the parameter's context.
        symbol: String,
        /// Optional projection from that symbol.
        projection: Option<ParamValueProjection>,
    },
    /// Expand a text template.
    TemplateText(String),
    /// Evaluate an authored expression.
    Expression(String),
    /// Read a referenced parameter.
    Proxy(NodeReference),
    /// Bind to a referenced parameter.
    Binding(NodeReference),
    /// Run a curve, oscillator or gradient with authored settings.
    Animation(Box<PresetAnimationNode>),
}

impl PresetParameterControl {
    /// Constructs Golden's diagnostic-free controller mode and inline settings.
    /// Structural settings such as the expression source are carried separately by Self.
    pub fn control_state(&self) -> ParameterControlState {
        let (mode, spec) = match self {
            Self::Manual => (ParameterControlMode::Manual, ParameterControlSpec::Manual),
            Self::ContextLink { symbol, projection } => (
                ParameterControlMode::ContextLink,
                ParameterControlSpec::ContextLink {
                    symbol: symbol.clone(),
                    projection: *projection,
                },
            ),
            Self::TemplateText(template) => (
                ParameterControlMode::TemplateText,
                ParameterControlSpec::TemplateText {
                    template: template.clone(),
                },
            ),
            Self::Expression(_) => (ParameterControlMode::Expression, ParameterControlSpec::Expression),
            Self::Proxy(_) => (ParameterControlMode::Proxy, ParameterControlSpec::Proxy),
            Self::Binding(_) => (ParameterControlMode::Binding, ParameterControlSpec::Binding),
            Self::Animation(_) => (ParameterControlMode::Animation, ParameterControlSpec::Animation),
        };
        ParameterControlState::new(mode, spec)
    }
}

/// Captured structure of a built-in animation controller, with typed Golden parameter leaves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetAnimationNode {
    /// Identity of the live setting or structural node at capture.
    pub uuid: NodeUuid,
    /// Golden node type for this setting or animation component.
    pub node_type: String,
    /// Declaration used to match the corresponding live setting.
    pub declaration: DeclId,
    /// Label to use when reconstructing a user-created item.
    pub label: String,
    /// Whether this node is a user-created item within the owning animation.
    pub user_role: UserNodeRole,
    /// Authored enabled state for a disableable node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Typed configuration for a parameter leaf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter: Option<PresetParameterState>,
    /// Ordered settings, curve keys or gradient stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PresetAnimationNode>,
}

impl PresetAnimationNode {
    fn values_are_finite(&self) -> bool {
        self.parameter
            .as_ref()
            .is_none_or(PresetParameterState::values_are_finite)
            && self.children.iter().all(Self::values_are_finite)
    }

    fn visit_uuids(&self, visit: &mut dyn FnMut(NodeUuid)) {
        visit(self.uuid);
        if let Some(parameter) = &self.parameter {
            parameter.visit_uuids(visit);
        }
        for child in &self.children {
            child.visit_uuids(visit);
        }
    }

    fn visit_references_mut(&mut self, visit: &mut dyn FnMut(&mut NodeReference)) {
        if let Some(parameter) = &mut self.parameter {
            parameter.visit_references_mut(visit);
        }
        for child in &mut self.children {
            child.visit_references_mut(visit);
        }
    }

    fn remap(&mut self, uuids: &HashMap<NodeUuid, NodeUuid>) {
        if let Some(uuid) = uuids.get(&self.uuid) {
            self.uuid = *uuid;
        }
        if let Some(parameter) = &mut self.parameter {
            parameter.remap(uuids);
        }
        for child in &mut self.children {
            child.remap(uuids);
        }
    }

    fn equivalent(&self, other: &Self) -> bool {
        self.node_type == other.node_type
            && (self.user_role == UserNodeRole::ItemRoot || self.declaration == other.declaration)
            && self.user_role == other.user_role
            && self.enabled == other.enabled
            && match (&self.parameter, &other.parameter) {
                (Some(left), Some(right)) => left.equivalent(right),
                (None, None) => true,
                _ => false,
            }
            && self.children.len() == other.children.len()
            && self
                .children
                .iter()
                .zip(&other.children)
                .all(|(left, right)| left.equivalent(right))
    }
}

fn visit_value_reference(value: &ParamValue, visit: &mut dyn FnMut(NodeUuid)) {
    if let ParamValue::Reference(reference) = value {
        visit(reference.uuid());
    }
}

fn visit_value_reference_mut(value: &mut ParamValue, visit: &mut dyn FnMut(&mut NodeReference)) {
    if let ParamValue::Reference(reference) = value {
        visit(reference);
    }
}

pub(super) fn remap_reference(reference: &mut NodeReference, uuids: &HashMap<NodeUuid, NodeUuid>) {
    if let Some(uuid) = uuids.get(&reference.uuid()) {
        reference.uuid = *uuid;
        reference.clear_cached_name();
    }
}
