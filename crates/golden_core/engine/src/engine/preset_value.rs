use crate::{
    events::EventKind,
    node::{Node, NodeId},
    parameter::{ParamValue, Parameter, ParameterEventBehaviour},
    presets::{PresetOutput, interpolate},
};

use super::{Engine, EngineEditError, history::SetParamEffect};

impl<T: Node> Engine<T> {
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
        if previous != value {
            self.parameter_values_cache.insert(node, value.clone());
            self.clear_tick_tree_snapshot();
            // Samples use the normal consumer and UI paths without changing authored revisions
            // or becoming the winning writer in a bidirectional binding.
            self.publish_event(EventKind::ParamChanged {
                param: node,
                old_value: previous,
                new_value: value,
                source: None,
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
