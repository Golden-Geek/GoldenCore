//! Preset participation for ordinary nodes with authored settings.

use crate::{
    edit::Edit,
    node::{Node, NodeMetaPatch},
    parameter::{ParamValue, Parameter},
};

use super::{
    PRESET_MANAGER_TYPE, ParameterPresetProvider, PresetCapture, PresetContext, PresetDeclaration, PresetPreparation,
    PresetPreview, PresetProvider, PresetTarget, PresetTargetDeclaration, PresetValue, parameter::for_parameter,
};

struct AuthoredSettings;
static PROVIDER: AuthoredSettings = AuthoredSettings;

pub(super) fn provider(context: PresetContext<'_>) -> Option<&'static dyn PresetProvider> {
    let source = context.source();
    (source.node_data().parent.is_some() && slots(context).next().is_some()).then_some(&PROVIDER)
}

fn visible(node: &dyn Node) -> bool {
    node.get_type() != PRESET_MANAGER_TYPE && node.node_data().meta.presentation.show_in_inspector_content
}

#[derive(Clone, Copy)]
enum Slot<'a> {
    Parameter(&'a Parameter),
    Enabled(&'a dyn Node),
}

impl<'a> Slot<'a> {
    fn for_node(node: &'a dyn Node) -> Option<Self> {
        if let Some(parameter) = node.as_any().downcast_ref::<Parameter>() {
            return for_parameter(parameter).map(|_| Self::Parameter(parameter));
        }
        node.node_data().meta.can_be_disabled.then_some(Self::Enabled(node))
    }

    fn node(self) -> &'a dyn Node {
        match self {
            Self::Parameter(parameter) => parameter,
            Self::Enabled(node) => node,
        }
    }

    fn target(self) -> PresetTarget {
        let node = self.node().node_data().meta.uuid;
        match self {
            Self::Parameter(_) => PresetTarget { node, aspect: None },
            Self::Enabled(_) => PresetTarget::node_enablement(node),
        }
    }

    fn source(self, context: PresetContext<'a>) -> Result<PresetContext<'a>, String> {
        context
            .for_source(self.node().id())
            .ok_or_else(|| "preset parameter source is unavailable".into())
    }
}

fn slots(context: PresetContext<'_>) -> impl Iterator<Item = Slot<'_>> {
    let source = context.source();
    let mut pending = vec![source];
    std::iter::from_fn(move || {
        while let Some(node) = pending.pop() {
            if node.id() != source.id() && !visible(node) {
                continue;
            }
            if !node.as_any().is::<Parameter>() {
                let offset = pending.len();
                pending.extend(context.children(node.id()));
                pending[offset..].reverse();
            }
            if let Some(slot) = Slot::for_node(node) {
                return Some(slot);
            }
        }
        None
    })
}

fn target_slot<'a>(context: PresetContext<'a>, node: &'a dyn Node, target: &PresetTarget) -> Option<Slot<'a>> {
    let slot = Slot::for_node(node)?;
    if slot.target() != *target {
        return None;
    }
    let source = context.source().id();
    let mut current = node;
    while current.id() != source {
        if !visible(current) {
            return None;
        }
        current = context.node(current.node_data().parent?)?;
        if current.as_any().is::<Parameter>() {
            return None;
        }
    }
    Some(slot)
}

fn stored_slot(context: PresetContext<'_>, target: &PresetTarget) -> bool {
    match context.resolve(target.node).and_then(|id| context.node(id)) {
        Some(node) => target_slot(context, node, target).is_some(),
        // Keep deleted targets available for Golden's missing-target reporting and Undo.
        None => target.aspect.is_none() || target.is_node_enablement(),
    }
}

fn slot_label(context: PresetContext<'_>, slot: Slot<'_>) -> String {
    let source = context.source().id();
    let mut current = slot.node();
    let mut path = Vec::new();
    if matches!(slot, Slot::Enabled(_)) {
        path.push("Enabled");
    }
    while current.id() != source {
        path.push(current.node_data().meta.label.as_str());
        let Some(parent) = current.node_data().parent.and_then(|id| context.node(id)) else {
            break;
        };
        current = parent;
    }
    path.reverse();
    path.join(" / ")
}

impl PresetProvider for AuthoredSettings {
    fn declare(&self, context: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        let mut declaration = PresetDeclaration::default();
        for slot in slots(context) {
            let label = slot_label(context, slot);
            match slot {
                Slot::Parameter(_) => {
                    let mut targets = ParameterPresetProvider.declare(slot.source(context)?)?.targets;
                    targets[0].label = label;
                    declaration.targets.extend(targets);
                }
                Slot::Enabled(_) => declaration.targets.push(PresetTargetDeclaration {
                    target: slot.target(),
                    label,
                    default: None,
                }),
            }
        }
        Ok(declaration)
    }

    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        let mut values = Vec::new();
        for slot in slots(context) {
            match slot {
                Slot::Parameter(_) => values.extend(ParameterPresetProvider.capture(slot.source(context)?)?),
                Slot::Enabled(node) => values.push(PresetCapture {
                    target: slot.target(),
                    value: ParamValue::Bool(node.node_data().meta.enabled).into(),
                }),
            }
        }
        Ok(values)
    }

    fn equivalent(&self, target: &PresetTarget, left: &PresetValue, right: &PresetValue) -> bool {
        ParameterPresetProvider.equivalent(target, left, right)
    }

    fn resolve(
        &self,
        context: PresetContext<'_>,
        captured: &[PresetCapture],
        emit: &mut dyn FnMut(&PresetTarget, &PresetCapture) -> Result<(), String>,
    ) -> Result<(), String> {
        for capture in captured.iter().filter(|capture| stored_slot(context, &capture.target)) {
            emit(&capture.target, capture)?;
        }
        Ok(())
    }

    fn resolve_exclusions(
        &self,
        context: PresetContext<'_>,
        excluded: &[PresetTarget],
        emit: &mut dyn FnMut(&PresetTarget, &PresetTarget) -> Result<(), String>,
    ) -> Result<(), String> {
        for target in excluded.iter().filter(|target| stored_slot(context, target)) {
            emit(target, target)?;
        }
        Ok(())
    }

    fn prepare(
        &self,
        context: PresetContext<'_>,
        resolved: &PresetCapture,
    ) -> Result<Option<PresetPreparation>, String> {
        let Some(node) = context.resolve(resolved.target.node).and_then(|id| context.node(id)) else {
            return Ok(None);
        };
        match target_slot(context, node, &resolved.target) {
            Some(Slot::Parameter(_)) => ParameterPresetProvider.prepare(context, resolved),
            Some(Slot::Enabled(node)) => {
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
            None => Ok(None),
        }
    }

    fn preview(&self, context: PresetContext<'_>, resolved: &PresetCapture) -> PresetPreview {
        ParameterPresetProvider.preview(context, resolved)
    }
}
