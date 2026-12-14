use std::time::Duration;

use crate::{
    engine::Engine,
    node::{Node, NodeId, NodeUuid, PARAMETER_ANIMATION_CURVE_NODE_TYPE},
    parameter::{ParamValue, Parameter},
};

use super::tree::{PresetBranch, child_by_decl};

/// Authored group or preset transition settings resolved independently by field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPresetTransition {
    /// Duration chosen at the closest explicit override or at the group.
    pub duration: Duration,
    /// Group or preset that defines the duration.
    pub duration_origin: NodeUuid,
    /// Enabled normalized Curve node. None uses smoothstep.
    pub curve: Option<NodeUuid>,
    /// Group or preset that defines the curve choice, including smoothstep.
    pub curve_origin: NodeUuid,
}

impl<T: Node> Engine<T> {
    /// Reads inherited transition settings without sampling the curve or changing the graph.
    pub fn resolve_preset_transition(&self, preset: NodeId) -> Result<ResolvedPresetTransition, String> {
        let branch = PresetBranch::read(self, preset)?;
        let group = self.nodes.get(branch.group).expect("validated preset group");
        let group_folder = child_by_decl(self, branch.group, "transition")
            .filter(|node| node.get_type() == "folder")
            .ok_or("preset group transition settings are missing")?;
        let mut duration = None;
        let mut curve = None;
        for level in branch.levels.iter().rev() {
            let folder = self
                .node_id_by_uuid(level.preset)
                .and_then(|id| child_by_decl(self, id, "transition"))
                .filter(|node| node.get_type() == "folder");
            let Some(folder) = folder else { continue };
            if duration.is_none() && enabled_choice(self, folder.id(), "duration", "override_duration") {
                duration = Some((folder.id(), level.preset));
            }
            if curve.is_none() && enabled_choice(self, folder.id(), "curve", "override_curve") {
                curve = Some((folder.id(), level.preset));
            }
            if duration.is_some() && curve.is_some() {
                break;
            }
        }

        let group_default = (group_folder.id(), group.node_data().meta.uuid);
        let (duration_folder, duration_origin) = duration.unwrap_or(group_default);
        let (curve_folder, curve_origin) = curve.unwrap_or(group_default);
        let Some(ParamValue::Float(seconds)) = authored(self, duration_folder, "duration") else {
            return Err("preset transition duration is missing or is not a Float parameter".into());
        };
        let duration = Duration::try_from_secs_f64(*seconds)
            .map_err(|_| "preset transition duration is outside the supported clock range")?;
        let curve_node = curve_setting(self, curve_folder)
            .filter(|node| node.get_type() == PARAMETER_ANIMATION_CURVE_NODE_TYPE)
            .ok_or("preset transition Curve node is missing")?;
        let meta = &curve_node.node_data().meta;
        Ok(ResolvedPresetTransition {
            duration,
            duration_origin,
            curve: meta.enabled.then_some(meta.uuid),
            curve_origin,
        })
    }
}

fn enabled_choice<T: Node>(engine: &Engine<T>, parent: NodeId, declaration: &str, legacy: &str) -> bool {
    let setting = if declaration == "curve" {
        curve_setting(engine, parent)
    } else {
        child_by_decl(engine, parent, declaration)
    };
    let Some(node) = setting else {
        return false;
    };
    let meta = &node.node_data().meta;
    if matches!(authored(engine, parent, legacy), Some(ParamValue::Bool(true))) {
        return true;
    }
    if declaration == "curve" && authored(engine, parent, legacy).is_some() {
        return false;
    }
    meta.can_be_disabled && meta.enabled
}

fn curve_setting<T: Node>(engine: &Engine<T>, parent: NodeId) -> Option<&T> {
    child_by_decl(engine, parent, "interpolation_curve").or_else(|| child_by_decl(engine, parent, "curve"))
}

fn authored<'a, T: Node>(engine: &'a Engine<T>, parent: NodeId, declaration: &str) -> Option<&'a ParamValue> {
    let node = child_by_decl(engine, parent, declaration)?;
    Some(&node.as_any().downcast_ref::<Parameter>()?.value)
}
