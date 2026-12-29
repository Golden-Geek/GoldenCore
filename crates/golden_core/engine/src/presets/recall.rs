use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use crate::{
    edit::Edit,
    engine::Engine,
    node::{Curve, Node, NodeId, NodeUuid, PARAMETER_ANIMATION_CONTROL_NODE_TYPE, curve_from_snapshot},
    parameter::{ParamValue, Parameter, compatibility_for_binding_values, compatibility_for_values},
};

use super::{
    PresetAction, PresetOrigin, PresetParameterControl, PresetParameterState, PresetPreparation,
    PresetRecallTransition, PresetStateKey, PresetTarget, PresetUnresolvedReason, ResolvedPresetTarget,
    ResolvedPresetTransition,
    actions::order_actions,
    controllers::prepare_controller_edits,
    options::{BranchOverrides, RECALL_MODE, RECALL_PERCENTAGE, provider_values},
    parameter::prepare_parameter_destination,
    tree::{PresetBranch, in_preset_tree, member_provider},
};

/// Whether to recall directly or use the selected preset's inherited duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetRecallMode {
    /// Apply the destination at once.
    Immediate,
    /// Use the preset's inherited or overridden transition duration.
    Timed,
}

/// Selection applied to the resolved winners of a preset.
#[derive(Clone, Copy, Debug, Default)]
pub enum PresetRecallScope<'a> {
    /// All resolved targets.
    #[default]
    All,
    /// Targets whose winning state was supplied by this membership.
    Member(NodeUuid),
    /// Winning destinations originating in one captured slot of a membership.
    Slot(&'a PresetStateKey),
    /// Specific resolved addresses, including provider-defined aspects.
    Targets(&'a [PresetTarget]),
}

/// Scheduling choice for a prepared ordinary parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PresetRecallTiming {
    /// Expose the destination when recall starts.
    Start,
    /// Blend continuously with the selected easing.
    Interpolate,
    /// Expose the destination when elapsed time reaches this fraction.
    At(f64),
    /// Expose the destination at completion.
    End,
}

/// An unavailable destination or input encountered during recall preflight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetRecallWarningKind {
    /// The resolved node's persistent identity is currently absent.
    MissingTarget,
    /// The stored slot could not be expanded.
    Unresolved(PresetUnresolvedReason),
    /// A recalled controller refers to a currently unavailable source.
    MissingControllerSource(NodeUuid),
}

/// A recall issue with persistent identities suitable for navigation and recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetRecallWarning {
    /// Resolved address, or captured slot when the provider could not expand it.
    pub target: PresetTarget,
    /// Winning authored source and captured slot.
    pub origin: PresetOrigin,
    /// The unavailable input.
    pub kind: PresetRecallWarningKind,
}

/// One validated destination with a sample of its live starting value.
pub struct PreparedPresetParameter {
    /// Resolved address.
    pub target: PresetTarget,
    /// Winning authored source.
    pub origin: PresetOrigin,
    /// Runtime identity of the validated Parameter.
    pub node: NodeId,
    /// Effective value sampled during preflight.
    pub start: ParamValue,
    /// Authored destination with normalized value, enablement and controller.
    pub destination: PresetParameterState,
    /// When the destination becomes visible to consumers.
    pub timing: PresetRecallTiming,
}

/// Native preflight snapshot. The engine prepares recall again against its current graph
/// when executing, so a previously inspected plan can never apply to a stale destination.
pub struct PreparedPresetRecall {
    /// Persistent preset identity.
    pub preset: NodeUuid,
    /// Resolved duration and curve identities.
    pub transition: ResolvedPresetTransition,
    /// Shared normalized easing curve, if enabled.
    pub curve: Option<Curve>,
    /// Validated ordinary parameter destinations.
    pub parameters: Vec<PreparedPresetParameter>,
    /// Normalized atomic value proposal, including coupled companion changes.
    pub parameter_values: Vec<(NodeId, ParamValue)>,
    /// Provider-owned authored changes.
    pub authored: Vec<Edit>,
    /// Provider actions ordered by schedule and dependencies.
    pub actions: Vec<PresetAction>,
    /// Recoverable unavailable targets and inputs.
    pub warnings: Vec<PresetRecallWarning>,
    pub(super) controller_edits: Vec<Edit>,
    pub(super) targets: HashSet<PresetTarget>,
}

