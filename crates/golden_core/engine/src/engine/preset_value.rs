use std::collections::{HashMap, HashSet};

use crate::{
    events::EventKind,
    node::{Node, NodeId},
    parameter::{ParamValue, Parameter, ParameterEventBehaviour},
    presets::{PresetOutput, interpolate},
};

use super::{Engine, EngineEditError, history::SetParamEffect};

// Ordinary recall generations start at one. A transport sample occupies the same
// runtime value slot and can be superseded by a recall or a regular parameter write.
const SAMPLED_PRESET: u64 = 0;

impl<T: Node> Engine<T> {
    /// Returns the live controller value beneath a playhead-driven preset sample.
    pub fn preset_sample_baseline<'a>(&self, parameter: &'a Parameter) -> &'a ParamValue {
        if parameter
            .preset_output
            .as_ref()
            .is_some_and(|output| output.generation == SAMPLED_PRESET)
        {
            parameter.controller_value()
        } else {
            parameter.get()
        }
    }

    /// Replaces the project's playhead-driven preset sample. Empty maps release it.
    /// The caller sets playback/selection policy and supplies one complete sample.
    /// Values are checked as one proposal and published through the normal live
    /// Parameter channel. Samples are never authored or added to user history.
    /// Returns false inside an authored transaction, where the caller should retry.
    pub fn apply_preset_sample(
        &mut self,
        source: Option<NodeId>,
        values: HashMap<NodeId, ParamValue>,
        mut enablement: HashMap<NodeId, bool>,
    ) -> Result<bool, EngineEditError> {
        if self.has_atomic_journal() {
            return Ok(false);
        }
        let accepts = |id, value: &ParamValue| {
            !matches!(
                value,
                ParamValue::Trigger() | ParamValue::Reference(_) | ParamValue::File(_) | ParamValue::Bytes(_)
            ) && self
                .nodes
                .get(id)
                .and_then(|node| node.as_any().downcast_ref::<Parameter>())
                .is_some_and(|parameter| !parameter.read_only && !parameter.transient_value)
                && self
                    .preset_output(id)
                    .is_none_or(|output| output.generation == SAMPLED_PRESET)
        };
        let mut values: Vec<_> = values.into_iter().filter(|(id, value)| accepts(*id, value)).collect();
        values.sort_unstable_by_key(|(id, _)| id.0);
        let mut values = self.prepare_atomic_parameter_values(0, values)?;
        values.retain(|(id, value)| accepts(*id, value));
        enablement.retain(|id, _| {
            self.nodes
                .get(*id)
                .is_some_and(|node| node.node_data().meta.can_be_disabled)
        });

        let next: HashSet<_> = values.iter().map(|(id, _)| *id).collect();
        let previous = std::mem::replace(&mut self.preset_runtime.sampled_parameters, next);
        for id in previous {
            if !self.preset_runtime.sampled_parameters.contains(&id)
                && self
                    .preset_output(id)
                    .is_some_and(|output| output.generation == SAMPLED_PRESET)
            {
                self.release_preset_output(id)?;
            }
        }
        for (id, value) in values {
            self.set_sampled_preset_output(id, value, source);
        }
        self.apply_sampled_enablement(enablement)?;
        self.settle_runtime_edit_notifications(64)?;
        Ok(true)
    }

    fn set_sampled_preset_output(&mut self, node: NodeId, value: ParamValue, source: Option<NodeId>) {
        let Some(parameter) = self
            .nodes
            .get_mut(node)
            .and_then(|node| node.as_any_mut().downcast_mut::<Parameter>())
        else {
            return;
        };
        let old = parameter.get().clone();
        if let Some(output) = parameter.preset_output.as_mut() {
            output.value = value.clone();
        } else {
            parameter.preset_output = Some(Box::new(PresetOutput {
                generation: SAMPLED_PRESET,
                value: value.clone(),
                enabled: None,
                blend: None,
            }));
        }
        self.publish_preset_value_change_from(node, old, value, source);
    }

    fn apply_sampled_enablement(&mut self, values: HashMap<NodeId, bool>) -> Result<(), EngineEditError> {
        if values == self.preset_runtime.sampled_enablement {
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.preset_runtime.sampled_enablement, values);
        let current = &self.preset_runtime.sampled_enablement;
        let affected: HashSet<_> = previous
            .keys()
            .chain(current.keys())
            .copied()
            .filter(|&id| {
                self.nodes.get(id).is_some_and(|node| {
                    let baseline = node.node_data().meta.enabled;
                    previous.get(&id).copied().unwrap_or(baseline) != current.get(&id).copied().unwrap_or(baseline)
                })
            })
            .collect();
        let mut ordered: Vec<_> = affected.iter().copied().collect();
        ordered.sort_unstable_by_key(|id| id.0);
        let mut changes = Vec::new();
        for id in ordered {
            let mut parent = self.nodes.get(id).and_then(|node| node.node_data().parent);
            while let Some(ancestor) = parent {
                if affected.contains(&ancestor) {
                    break;
                }
                parent = self.nodes.get(ancestor).and_then(|node| node.node_data().parent);
            }
            if parent.is_none() {
                changes.extend(self.subtree_effective_enabled_changes(id));
            }
        }
        if !changes.is_empty() {
            self.clear_tick_tree_snapshot();
            self.mark_schedule_dirty();
            self.queue_effective_enabled_callbacks(&changes)?;
        }
        Ok(())
    }

    pub(crate) fn preset_output(&self, node: NodeId) -> Option<&PresetOutput> {
        self.nodes
            .get(node)?
            .as_any()
            .downcast_ref::<Parameter>()?
            .preset_output
            .as_deref()
    }

    pub(crate) fn replace_preset_output(&mut self, node: NodeId, output: Option<Box<PresetOutput>>) {
        if let Some(parameter) = self
            .nodes
            .get_mut(node)
            .and_then(|node| node.as_any_mut().downcast_mut::<Parameter>())
        {
            let previous = std::mem::replace(&mut parameter.preset_output, output);
            self.remember_preset_output(node, previous);
        }
    }

    pub(super) fn set_preset_controller_sample(&mut self, node: NodeId, value: Option<ParamValue>) -> bool {
        let Some(parameter) = self
            .nodes
            .get_mut(node)
            .and_then(|node| node.as_any_mut().downcast_mut::<Parameter>())
            .filter(|parameter| parameter.preset_output.is_some())
        else {
            return false;
        };
        parameter.set_runtime_value(value);
        let frame = parameter
            .preset_output
            .as_ref()
            .and_then(|output| output.blend.as_ref())
            .and_then(|blend| blend.frame);
        if let Some((tick, eased)) = frame
            && tick == self.time.tick
        {
            self.advance_preset_sample(node, eased);
        }
        true
    }

    pub(super) fn preset_controller_value(&self, node: NodeId) -> Option<&ParamValue> {
        let parameter = self.nodes.get(node)?.as_any().downcast_ref::<Parameter>()?;
        parameter.preset_output.as_ref()?;
        Some(parameter.controller_value())
    }

    pub(crate) fn advance_preset_sample(&mut self, node: NodeId, eased: f64) {
        let Some(parameter) = self
            .nodes
            .get_mut(node)
            .and_then(|node| node.as_any_mut().downcast_mut::<Parameter>())
        else {
            return;
        };
        let Some(blend) = parameter
            .preset_output
            .as_ref()
            .and_then(|output| output.blend.as_ref())
        else {
            return;
        };
        let sample = interpolate(&blend.initial, parameter.controller_value(), eased);
        let output = parameter.preset_output.as_mut().expect("active preset output");
        output.blend.as_mut().expect("interpolated output").frame = Some((self.time.tick, eased));
        if let Some(sample) = sample
            && output.value != sample
        {
            let previous = std::mem::replace(&mut output.value, sample.clone());
            self.publish_preset_value_change(node, previous, sample);
        }
    }

    pub(crate) fn start_preset_interpolation(&mut self, node: NodeId) -> Result<(), EngineEditError> {
        let Some(parameter) = self
            .nodes
            .get_mut(node)
            .and_then(|node| node.as_any_mut().downcast_mut::<Parameter>())
        else {
            return Ok(());
        };
        if parameter.node_data().meta.enabled
            && let Some(output) = parameter.preset_output.as_mut()
            && output.enabled == Some(false)
        {
            output.enabled = None;
            self.refresh_preset_enablement(node)?;
        }
        Ok(())
    }

    pub(crate) fn release_preset_output(&mut self, node: NodeId) -> Result<(), EngineEditError> {
        let Some(parameter) = self
            .nodes
            .get_mut(node)
            .and_then(|node| node.as_any_mut().downcast_mut::<Parameter>())
        else {
            return Ok(());
        };
        let Some(output) = parameter.preset_output.take() else {
            return Ok(());
        };
        let enabled_changed = output
            .enabled
            .is_some_and(|enabled| enabled != parameter.node_data().meta.enabled);
        let value = parameter.get().clone();
        let previous = output.value.clone();
        self.remember_preset_output(node, Some(output));
        self.publish_preset_value_change(node, previous, value);
        if enabled_changed {
            self.refresh_preset_enablement(node)?;
        }
        Ok(())
    }

    pub(super) fn commit_param_with_preset_output(
        &mut self,
        node: NodeId,
        value: ParamValue,
        source: Option<NodeId>,
    ) -> Result<Option<SetParamEffect>, EngineEditError> {
        let retain = self.preset_runtime.committing || self.rollback_replay;
        let parameter = self
            .nodes
            .get_mut(node)
            .and_then(|node| node.as_any_mut().downcast_mut::<Parameter>())
            .expect("an active preset output belongs to a built-in Parameter");
        let removed = (!retain).then(|| parameter.preset_output.take()).flatten();
        let old = parameter
            .engine_set_param_value(value.clone())
            .expect("ordinary Parameter writes return authored state");
        if let Some(output) = removed {
            let enabled_changed = output
                .enabled
                .is_some_and(|enabled| enabled != parameter.node_data().meta.enabled);
            let previous = output.value.clone();
            self.remember_preset_output(node, Some(output));
            self.emit_param_events_for_state_change(node, &previous, &value, source);
            if enabled_changed {
                self.refresh_preset_enablement(node)?;
            }
        }
        if old == value {
            return Ok(None);
        }
        // Authored destinations change even if the current output is held by a transition.
        self.project_dirty_nodes.insert(node);
        self.mark_tree_changed(node);
        if retain {
            self.param_change_counter = self.param_change_counter.saturating_add(1);
            self.param_last_change_counter.insert(node, self.param_change_counter);
        }
        Ok(Some(SetParamEffect {
            node,
            old_value: old,
            new_value: value,
            behaviour: ParameterEventBehaviour::Append,
            tick: self.time.tick,
        }))
    }

    fn publish_preset_value_change(&mut self, node: NodeId, previous: ParamValue, value: ParamValue) {
        self.publish_preset_value_change_from(node, previous, value, None);
    }

    fn publish_preset_value_change_from(
        &mut self,
        node: NodeId,
        previous: ParamValue,
        value: ParamValue,
        source: Option<NodeId>,
    ) {
        if previous != value {
            self.parameter_values_cache.insert(node, value.clone());
            self.clear_tick_tree_snapshot();
            // Samples use the normal consumer and UI paths without changing authored revisions
            // or becoming the winning writer in a bidirectional binding.
            self.publish_event(EventKind::ParamChanged {
                param: node,
                old_value: previous,
                new_value: value,
                source,
            });
        }
    }

    fn refresh_preset_enablement(&mut self, node: NodeId) -> Result<(), EngineEditError> {
        let changes = self.subtree_effective_enabled_changes(node);
        if !changes.is_empty() {
            self.mark_schedule_dirty();
            self.queue_effective_enabled_callbacks(&changes)?;
        }
        Ok(())
    }
}
