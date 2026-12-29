use crate::{
    edit::Edit,
    node::{Node, NodeMetaPatch},
    parameter::ParamValue,
};

use super::{PresetCapture, PresetPreparation, PresetTarget, PresetTargetDeclaration};

/// Built-in Enabled slot for ordinary nodes. Specialized providers can include it
/// alongside their own slots.
pub struct NodeEnablementPreset;

impl NodeEnablementPreset {
    fn target(node: &dyn Node) -> Option<PresetTarget> {
        let meta = &node.node_data().meta;
        meta.can_be_disabled.then(|| PresetTarget::node_enablement(meta.uuid))
    }

    /// Declares the slot when the node supports enablement.
    pub fn declare(node: &dyn Node, label: impl Into<String>) -> Option<PresetTargetDeclaration> {
        Some(PresetTargetDeclaration {
            target: Self::target(node)?,
            label: label.into(),
            default: None,
        })
    }

    /// Reads the node's authored Enabled flag.
    pub fn capture(node: &dyn Node) -> Option<PresetCapture> {
        Some(PresetCapture {
            target: Self::target(node)?,
            value: ParamValue::Bool(node.node_data().meta.enabled).into(),
        })
    }

    /// Prepares an Enabled edit if the destination belongs to this node.
    pub fn prepare(node: &dyn Node, resolved: &PresetCapture) -> Result<Option<PresetPreparation>, String> {
        if Self::target(node).as_ref() != Some(&resolved.target) {
            return Ok(None);
        }
        let ParamValue::Bool(enabled) = resolved.value.value() else {
            return Err("node enablement must be a Boolean".into());
        };
        let authored = (node.node_data().meta.enabled != *enabled)
            .then(|| Edit::PatchMeta {
                node: node.id(),
                patch: NodeMetaPatch {
                    enabled: Some(*enabled),
                    ..Default::default()
                },
            })
            .into_iter()
            .collect();
        Ok(Some(PresetPreparation::Actions {
            authored,
            timed: Vec::new(),
        }))
    }

    pub(super) fn value(node: &dyn Node, target: &PresetTarget) -> Option<ParamValue> {
        (Self::target(node).as_ref() == Some(target)).then(|| ParamValue::Bool(node.node_data().meta.enabled))
    }
}
