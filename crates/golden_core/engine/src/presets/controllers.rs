use std::collections::{HashMap, HashSet};

use crate::{
    edit::{Edit, NodeTree},
    engine::{Engine, EngineTime},
    node::{
        CurveEasingNode, CurveNode, CurveRangeNode, GRADIENT_NODE_TYPE, GRADIENT_STOP_NODE_TYPE, GradientNode, Node,
        NodeId, NodeUuid, PARAMETER_ANIMATION_CONTROL_NODE_TYPE, PARAMETER_ANIMATION_CURVE_NODE_TYPE,
        PARAMETER_ANIMATION_EASING_KIND_DECL_ID, PARAMETER_ANIMATION_EASING_NODE_TYPE,
        PARAMETER_ANIMATION_EASING_PHASE_MODE_DECL_ID, PARAMETER_ANIMATION_EASING_STEP_MODE_DECL_ID,
        PARAMETER_ANIMATION_KEY_NODE_TYPE, PARAMETER_ANIMATION_RANGE_NODE_TYPE, PARAMETER_CONTROL_REFERENCE_DECL_ID,
        PARAMETER_EXPRESSION_SOURCE_DECL_ID, UserNodeRole,
    },
    parameter::{ParamValue, Parameter, ParameterAnimationControlNode, ParameterEventBehaviour},
    process_ctx::{ExecutionPhase, ProcessCtx},
};

use super::{
    PreparedPresetParameter, PresetAnimationNode, PresetParameterControl, PresetTarget,
    parameter::prepare_parameter_destination, tree::children, value::remap_reference,
};

pub(super) fn prepare_controller_edits<T: Node>(
    engine: &Engine<T>,
    destinations: &[PreparedPresetParameter],
    claims: &HashMap<NodeId, &PresetTarget>,
) -> Result<Vec<Edit>, String> {
    let mut edits = Vec::new();
    let mut installed = HashSet::new();
    for parameter in destinations {
        let parent = parameter.node;
        let control = &parameter.destination.control;
        let control_children: Vec<_> = children(engine, parent)
            .filter(|child| is_controller_child(*child))
            .collect();
        let mut owned: Vec<_> = control_children.iter().map(|child| child.id()).collect();
        while let Some(node) = owned.pop() {
            if claims.contains_key(&node) {
                return Err(format!(
                    "preset target {:?} conflicts with its controller settings",
                    parameter.target
                ));
            }
            owned.extend(children(engine, node).map(Node::id));
        }

        if let PresetParameterControl::Animation(animation) = control {
            let old = control_children
                .iter()
                .find(|child| child.get_type() == PARAMETER_ANIMATION_CONTROL_NODE_TYPE)
                .map(|child| child.id());
            let mut ids = HashMap::new();
            let mut identity = |captured: NodeUuid, generated: NodeUuid| {
                if captured.is_nil() || ids.contains_key(&captured) {
                    return Err("animation capture contains missing or duplicate identities".to_owned());
                }
                let can_reuse = engine
                    .node_id_by_uuid(captured)
                    .is_none_or(|live| old.is_some_and(|root| live == root || engine.is_descendant_of(live, root)));
                let uuid = if can_reuse && installed.insert(captured) {
                    captured
                } else {
                    installed.insert(generated);
                    generated
                };
                ids.insert(captured, uuid);
                Ok(uuid)
            };
            let mut tree = animation_tree::<T>(animation, &mut identity)?;
            remap_tree(&mut tree, &ids);
            if let Some(node) = old {
                edits.push(Edit::RemoveNode { node });
            }
            edits.push(Edit::AddNodeTree {
                parent,
                tree,
                prev_sibling: None,
            });
        } else if let Some(setting) = control_setting::<T>(control)? {
            let declaration = &setting.node_data().meta.decl_id;
            if let Some(existing) = control_children
                .iter()
                .find(|child| child.node_data().meta.decl_id == *declaration)
            {
                engine
                    .check_parameter_edit(existing.id(), setting.value.clone())
                    .map_err(|error| error.to_string())?;
                edits.push(Edit::SetParam {
                    node: existing.id(),
                    value: setting.value,
                    behaviour: ParameterEventBehaviour::Append,
                });
            } else {
                edits.push(Edit::AddNode {
                    parent,
                    node: Box::new(setting),
                    prev_sibling: None,
                });
            }
        }
    }
    Ok(edits)
}

