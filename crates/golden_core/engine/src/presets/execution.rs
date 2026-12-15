use crate::{
    edit::Edit,
    engine::{Engine, EngineEditError},
    node::{Node, NodeId, NodeMetaPatch, NodeUuid},
    parameter::ParameterEventBehaviour,
};

use super::{
    ActivePresetRecall, PreparedPresetRecall, PresetActionKey, PresetRecallMode, PresetRecallScope,
    PresetRecallTransition, PresetRecallWarning,
};

/// A provider runtime action was rejected after the authored recall committed.
#[derive(Clone, Debug)]
pub struct PresetActionFailure {
    /// Persistent action address.
    pub action: PresetActionKey,
    /// Error or unavailable prerequisite.
    pub message: String,
}

/// Result of a committed recall.
#[derive(Clone, Debug)]
pub struct PresetRecallReport {
    /// Persistent identity of the recalled preset.
    pub preset: NodeUuid,
    /// Number of ordinary parameter destinations admitted by recall.
    pub parameters: usize,
    /// Recoverable unavailable targets and inputs.
    pub warnings: Vec<PresetRecallWarning>,
    /// Failures from post-commit provider actions.
    pub action_failures: Vec<PresetActionFailure>,
}

impl<T: Node> Engine<T> {
    /// Immediately recalls a preset or selected subset in one undoable transaction.
    /// Provider actions run only once the authored destinations have committed.
    pub fn recall_preset_immediately(
        &mut self,
        preset: NodeId,
        scope: PresetRecallScope<'_>,
    ) -> Result<PresetRecallReport, String> {
        self.recall_preset(preset, PresetRecallMode::Immediate, scope)
    }

    /// Commits a preset destination and starts its runtime transition on Golden's clock.
    pub fn recall_preset(
        &mut self,
        preset: NodeId,
        mode: PresetRecallMode,
        scope: PresetRecallScope<'_>,
    ) -> Result<PresetRecallReport, String> {
        self.apply_edits().map_err(|error| error.to_string())?;
        let plan = self.prepare_preset_recall(preset, mode, scope)?;
        self.execute_prepared_preset_recall(plan, scope)
    }

    /// Recalls a preset with caller-supplied duration and easing for this load.
    /// The caller's timing also applies to provider actions and leaves stored settings intact.
    pub fn recall_preset_with_transition(
        &mut self,
        preset: NodeId,
        scope: PresetRecallScope<'_>,
        transition: PresetRecallTransition<'_>,
    ) -> Result<PresetRecallReport, String> {
        self.apply_edits().map_err(|error| error.to_string())?;
        let plan = self.prepare_preset_recall_with_timing(preset, PresetRecallMode::Timed, scope, Some(transition))?;
        self.execute_prepared_preset_recall(plan, scope)
    }

    fn execute_prepared_preset_recall(
        &mut self,
        mut plan: PreparedPresetRecall,
        scope: PresetRecallScope<'_>,
    ) -> Result<PresetRecallReport, String> {
        let mut recall = self.prepare_preset_runtime(&mut plan);
        recall.whole_preset = matches!(scope, PresetRecallScope::All);
        self.commit_recalled_destinations(&mut plan, &recall)
            .map_err(|error| error.to_string())?;
        let action_failures = self
            .stage_preset_recall(recall)
            .map(|recall| self.activate_preset_recall(recall))
            .unwrap_or_default();
        Ok(PresetRecallReport {
            preset: plan.preset,
            parameters: plan.parameters.len(),
            warnings: plan.warnings,
            action_failures,
        })
    }

    pub(super) fn commit_recalled_destinations(
        &mut self,
        plan: &mut PreparedPresetRecall,
        recall: &ActivePresetRecall,
    ) -> Result<(), EngineEditError> {
        self.apply_atomic_edit_operation(|engine| {
            engine.hold_preset_outputs(recall);
            let previous = std::mem::replace(&mut engine.preset_runtime.committing, true);
            let result = (|| {
                for edit in std::mem::take(&mut plan.controller_edits) {
                    engine.edits.push(edit);
                }
                engine.apply_edits()?;
                engine.apply_recalled_parameter_controls(
                    plan.parameters
                        .iter()
                        .map(|parameter| (parameter.node, parameter.destination.control.control_state()))
                        .collect(),
                )?;
                if !plan.parameter_values.is_empty() {
                    engine.edits.push(Edit::SetParamsAtomic {
                        values: std::mem::take(&mut plan.parameter_values),
                        behaviour: ParameterEventBehaviour::Append,
                    });
                }
                for parameter in &plan.parameters {
                    if let Some(enabled) = parameter.destination.enabled {
                        engine.edits.push(Edit::PatchMeta {
                            node: parameter.node,
                            patch: NodeMetaPatch {
                                enabled: Some(enabled),
                                ..Default::default()
                            },
                        });
                    }
                }
                for edit in std::mem::take(&mut plan.authored) {
                    engine.edits.push(edit);
                }
                engine.apply_edits()
            })();
            engine.preset_runtime.committing = previous;
            if result.is_ok() {
                engine.record_preset_recall_generation(recall.generation());
            }
            result
        })
    }

    pub(super) fn apply_preset_action_edits(&mut self, edits: Vec<Edit>) -> Result<(), EngineEditError> {
        if edits.is_empty() {
            return Ok(());
        }
        let mut pending = std::mem::take(&mut self.edits.pending);
        for edit in edits {
            self.edits.push(edit);
        }
        let previous = std::mem::replace(&mut self.preset_runtime.applying_actions, true);
        // A scheduled action can deliver inbox messages or enqueue callback-owned operations.
        // Settle those notifications before running the next action or returning the recall.
        let result = self.settle_runtime_edit_notifications(16);
        self.preset_runtime.applying_actions = previous;
        pending.append(&mut self.edits.pending);
        self.edits.pending = pending;
        result
    }

    pub(crate) fn log_preset_action_failures(&self, failures: impl IntoIterator<Item = PresetActionFailure>) {
        for failure in failures {
            crate::logger::log_message(
                crate::logger::LogLevel::Warning,
                "preset".into(),
                self.node_id_by_uuid(failure.action.target.node),
                format!("Preset action {:?}: {}", failure.action, failure.message),
            );
        }
    }
}
