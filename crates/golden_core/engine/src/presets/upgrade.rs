//! Upgrade projects authored before preset load controls and stored value nodes.
use crate::{
    edit::{Edit, NodeTree},
    engine::Engine,
    node::{
        CurveEasing, CurveHandle, CurveKeyNode, CurveNode, DeclId, Node, NodeMetaPatch, curve::CurveRangeConstraint,
    },
    parameter::{ParamValue, Parameter},
};

use super::{
    PRESET_GROUP_TYPE, PRESET_MEMBER_TYPE, PRESET_TYPE,
    model::load_triggers,
    options::{
        OVERRIDES, RECALL_MODE, add_tree, leaf, load_mode_options, member_load_default, missing_group_option_edits,
        override_rows, set_param, settings_folder,
    },
    stored_parameters,
    tree::child_by_decl,
};

pub(crate) fn upgrade_loaded_presets<T: Node>(engine: &mut Engine<T>) -> Result<(), String> {
    let mut edits = Vec::new();
    for (id, node) in engine.nodes.iter() {
        if node.get_type() == PRESET_MEMBER_TYPE {
            if let Some(mode) = leaf(engine, id, RECALL_MODE) {
                upgrade_load_mode(&mut edits, mode, false, member_load_default(engine, node));
            }
            edits.extend(missing_group_option_edits(engine, node));
            continue;
        }
        let preset = node.get_type() == PRESET_TYPE;
        if !preset && node.get_type() != PRESET_GROUP_TYPE {
            continue;
        }
        let permissions = &node.node_data().meta.user_permissions;
        if !permissions.can_edit_color {
            let mut permissions = permissions.clone();
            permissions.can_edit_color = true;
            edits.push(Edit::PatchMeta {
                node: id,
                patch: NodeMetaPatch {
                    user_permissions: Some(permissions),
                    ..Default::default()
                },
            });
        }
        if preset {
            for trigger in load_triggers() {
                if child_by_decl(engine, id, &trigger.node.node_data().meta.decl_id.0).is_none() {
                    edits.push(add_tree(engine, id, trigger));
                }
            }
            let editor_edits =
                super::states(node).map_or_else(Vec::new, |states| stored_parameters::edits(engine, id, states));
            if let Some(root) = child_by_decl(engine, id, OVERRIDES) {
                if root.node_data().meta.label == "Member Overrides" {
                    edits.push(Edit::PatchMeta {
                        node: root.id(),
                        patch: NodeMetaPatch {
                            label: Some("Members".into()),
                            ..Default::default()
                        },
                    });
                }
                for (member, row) in override_rows(engine, id) {
                    if let Some(mode) = leaf(engine, row, RECALL_MODE) {
                        let default = engine
                            .node_id_by_uuid(member)
                            .and_then(|id| engine.nodes.get(id))
                            .map_or("interpolate", |member| member_load_default(engine, member));
                        upgrade_load_mode(&mut edits, mode, true, default);
                    }
                    if let Some(row) = engine.nodes.get(row)
                        && row.node_data().meta.label == "Member Override"
                        && let Some(source) = engine.node_id_by_uuid(member).and_then(|id| engine.nodes.get(id))
                    {
                        edits.push(Edit::PatchMeta {
                            node: row.id(),
                            patch: NodeMetaPatch {
                                label: Some(source.node_data().meta.label.clone()),
                                ..Default::default()
                            },
                        });
                    }
                }
            } else if !editor_edits.iter().any(|edit| {
                matches!(edit, Edit::AddNodeTree { tree, parent, .. }
                if *parent == id && tree.node.node_data().meta.decl_id.0 == OVERRIDES)
            }) {
                edits.push(add_tree(engine, id, settings_folder("Members", OVERRIDES)));
            }
            edits.extend(editor_edits);
        }
        let Some(transition) = child_by_decl(engine, id, "transition").map(Node::id) else {
            continue;
        };
        if let Some(flag) = leaf(engine, transition, "override_duration") {
            if let Some(duration) = leaf(engine, transition, "duration") {
                edits.push(Edit::PatchMeta {
                    node: duration.id(),
                    patch: NodeMetaPatch {
                        can_be_disabled: Some(true),
                        enabled: Some(flag.value == ParamValue::Bool(true)),
                        ..Default::default()
                    },
                });
            }
            edits.push(Edit::RemoveNode { node: flag.id() });
        }
        if let Some(curve) = child_by_decl(engine, transition, "curve") {
            let legacy = leaf(engine, transition, "override_curve");
            let explicit_smoothstep =
                legacy.is_some_and(|flag| flag.value == ParamValue::Bool(true)) && !curve.node_data().meta.enabled;
            let disable = legacy.is_some_and(|flag| flag.value == ParamValue::Bool(false));
            let original_name = curve.node_data().meta.label.as_str();
            let label = if explicit_smoothstep {
                Some("Previous Interpolation Curve".into())
            } else if original_name == "Custom Curve" {
                Some("Interpolation Curve".into())
            } else {
                None
            };
            if disable || label.is_some() {
                edits.push(Edit::PatchMeta {
                    node: curve.id(),
                    patch: NodeMetaPatch {
                        label,
                        enabled: disable.then_some(false),
                        ..Default::default()
                    },
                });
            }
            if explicit_smoothstep {
                edits.push(add_tree(engine, transition, smoothstep()));
            }
            if let Some(flag) = legacy {
                edits.push(Edit::RemoveNode { node: flag.id() });
            }
        }
    }
    for edit in edits {
        engine.edits.push(edit);
    }
    engine.apply_project_load_edits().map_err(|error| error.to_string())
}

fn upgrade_load_mode(edits: &mut Vec<Edit>, parameter: &Parameter, inherit: bool, default: &str) {
    if matches!(&parameter.value, ParamValue::Enum(mode)
        if (!inherit && mode == "automatic") || (mode == "interpolate" && default == "start"))
    {
        edits.push(set_param(parameter.id(), ParamValue::Enum(default.into())));
    }
    let options = load_mode_options(inherit);
    if parameter.constraints.enum_options != options {
        let mut constraints = parameter.constraints.clone();
        constraints.enum_options = options;
        edits.push(Edit::SetParamConstraints {
            node: parameter.id(),
            constraints,
        });
    }
}

fn smoothstep() -> NodeTree {
    let range = CurveRangeConstraint::DEFAULT;
    let mut curve = CurveNode::new_with_label("Interpolation Curve")
        .with_authored_keys()
        .with_user_editable_range(false)
        .with_range_constraint(Some(range));
    let meta = &mut curve.node_data_mut().meta;
    meta.decl_id = DeclId("interpolation_curve".into());
    meta.can_be_disabled = true;
    meta.enabled = true;
    NodeTree::new(curve)
        .with_child(NodeTree::new(CurveKeyNode::new_with_values_and_range_and_easing(
            0.0,
            0.0,
            Some(range),
            CurveEasing::Bezier {
                out_handle: CurveHandle::new(1.0 / 3.0, 0.0),
                in_handle: CurveHandle::new(-1.0 / 3.0, 0.0),
            },
        )))
        .with_child(NodeTree::new(CurveKeyNode::new_with_values_and_range(
            1.0,
            1.0,
            Some(range),
        )))
}