fn is_controller_child(node: &dyn Node) -> bool {
    node.get_type() == PARAMETER_ANIMATION_CONTROL_NODE_TYPE
        || matches!(
            node.node_data().meta.decl_id.0.as_str(),
            PARAMETER_CONTROL_REFERENCE_DECL_ID | PARAMETER_EXPRESSION_SOURCE_DECL_ID
        )
}

fn control_setting<T: Node>(control: &PresetParameterControl) -> Result<Option<Parameter>, String> {
    Ok(match control {
        PresetParameterControl::Expression(expression) => {
            crate::engine::validate_authored_expression(expression)?;
            Some(Engine::<T>::make_expression_source_parameter(expression.clone()))
        }
        PresetParameterControl::Binding(reference) | PresetParameterControl::Proxy(reference) => {
            let mut setting = Engine::<T>::make_control_reference_parameter();
            setting.value = ParamValue::Reference(reference.clone());
            Some(setting)
        }
        _ => None,
    })
}

fn animation_tree<T: Node>(
    captured: &PresetAnimationNode,
    identity: &mut impl FnMut(NodeUuid, NodeUuid) -> Result<NodeUuid, String>,
) -> Result<NodeTree, String> {
    let node = ParameterAnimationControlNode::new(&captured.label);
    captured_tree::<T>(captured, Box::new(node), identity)
}

fn captured_tree<T: Node>(
    captured: &PresetAnimationNode,
    node: Box<dyn Node>,
    identity: &mut impl FnMut(NodeUuid, NodeUuid) -> Result<NodeUuid, String>,
) -> Result<NodeTree, String> {
    if node.get_type() != captured.node_type {
        return Err(format!(
            "invalid type for preset animation setting '{}'",
            captured.label
        ));
    }
    let mut tree = NodeTree::boxed(node);
    let data = tree.node.node_data_mut();
    data.meta.uuid = identity(captured.uuid, data.meta.uuid)?;
    data.meta.label = captured.label.clone();
    data.meta.decl_id = captured.declaration.clone();
    tree.user_role = captured.user_role;
    if let Some(state) = &captured.parameter {
        let parameter = tree
            .node
            .as_any_mut()
            .downcast_mut::<Parameter>()
            .filter(|_| captured.children.is_empty())
            .ok_or("invalid parameter leaf in captured animation")?;
        let state = prepare_parameter_destination(parameter, state.clone())?;
        parameter.value = state.value;
        parameter.control = state.control.control_state();
        set_enabled(parameter, state.enabled)?;
        if let Some(setting) = control_setting::<T>(&state.control)? {
            tree.push_child(NodeTree::new(setting));
        }
        if let PresetParameterControl::Animation(animation) = state.control {
            tree.push_child(animation_tree::<T>(&animation, identity)?);
        }
        return Ok(tree);
    }
    if tree.node.as_any().is::<Parameter>() {
        return Err("captured animation parameter is missing its value".into());
    }
    set_enabled(tree.node.as_mut(), captured.enabled)?;
    let mut defaults = declared_settings(captured, tree.node.as_mut())?;
    for child in &captured.children {
        let declaration = &child.declaration.0;
        let node: Box<dyn Node> = match (captured.node_type.as_str(), child.node_type.as_str(), child.user_role) {
            (PARAMETER_ANIMATION_CONTROL_NODE_TYPE, PARAMETER_ANIMATION_CURVE_NODE_TYPE, UserNodeRole::Regular) => {
                Box::new(CurveNode::new_with_label(&child.label).with_authored_keys())
            }
            (PARAMETER_ANIMATION_CONTROL_NODE_TYPE, GRADIENT_NODE_TYPE, UserNodeRole::Regular) => {
                Box::new(GradientNode::new_with_label(&child.label).with_authored_stops())
            }
            (PARAMETER_ANIMATION_CURVE_NODE_TYPE, PARAMETER_ANIMATION_RANGE_NODE_TYPE, UserNodeRole::Regular) => {
                Box::new(CurveRangeNode::new(None, false))
            }
            (PARAMETER_ANIMATION_CURVE_NODE_TYPE, PARAMETER_ANIMATION_KEY_NODE_TYPE, UserNodeRole::ItemRoot)
            | (GRADIENT_NODE_TYPE, GRADIENT_STOP_NODE_TYPE, UserNodeRole::ItemRoot) => tree
                .node
                .create_user_item(&child.node_type)
                .ok_or("invalid captured animation item")?,
            (PARAMETER_ANIMATION_CONTROL_NODE_TYPE, _, UserNodeRole::Regular) => Box::new(
                ParameterAnimationControlNode::default_setting(declaration)
                    .ok_or_else(|| format!("unknown animation setting '{declaration}'"))?,
            ),
            (_, _, UserNodeRole::Regular) => defaults
                .remove(declaration)
                .ok_or_else(|| format!("unknown animation setting '{declaration}'"))?,
            _ => return Err(format!("invalid role for animation setting '{declaration}'")),
        };
        tree.push_child(captured_tree::<T>(child, node, identity)?);
    }
    Ok(tree)
}

