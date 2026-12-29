use crate::{
    node::{
        Node, PARAMETER_ANIMATION_CONTROL_NODE_TYPE, PARAMETER_CONTROL_REFERENCE_DECL_ID,
        PARAMETER_EXPRESSION_SOURCE_DECL_ID,
    },
    parameter::{ParamValue, Parameter, ParameterControlSpec, control_mode_supported_for_value},
};

use super::{
    NodeEnablementPreset, PresetAnimationNode, PresetCapture, PresetContext, PresetDeclaration, PresetParameterControl,
    PresetParameterState, PresetPreparation, PresetPreview, PresetProvider, PresetTarget, PresetTargetDeclaration,
    PresetValue,
};

/// Golden's built-in parameter provider. Aggregate providers can reuse it for parameter targets.
pub struct ParameterPresetProvider;

pub(super) static PARAMETER_PROVIDER: ParameterPresetProvider = ParameterPresetProvider;

pub(crate) fn for_parameter(parameter: &Parameter) -> Option<&'static dyn PresetProvider> {
    eligible(parameter).then_some(&PARAMETER_PROVIDER)
}

fn eligible(parameter: &Parameter) -> bool {
    !parameter.transient_value && !parameter.read_only && !matches!(parameter.value, ParamValue::Trigger())
}

fn parameter_target(parameter: &Parameter) -> PresetTarget {
    PresetTarget {
        node: parameter.node_data().meta.uuid,
        aspect: None,
    }
}

fn authored_enabled(node: &dyn Node) -> Option<bool> {
    let meta = &node.node_data().meta;
    meta.can_be_disabled.then_some(meta.enabled)
}

impl PresetProvider for ParameterPresetProvider {
    fn declare(&self, context: PresetContext<'_>) -> Result<PresetDeclaration, String> {
        let parameter = checked_parameter(context.source())?;
        let default = PresetParameterState {
            value: parameter.default_value.clone(),
            enabled: parameter.node_data().meta.can_be_disabled.then_some(true),
            control: PresetParameterControl::Manual,
        };
        Ok(PresetDeclaration {
            explicit_parameter: true,
            targets: vec![PresetTargetDeclaration {
                target: parameter_target(parameter),
                label: parameter.node_data().meta.label.clone(),
                default: Some(default.into()),
            }],
            ..Default::default()
        })
    }

    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String> {
        let parameter = checked_parameter(context.source())?;
        let destination = capture_parameter(context, parameter)?;
        if !destination.values_are_finite() {
            return Err("cannot capture a parameter with non-finite authored state".into());
        }
        let mut value = PresetValue::from(destination);
        value.clear_runtime_caches();
        Ok(vec![PresetCapture {
            target: parameter_target(parameter),
            value,
        }])
    }

    fn equivalent(&self, _target: &PresetTarget, left: &PresetValue, right: &PresetValue) -> bool {
        match (left, right) {
            (PresetValue::Parameter(left), PresetValue::Parameter(right)) => left.equivalent(right),
            (PresetValue::Value(left), PresetValue::Value(right)) => left == right,
            _ => left.parameter_state().equivalent(&right.parameter_state()),
        }
    }

    fn prepare(
        &self,
        context: PresetContext<'_>,
        resolved: &PresetCapture,
    ) -> Result<Option<PresetPreparation>, String> {
        let Some(node) = context.resolve(resolved.target.node).and_then(|id| context.node(id)) else {
            return Ok(None);
        };
        if resolved.target.is_node_enablement() {
            return NodeEnablementPreset::prepare(context.source(), resolved);
        }
        let parameter = checked_parameter(node)?;
        if parameter_target(parameter) != resolved.target {
            return Err("a parameter destination must identify the parameter itself".into());
        }
        let state = prepare_parameter_destination(parameter, resolved.value.parameter_state())?;
        Ok(Some(PresetPreparation::Parameter {
            node: parameter.id(),
            state,
        }))
    }

    fn preview(&self, _context: PresetContext<'_>, resolved: &PresetCapture) -> PresetPreview {
        let summary = match &resolved.value {
            PresetValue::Value(_) => None,
            PresetValue::Parameter(state) => match &state.control {
                PresetParameterControl::Manual => None,
                PresetParameterControl::ContextLink { symbol, .. } => Some(format!("Context link to {symbol}")),
                PresetParameterControl::TemplateText(_) => Some("Text template".into()),
                PresetParameterControl::Expression(_) => Some("Expression".into()),
                PresetParameterControl::Proxy(_) => Some("Parameter reference".into()),
                PresetParameterControl::Binding(_) => Some("Parameter binding".into()),
                PresetParameterControl::Animation(_) => Some("Animation".into()),
            },
        };
        PresetPreview {
            value: Some(resolved.value.value().clone()),
            summary,
        }
    }
}