impl<T: Node> Engine<T> {
    /// Resolves, samples and validates a recall on the current authored graph.
    /// Provider action handlers and authored edits stay inert during this read.
    pub fn prepare_preset_recall(
        &self,
        preset: NodeId,
        mode: PresetRecallMode,
        scope: PresetRecallScope<'_>,
    ) -> Result<PreparedPresetRecall, String> {
        self.prepare_preset_recall_with_timing(preset, mode, scope, None)
    }

    pub(super) fn prepare_preset_recall_with_timing(
        &self,
        preset: NodeId,
        mode: PresetRecallMode,
        scope: PresetRecallScope<'_>,
        override_timing: Option<PresetRecallTransition<'_>>,
    ) -> Result<PreparedPresetRecall, String> {
        let branch = PresetBranch::read(self, preset)?;
        let resolution = self.resolve_preset(preset)?;
        let mut transition = self.resolve_preset_transition(preset)?;
        if let Some(timing) = override_timing {
            transition.duration = timing.duration;
            transition.curve = None;
        } else if mode == PresetRecallMode::Immediate {
            transition.duration = Duration::ZERO;
        }
        let curve = if transition.duration.is_zero() {
            None
        } else if let Some(timing) = override_timing {
            timing.curve.cloned()
        } else if let Some(uuid) = transition.curve {
            let node = self
                .node_id_by_uuid(uuid)
                .ok_or("preset transition Curve is unavailable")?;
            Some(
                curve_from_snapshot(&self.build_process_tree_snapshot(), node)
                    .ok_or("preset transition Curve is invalid")?,
            )
        } else {
            None
        };
        let selected_targets = match scope {
            PresetRecallScope::Targets(targets) => targets.iter().collect::<HashSet<_>>(),
            _ => HashSet::new(),
        };
        let includes = |target: &PresetTarget, origin: &PresetOrigin| match scope {
            PresetRecallScope::All => true,
            PresetRecallScope::Member(id) => origin.member == id,
            PresetRecallScope::Slot(slot) => origin.member == slot.member && origin.slot == slot.target,
            PresetRecallScope::Targets(_) => selected_targets.contains(target),
        };
        let warnings = resolution
            .unresolved_page(None, usize::MAX)
            .filter(|(key, row)| includes(&key.target, &row.origin))
            .map(|(key, row)| PresetRecallWarning {
                target: key.target.clone(),
                origin: row.origin.clone(),
                kind: PresetRecallWarningKind::Unresolved(row.reason),
            })
            .collect();
        let mut plan = PreparedPresetRecall {
            preset: resolution.preset,
            transition,
            curve: None,
            parameters: Vec::new(),
            parameter_values: Vec::new(),
            authored: Vec::new(),
            actions: Vec::new(),
            warnings,
            controller_edits: Vec::new(),
            targets: HashSet::new(),
        };
        let mut by_member = BTreeMap::<_, Vec<_>>::new();
        let mut explicit_enablement = HashSet::new();
        for row in resolution.page(None, usize::MAX) {
            if !includes(&row.target, &row.origin) {
                continue;
            }
            if row.entry.value().is_some() {
                by_member.entry(row.origin.member).or_default().push(row);
            } else if row.target.is_node_enablement() {
                explicit_enablement.insert(row.target.node);
            }
        }

        let overrides = BranchOverrides::read(self, &branch);
        let mut claims = HashMap::new();
        for (uuid, mut rows) in by_member {
            let member = self
                .node_id_by_uuid(uuid)
                .and_then(|id| self.nodes.get(id))
                .ok_or("resolved preset member is unavailable")?;
            let setting = overrides.standard_option(self, member, RECALL_MODE)?;
            let ParamValue::Enum(selection) = &setting.value else {
                return Err("preset recall mode must be an Enum parameter".into());
            };
            if selection == "disabled" {
                continue;
            }
            let timing = member_timing(self, &overrides, member, selection)?;
            let options = provider_values(self, member, &overrides);
            let (provider, context) = member_provider(self, member, &options)
                .map_err(|reason| format!("preset member {uuid:?} is unavailable during preparation: {reason:?}"))?;

            rows.retain(|row| {
                if row.missing_target {
                    plan.warnings.push(warning(row, PresetRecallWarningKind::MissingTarget));
                }
                !row.missing_target
            });
            if rows.is_empty() {
                continue;
            }
            let transition = PresetRecallTransition {
                duration: plan.transition.duration,
                curve: curve.as_ref(),
            };
            let mut emitted = 0;
            provider.prepare_member(context, transition, &rows, &mut |prepared| {
                let row = rows
                    .get(emitted)
                    .copied()
                    .ok_or("provider prepared more than the selected destinations")?;
                emitted += 1;
                plan.targets.insert(row.target.clone());
                match prepared {
                    PresetPreparation::Parameter { node, state } => {
                        claim(&mut claims, node, row)?;
                        let destination = self.prepare_recall_parameter(row, node, state, timing, &mut plan)?;
                        plan.parameters.push(destination);
                    }
                    PresetPreparation::Actions { authored, timed } => {
                        self.check_provider_edits(row, &authored, &mut claims)?;
                        if timed.iter().any(|action| action.key.target != row.target) {
                            return Err(destination_error(row, "provider action has a different owning target"));
                        }
                        plan.authored.extend(authored);
                        plan.actions.extend(timed);
                    }
                }
                Ok(())
            })?;
            if emitted != rows.len() {
                return Err(destination_error(
                    rows[emitted],
                    "provider did not prepare a live target",
                ));
            }
        }

        plan.actions = order_actions(plan.actions)?;
        plan.parameter_values = self
            .prepare_atomic_parameter_values(
                0,
                plan.parameters
                    .iter()
                    .map(|parameter| (parameter.node, parameter.destination.value.clone()))
                    .collect(),
            )
            .map_err(|error| error.to_string())?;
        let mut normalized: HashMap<_, _> = plan
            .parameter_values
            .iter()
            .map(|(node, value)| (*node, value))
            .collect();
        explicit_enablement.extend(
            plan.targets
                .iter()
                .filter(|target| target.is_node_enablement())
                .map(|target| target.node),
        );
        for parameter in &mut plan.parameters {
            if explicit_enablement.contains(&parameter.target.node) {
                parameter.destination.enabled = None;
            }
            parameter.destination.value = normalized
                .remove(&parameter.node)
                .expect("proposal contains each target")
                .clone();
            if parameter.timing == PresetRecallTiming::Interpolate
                && !can_interpolate(&parameter.start, &parameter.destination.value)
            {
                parameter.timing = if can_interpolate(&parameter.start, &parameter.start) {
                    PresetRecallTiming::End
                } else {
                    PresetRecallTiming::Start
                };
            }
        }
        for &node in normalized.keys() {
            if let Some(target) = claims.get(&node) {
                return Err(format!(
                    "preset target {target:?} conflicts with a coupled change to node {}",
                    node.0
                ));
            }
        }
        plan.controller_edits = prepare_controller_edits(self, &plan.parameters, &claims)?;
        plan.curve = curve;
        Ok(plan)
    }