fn declared_settings(
    captured: &PresetAnimationNode,
    node: &mut dyn Node,
) -> Result<HashMap<String, Box<dyn Node>>, String> {
    let mut ctx = ProcessCtx::new(
        ExecutionPhase::EngineTick,
        EngineTime {
            tick: 0,
            micro: 0,
            seq: 0,
        },
    );
    match captured.node_type.as_str() {
        PARAMETER_ANIMATION_EASING_NODE_TYPE => {
            let variant = |id| {
                captured
                    .children
                    .iter()
                    .find(|setting| setting.declaration.0 == id)
                    .and_then(|setting| match &setting.parameter.as_ref()?.value {
                        ParamValue::Enum(value) => Some(value.as_str()),
                        _ => None,
                    })
            };
            let kind =
                variant(PARAMETER_ANIMATION_EASING_KIND_DECL_ID).ok_or("captured curve easing is missing its kind")?;
            let easing = node
                .as_any_mut()
                .downcast_mut::<CurveEasingNode>()
                .expect("Golden easing factory");
            easing.seed_declared_choices(
                kind,
                variant(PARAMETER_ANIMATION_EASING_STEP_MODE_DECL_ID),
                variant(PARAMETER_ANIMATION_EASING_PHASE_MODE_DECL_ID),
            );
            node.engine_on_attached(&mut ctx);
        }
        PARAMETER_ANIMATION_KEY_NODE_TYPE | PARAMETER_ANIMATION_RANGE_NODE_TYPE | GRADIENT_STOP_NODE_TYPE => {
            node.engine_on_attached(&mut ctx);
        }
        _ => {}
    }
    let mut settings = HashMap::new();
    for request in ctx.edits.drain() {
        let Edit::AddNode { node, .. } = request.edit else {
            return Err("unsupported edit in animation setting declaration".into());
        };
        settings.insert(node.node_data().meta.decl_id.0.clone(), node);
    }
    Ok(settings)
}

fn set_enabled(node: &mut dyn Node, enabled: Option<bool>) -> Result<(), String> {
    if let Some(enabled) = enabled {
        let meta = &mut node.node_data_mut().meta;
        if !meta.can_be_disabled {
            return Err(format!(
                "animation setting '{}' does not support enablement",
                meta.label
            ));
        }
        meta.enabled = enabled;
    }
    Ok(())
}

fn remap_tree(tree: &mut NodeTree, ids: &HashMap<NodeUuid, NodeUuid>) {
    tree.node.engine_visit_references_mut(&mut |reference| {
        if ids.get(&reference.uuid()).is_some_and(|id| *id != reference.uuid()) {
            remap_reference(reference, ids);
        }
    });
    for child in &mut tree.children {
        remap_tree(child, ids);
    }
}