fn checked_parameter(node: &dyn Node) -> Result<&Parameter, String> {
    node.as_any()
        .downcast_ref::<Parameter>()
        .filter(|parameter| eligible(parameter))
        .ok_or_else(|| format!("'{}' is not an eligible preset parameter", node.node_data().meta.label))
}

pub(super) fn prepare_parameter_destination(
    parameter: &Parameter,
    mut state: PresetParameterState,
) -> Result<PresetParameterState, String> {
    if !eligible(parameter)
        || !state.values_are_finite()
        || std::mem::discriminant(&state.value) != std::mem::discriminant(&parameter.value)
    {
        return Err("stored parameter value is incompatible with its target".into());
    }
    if state.enabled.is_some() && !parameter.node_data().meta.can_be_disabled {
        return Err("the destination parameter does not support enablement".into());
    }
    let mode = state.control.control_state().mode;
    if (state.control != PresetParameterControl::Manual && !parameter.control_modes_enabled)
        || !control_mode_supported_for_value(mode, &parameter.value)
    {
        return Err("the destination parameter does not support its stored controller mode".into());
    }
    state.value = parameter.engine_prepare_param_value(state.value)?;
    Ok(state)
}

fn capture_parameter(context: PresetContext<'_>, parameter: &Parameter) -> Result<PresetParameterState, String> {
    let control = match &parameter.control.spec {
        ParameterControlSpec::Manual => PresetParameterControl::Manual,
        ParameterControlSpec::ContextLink { symbol, projection } => PresetParameterControl::ContextLink {
            symbol: symbol.clone(),
            projection: *projection,
        },
        ParameterControlSpec::TemplateText { template } => PresetParameterControl::TemplateText(template.clone()),
        ParameterControlSpec::Expression => {
            let ParamValue::Str(source) = control_value(context, parameter, PARAMETER_EXPRESSION_SOURCE_DECL_ID)?
            else {
                return Err("expression source must be a String parameter".into());
            };
            PresetParameterControl::Expression(source.clone())
        }
        ParameterControlSpec::Proxy | ParameterControlSpec::Binding => {
            let ParamValue::Reference(source) = control_value(context, parameter, PARAMETER_CONTROL_REFERENCE_DECL_ID)?
            else {
                return Err("controller source must be a Reference parameter".into());
            };
            if parameter.control.spec == ParameterControlSpec::Proxy {
                PresetParameterControl::Proxy(source.clone())
            } else {
                PresetParameterControl::Binding(source.clone())
            }
        }
        ParameterControlSpec::Animation => {
            let animation = context
                .children(parameter.id())
                .find(|child| child.get_type() == PARAMETER_ANIMATION_CONTROL_NODE_TYPE)
                .ok_or("animation controller settings are missing")?;
            let captured =
                capture_animation_node(context, animation)?.ok_or("animation controller settings are unavailable")?;
            PresetParameterControl::Animation(Box::new(captured))
        }
    };
    if control.control_state().mode != parameter.control.mode {
        return Err("the parameter has inconsistent authored controller settings".into());
    }
    Ok(PresetParameterState {
        value: parameter.value.clone(),
        enabled: authored_enabled(parameter),
        control,
    })
}

fn control_value<'a>(
    context: PresetContext<'a>,
    parameter: &Parameter,
    declaration: &str,
) -> Result<&'a ParamValue, String> {
    context
        .children(parameter.id())
        .find(|child| child.node_data().meta.decl_id.0 == declaration)
        .and_then(|node| node.as_any().downcast_ref::<Parameter>())
        .map(|child| &child.value)
        .ok_or_else(|| format!("missing controller setting '{declaration}'"))
}

fn capture_animation_node(context: PresetContext<'_>, node: &dyn Node) -> Result<Option<PresetAnimationNode>, String> {
    let data = node.node_data();
    let (parameter, children) = if let Some(parameter) = node.as_any().downcast_ref::<Parameter>() {
        if !eligible(parameter) {
            return Ok(None);
        }
        (Some(capture_parameter(context, parameter)?), Vec::new())
    } else {
        let mut children = Vec::new();
        for child in context.children(data.id) {
            if let Some(child) = capture_animation_node(context, child)? {
                children.push(child);
            }
        }
        (None, children)
    };
    Ok(Some(PresetAnimationNode {
        uuid: data.meta.uuid,
        node_type: node.get_type().to_string(),
        declaration: data.meta.decl_id.clone(),
        label: data.meta.label.clone(),
        user_role: data.user_role,
        enabled: authored_enabled(node),
        parameter,
        children,
    }))
}