    fn prepare_recall_parameter(
        &self,
        row: &ResolvedPresetTarget,
        node: NodeId,
        state: PresetParameterState,
        timing: PresetRecallTiming,
        plan: &mut PreparedPresetRecall,
    ) -> Result<PreparedPresetParameter, String> {
        let parameter = self
            .nodes
            .get(node)
            .filter(|entry| entry.node_data().meta.uuid == row.target.node)
            .and_then(|entry| entry.as_any().downcast_ref::<Parameter>())
            .ok_or_else(|| destination_error(row, "prepared Parameter must identify its live target"))?;
        let destination =
            prepare_parameter_destination(parameter, state).map_err(|error| destination_error(row, &error))?;
        self.validate_parameter_control_state(node, &destination.control.control_state())
            .map_err(|error| destination_error(row, &error))?;
        if let Some(source) = self
            .check_recalled_controller(node, &destination)
            .map_err(|error| destination_error(row, &error))?
        {
            plan.warnings
                .push(warning(row, PresetRecallWarningKind::MissingControllerSource(source)));
        }
        Ok(PreparedPresetParameter {
            target: row.target.clone(),
            origin: row.origin.clone(),
            node,
            start: parameter.get().clone(),
            destination,
            timing: if plan.transition.duration.is_zero() {
                PresetRecallTiming::Start
            } else {
                timing
            },
        })
    }

    fn check_recalled_controller(
        &self,
        node: NodeId,
        state: &PresetParameterState,
    ) -> Result<Option<NodeUuid>, String> {
        let source = match &state.control {
            PresetParameterControl::Binding(source) | PresetParameterControl::Proxy(source) => source,
            PresetParameterControl::Animation(animation)
                if animation.node_type != PARAMETER_ANIMATION_CONTROL_NODE_TYPE || animation.parameter.is_some() =>
            {
                return Err("invalid animation controller root".into());
            }
            _ => return Ok(None),
        };
        if source.uuid().is_nil() {
            return Ok(None);
        }
        let Some(id) = self.node_id_by_uuid(source.uuid()) else {
            return Ok(Some(source.uuid()));
        };
        if node == id || in_preset_tree(self, Some(id)) {
            return Err("invalid controller reference target".into());
        }
        let live = self
            .nodes
            .get(id)
            .and_then(Node::engine_param_snapshot)
            .ok_or("controller reference target must be a Parameter")?;
        let compatible = if matches!(state.control, PresetParameterControl::Binding(_)) {
            compatibility_for_binding_values(&live.value, &state.value)
        } else {
            compatibility_for_values(&live.value, &state.value)
        };
        if source.projection().map_or(compatible.direct, |projection| {
            compatible.projections.contains(&projection)
        }) {
            Ok(None)
        } else {
            Err("controller reference type or projection is incompatible".into())
        }
    }

    fn check_provider_edits<'a>(
        &self,
        row: &'a ResolvedPresetTarget,
        edits: &[Edit],
        claims: &mut HashMap<NodeId, &'a PresetTarget>,
    ) -> Result<(), String> {
        for edit in edits {
            match edit {
                Edit::SetParam { node, value, .. } => {
                    claim(claims, *node, row)?;
                    self.check_parameter_edit(*node, value.clone())
                        .map_err(|error| destination_error(row, &error.to_string()))?;
                }
                Edit::SetParamsAtomic { values, .. } => {
                    for (node, _) in self
                        .prepare_atomic_parameter_values(0, values.clone())
                        .map_err(|error| destination_error(row, &error.to_string()))?
                    {
                        claim(claims, node, row)?;
                    }
                }
                Edit::SetParamControlState { node, state } => {
                    claim(claims, *node, row)?;
                    self.validate_parameter_control_state(*node, state)
                        .map_err(|error| destination_error(row, &error))?;
                }
                Edit::BeginEditSession { .. } | Edit::EndEditSession { .. } | Edit::RequestAppOperation { .. } => {
                    return Err(destination_error(
                        row,
                        "provider edits must stay within the recall transaction",
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn member_timing<T: Node>(
    engine: &Engine<T>,
    overrides: &BranchOverrides,
    member: &T,
    selection: &str,
) -> Result<PresetRecallTiming, String> {
    Ok(match selection {
        "automatic" | "interpolate" => PresetRecallTiming::Interpolate,
        "start" => PresetRecallTiming::Start,
        "end" => PresetRecallTiming::End,
        "percentage" => {
            let value = overrides.standard_option(engine, member, RECALL_PERCENTAGE)?.value;
            let ParamValue::Float(percentage) = value else {
                return Err("preset recall percentage must be a Float parameter".into());
            };
            if !(0.0..=100.0).contains(&percentage) {
                return Err("preset recall percentage must be between zero and one hundred".into());
            }
            PresetRecallTiming::At(percentage / 100.0)
        }
        _ => return Err(format!("unknown preset recall mode '{selection}'")),
    })
}

pub(super) fn can_interpolate(start: &ParamValue, end: &ParamValue) -> bool {
    match (start, end) {
        (ParamValue::Int(_), ParamValue::Int(_))
        | (ParamValue::Float(_), ParamValue::Float(_))
        | (ParamValue::Vec2(..), ParamValue::Vec2(..))
        | (ParamValue::Vec3(..), ParamValue::Vec3(..))
        | (ParamValue::Color(..), ParamValue::Color(..)) => true,
        (ParamValue::CssValue(start), ParamValue::CssValue(end)) => start.unit == end.unit,
        _ => false,
    }
}

fn claim<'a>(
    claims: &mut HashMap<NodeId, &'a PresetTarget>,
    node: NodeId,
    row: &'a ResolvedPresetTarget,
) -> Result<(), String> {
    if let Some(previous) = claims.insert(node, &row.target)
        && previous != &row.target
    {
        return Err(destination_error(
            row,
            &format!("conflicts with {previous:?} for node {}", node.0),
        ));
    }
    Ok(())
}

fn warning(row: &ResolvedPresetTarget, kind: PresetRecallWarningKind) -> PresetRecallWarning {
    PresetRecallWarning {
        target: row.target.clone(),
        origin: row.origin.clone(),
        kind,
    }
}

pub(super) fn destination_error(row: &ResolvedPresetTarget, error: &str) -> String {
    format!(
        "preset target {:?} from member {:?}: {error}",
        row.target, row.origin.member
    )
}
