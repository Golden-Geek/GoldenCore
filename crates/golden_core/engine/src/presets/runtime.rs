use std::collections::{HashMap, HashSet};
use std::time::Duration;

use golden_protocol::UiPresetLoadProgress;

use crate::{
    engine::{Engine, EngineEditError},
    events::{CustomEvent, EventKind},
    node::{Curve, CurveCursor, Node, NodeId, NodeUuid},
    parameter::{CssValue, ParamValue, Parameter},
};

use super::{
    PRESET_TYPE, PreparedPresetRecall, PresetAction, PresetActionKey, PresetActionSample, PresetActionTime,
    PresetRecallTiming, PresetTarget,
};

pub(crate) struct PresetOutput {
    pub(crate) generation: u64,
    pub(crate) value: ParamValue,
    pub(crate) enabled: Option<bool>,
    pub(crate) blend: Option<PresetBlend>,
}

pub(crate) struct PresetBlend {
    pub(crate) initial: ParamValue,
    pub(crate) frame: Option<(u64, f64)>,
}

#[derive(Default)]
pub(crate) struct PresetRuntime {
    pub(crate) sequence: u64,
    last_loaded: Option<NodeUuid>,
    active: Vec<ActivePresetRecall>,
    pub(crate) committing: bool,
    pub(crate) applying_actions: bool,
    pub(crate) has_actions: bool,
    pub(crate) interruptions: HashMap<NodeUuid, u64>,
}

struct Track {
    node: NodeId,
    initial: ParamValue,
    timing: PresetRecallTiming,
}

struct ScheduledAction {
    action: PresetAction,
    fired: bool,
}

pub(crate) struct ActivePresetRecall {
    generation: u64,
    pub(super) whole_preset: bool,
    preset: NodeUuid,
    duration: Duration,
    started: Duration,
    curve: Option<Curve>,
    cursor: CurveCursor,
    tracks: Vec<Track>,
    actions: Vec<ScheduledAction>,
    failed: HashSet<PresetActionKey>,
    targets: HashSet<PresetTarget>,
}

impl ActivePresetRecall {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn has_actions(&self) -> bool {
        !self.actions.is_empty()
    }
}

impl<T: Node> Engine<T> {
    /// Returns elapsed progress for the least advanced active recall of this preset.
    pub fn preset_recall_progress(&self, preset: NodeUuid) -> Option<f64> {
        self.preset_runtime
            .active
            .iter()
            .filter(|recall| recall.preset == preset)
            .map(|recall| recall.elapsed(self.runtime_elapsed))
            .min_by(f64::total_cmp)
    }

    pub(super) fn active_preset_loads(&self) -> Vec<UiPresetLoadProgress> {
        let mut seen = HashSet::new();
        self.preset_runtime
            .active
            .iter()
            .rev()
            .filter(|recall| {
                recall.whole_preset && seen.insert(recall.preset) && self.node_id_by_uuid(recall.preset).is_some()
            })
            .map(|recall| UiPresetLoadProgress {
                preset: recall.preset,
                generation: recall.generation,
                elapsed_fraction: recall.elapsed(self.runtime_elapsed),
            })
            .collect()
    }

    pub(super) fn prepare_preset_runtime(&mut self, plan: &mut PreparedPresetRecall) -> ActivePresetRecall {
        self.preset_runtime.sequence += 1;
        let duration = plan.transition.duration;
        let mut tracks = Vec::new();
        let mut tracked = HashSet::new();
        for parameter in &plan.parameters {
            let timing = if duration.is_zero() {
                PresetRecallTiming::Start
            } else {
                parameter.timing
            };
            if timing != PresetRecallTiming::Start || self.preset_output(parameter.node).is_some() {
                tracks.push(Track {
                    node: parameter.node,
                    initial: parameter.start.clone(),
                    timing,
                });
            }
            tracked.insert(parameter.node);
        }
        for (node, _) in &plan.parameter_values {
            if tracked.insert(*node)
                && let Some(parameter) = self
                    .nodes
                    .get(*node)
                    .and_then(|node| node.as_any().downcast_ref::<Parameter>())
            {
                let timing = if duration.is_zero() {
                    PresetRecallTiming::Start
                } else {
                    PresetRecallTiming::End
                };
                if timing != PresetRecallTiming::Start || parameter.preset_output.is_some() {
                    tracks.push(Track {
                        node: *node,
                        initial: parameter.get().clone(),
                        timing,
                    });
                }
            }
        }
        ActivePresetRecall {
            generation: self.preset_runtime.sequence,
            whole_preset: false,
            preset: plan.preset,
            started: self.runtime_elapsed,
            duration,
            curve: plan.curve.take(),
            cursor: CurveCursor::default(),
            tracks,
            actions: std::mem::take(&mut plan.actions)
                .into_iter()
                .map(|action| ScheduledAction { action, fired: false })
                .collect(),
            failed: HashSet::new(),
            targets: std::mem::take(&mut plan.targets),
        }
    }

    pub(super) fn hold_preset_outputs(&mut self, recall: &ActivePresetRecall) {
        for track in &recall.tracks {
            let Some(parameter) = self
                .nodes
                .get(track.node)
                .and_then(|node| node.as_any().downcast_ref::<Parameter>())
            else {
                continue;
            };
            let output = PresetOutput {
                generation: recall.generation,
                value: track.initial.clone(),
                enabled: Some(
                    parameter
                        .preset_output
                        .as_ref()
                        .and_then(|output| output.enabled)
                        .unwrap_or(parameter.node_data().meta.enabled),
                ),
                blend: (track.timing == PresetRecallTiming::Interpolate).then(|| PresetBlend {
                    initial: track.initial.clone(),
                    frame: None,
                }),
            };
            self.replace_preset_output(track.node, Some(Box::new(output)));
        }
    }

    pub(crate) fn last_loaded_preset(&self) -> Option<NodeUuid> {
        self.preset_runtime
            .last_loaded
            .filter(|uuid| self.node_id_by_uuid(*uuid).is_some())
    }

    pub(crate) fn activate_preset_recall(&mut self, mut recall: ActivePresetRecall) -> Vec<super::PresetActionFailure> {
        if recall.whole_preset {
            self.preset_runtime.last_loaded = Some(recall.preset);
            self.push_ui_event_kind(EventKind::Custom(CustomEvent::latest(
                "golden.presets.loaded",
                None,
                serde_json::json!(recall.preset),
            )));
        }
        let mut active = std::mem::take(&mut self.preset_runtime.active);
        active.retain_mut(|previous| {
            if recall.whole_preset && self.is_descendant_preset(previous.preset, recall.preset) {
                previous.interrupt(self);
                return false;
            }
            // Independent preset branches can still own disjoint tracks and actions.
            previous.interrupt_actions(self, |target| recall.targets.contains(target));
            true
        });
        self.preset_runtime.active = active;
        let generation = recall.generation;
        recall.discard_actions(|target| self.preset_target_interrupted(target, generation));
        recall.started = self.runtime_elapsed;
        let mut failures = Vec::new();
        if recall.duration.is_zero() {
            recall.apply_tracks(self, 1.0, 1.0);
            failures.extend(recall.run_actions(self, 1.0, 1.0, ActionPass::Immediate));
        } else {
            recall.apply_tracks(self, 0.0, 0.0);
            failures.extend(recall.run_actions(self, 0.0, 0.0, ActionPass::Start));
            if recall.has_work() {
                self.preset_runtime.active.push(recall);
            }
        }
        self.preset_runtime.has_actions = self.preset_runtime.active.iter().any(ActivePresetRecall::has_actions);
        failures
    }

    pub(crate) fn advance_preset_recalls(&mut self) {
        let interrupted = std::mem::take(&mut self.preset_runtime.interruptions);
        if self.preset_runtime.active.is_empty() {
            return;
        }
        let mut active = std::mem::take(&mut self.preset_runtime.active);
        active.retain_mut(|recall| {
            if !interrupted.is_empty() {
                let generation = recall.generation;
                recall.interrupt_actions(self, |target| {
                    interrupted
                        .get(&target.node)
                        .is_some_and(|&through| generation <= through)
                });
            }
            let elapsed = recall.elapsed(self.runtime_elapsed);
            let eased = recall.eased(elapsed);
            recall.apply_tracks(self, elapsed, eased);
            let failures = recall.run_actions(self, elapsed, eased, ActionPass::Tick);
            self.log_preset_action_failures(failures);
            elapsed < 1.0 && recall.has_work()
        });
        self.preset_runtime.has_actions = active.iter().any(ActivePresetRecall::has_actions);
        self.preset_runtime.active = active;
    }

    pub(crate) fn retire_preset_recalls(&mut self, generations: &[u64]) {
        if generations.is_empty() || self.preset_runtime.active.is_empty() {
            return;
        }
        let mut active = std::mem::take(&mut self.preset_runtime.active);
        active.retain_mut(|recall| {
            if !generations.contains(&recall.generation) {
                return true;
            }
            recall.interrupt(self);
            false
        });
        self.preset_runtime.has_actions = active.iter().any(ActivePresetRecall::has_actions);
        self.preset_runtime.active = active;
    }

    fn is_descendant_preset(&self, preset: NodeUuid, ancestor: NodeUuid) -> bool {
        let mut current = self.node_id_by_uuid(preset).and_then(|id| self.nodes.get(id));
        while let Some(parent) = current
            .and_then(|node| node.node_data().parent)
            .and_then(|id| self.nodes.get(id))
            .filter(|node| node.get_type() == PRESET_TYPE)
        {
            if parent.node_data().meta.uuid == ancestor {
                return true;
            }
            current = Some(parent);
        }
        false
    }

    fn preset_target_interrupted(&self, target: &PresetTarget, generation: u64) -> bool {
        self.node_id_by_uuid(target.node).is_none()
            || self
                .preset_runtime
                .interruptions
                .get(&target.node)
                .is_some_and(|&through| generation <= through)
    }
}

impl ActivePresetRecall {
    fn elapsed(&self, now: Duration) -> f64 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (now.saturating_sub(self.started).as_secs_f64() / self.duration.as_secs_f64()).min(1.0)
    }

    fn eased(&mut self, elapsed: f64) -> f64 {
        self.curve
            .as_ref()
            .and_then(|curve| curve.sample_with_cursor(elapsed, &mut self.cursor))
            .filter(|value| value.is_finite())
            .unwrap_or_else(|| smoothstep(elapsed))
            .clamp(0.0, 1.0)
    }

    fn has_work(&self) -> bool {
        !self.tracks.is_empty()
            || self
                .actions
                .iter()
                .any(|entry| !entry.fired || matches!(entry.action.time, PresetActionTime::During))
    }

    fn apply_tracks<T: Node>(&mut self, engine: &mut Engine<T>, elapsed: f64, eased: f64) {
        let generation = self.generation;
        self.tracks.retain(|track| {
            if !engine
                .preset_output(track.node)
                .is_some_and(|output| output.generation == generation)
            {
                return false;
            }
            let release_at = match track.timing {
                PresetRecallTiming::Start => 0.0,
                PresetRecallTiming::At(fraction) => fraction,
                PresetRecallTiming::Interpolate | PresetRecallTiming::End => 1.0,
            };
            if elapsed >= release_at {
                release_track(engine, track.node);
                return false;
            }
            if elapsed > 0.0 && track.timing == PresetRecallTiming::Interpolate {
                engine.advance_preset_sample(track.node, eased);
            }
            if elapsed == 0.0
                && track.timing == PresetRecallTiming::Interpolate
                && let Err(error) = engine.start_preset_interpolation(track.node)
            {
                crate::logger::log_message(
                    crate::logger::LogLevel::Warning,
                    "preset".into(),
                    Some(track.node),
                    format!("Preset output activation: {error}"),
                );
            }
            true
        });
    }

    fn interrupt<T: Node>(&mut self, engine: &mut Engine<T>) {
        self.interrupt_actions(engine, |_| true);
        for track in &self.tracks {
            if engine
                .preset_output(track.node)
                .is_some_and(|output| output.generation == self.generation)
            {
                release_track(engine, track.node);
            }
        }
    }

    fn interrupt_actions<T: Node>(&mut self, engine: &mut Engine<T>, includes: impl Fn(&PresetTarget) -> bool) {
        if !self.actions.iter().any(|entry| includes(&entry.action.key.target)) {
            return;
        }
        let elapsed = self.elapsed(engine.runtime_elapsed);
        let eased = self.eased(elapsed);
        // A canceled prerequisite must not energize a later action.
        for entry in &self.actions {
            if includes(&entry.action.key.target) && !entry.fired && entry.action.time != PresetActionTime::Interrupted
            {
                self.failed.insert(entry.action.key.clone());
            }
        }
        for entry in &mut self.actions {
            if includes(&entry.action.key.target) && entry.action.time == PresetActionTime::Interrupted {
                if let Err(failure) = execute_action(engine, entry, &mut self.failed, elapsed, eased) {
                    engine.log_preset_action_failures([failure]);
                }
            }
        }
        self.actions.retain(|entry| !includes(&entry.action.key.target));
    }

    fn discard_actions(&mut self, includes: impl Fn(&PresetTarget) -> bool) {
        self.actions.retain(|entry| {
            let discard = includes(&entry.action.key.target);
            if discard {
                self.failed.insert(entry.action.key.clone());
            }
            !discard
        });
    }

    fn run_actions<T: Node>(
        &mut self,
        engine: &mut Engine<T>,
        elapsed: f64,
        eased: f64,
        pass: ActionPass,
    ) -> Vec<super::PresetActionFailure> {
        let mut failures = Vec::new();
        let generation = self.generation;
        for entry in &mut self.actions {
            if engine.preset_target_interrupted(&entry.action.key.target, generation) {
                continue;
            }
            let time = entry.action.time;
            let sample = match (pass, time) {
                (ActionPass::Immediate | ActionPass::Start, PresetActionTime::Start) => Some((0.0, 0.0)),
                (ActionPass::Immediate, PresetActionTime::At(fraction)) => Some((fraction, smoothstep(fraction))),
                (ActionPass::Immediate, PresetActionTime::During | PresetActionTime::Complete) => Some((1.0, 1.0)),
                (ActionPass::Start, PresetActionTime::At(0.0)) => Some((0.0, 0.0)),
                (ActionPass::Tick, PresetActionTime::During) => Some((elapsed, eased)),
                (ActionPass::Tick, PresetActionTime::At(fraction)) if elapsed >= fraction => Some((elapsed, eased)),
                (ActionPass::Tick, PresetActionTime::Complete) if elapsed == 1.0 => Some((1.0, 1.0)),
                _ => None,
            };
            if let Some((elapsed, eased)) = sample
                && (!entry.fired || time == PresetActionTime::During)
                && let Err(failure) = execute_action(engine, entry, &mut self.failed, elapsed, eased)
            {
                failures.push(failure);
            }
        }
        // A provider edit can remove another action's target during this very pass.
        // Stop that action before it can fire and deliver its interruption once.
        if self
            .actions
            .iter()
            .any(|entry| engine.preset_target_interrupted(&entry.action.key.target, generation))
        {
            let stopped: HashSet<_> = self
                .actions
                .iter()
                .filter(|entry| engine.preset_target_interrupted(&entry.action.key.target, generation))
                .map(|entry| entry.action.key.target.clone())
                .collect();
            self.interrupt_actions(engine, |target| stopped.contains(target));
        }
        failures
    }
}

#[derive(Clone, Copy)]
enum ActionPass {
    Immediate,
    Start,
    Tick,
}

fn execute_action<T: Node>(
    engine: &mut Engine<T>,
    scheduled: &mut ScheduledAction,
    failed: &mut HashSet<PresetActionKey>,
    elapsed: f64,
    eased: f64,
) -> Result<(), super::PresetActionFailure> {
    let action = &mut scheduled.action;
    scheduled.fired = true;
    let result = if action.after.iter().any(|dependency| failed.contains(dependency)) {
        Err("a prerequisite action failed or was interrupted".into())
    } else {
        let mut edits = Vec::new();
        (action.execute)(PresetActionSample { elapsed, eased }, &mut edits);
        engine
            .apply_preset_action_edits(edits)
            .map_err(|error: EngineEditError| error.to_string())
    };
    result.map_err(|message| {
        failed.insert(action.key.clone());
        super::PresetActionFailure {
            action: action.key.clone(),
            message,
        }
    })
}

fn smoothstep(value: f64) -> f64 {
    value * value * (3.0 - 2.0 * value)
}

fn release_track<T: Node>(engine: &mut Engine<T>, node: NodeId) {
    if let Err(error) = engine.release_preset_output(node) {
        crate::logger::log_message(
            crate::logger::LogLevel::Warning,
            "preset".into(),
            Some(node),
            format!("Preset output handoff: {error}"),
        );
    }
}

pub(crate) fn interpolate(start: &ParamValue, end: &ParamValue, t: f64) -> Option<ParamValue> {
    let blend = |a: f64, b: f64| a * (1.0 - t) + b * t;
    let value = match (start, end) {
        (ParamValue::Int(a), ParamValue::Int(b)) => ParamValue::Int(blend(f64::from(*a), f64::from(*b)).round() as i32),
        (ParamValue::Float(a), ParamValue::Float(b)) => ParamValue::Float(blend(*a, *b)),
        (ParamValue::Vec2(ax, ay), ParamValue::Vec2(bx, by)) => ParamValue::Vec2(blend(*ax, *bx), blend(*ay, *by)),
        (ParamValue::Vec3(ax, ay, az), ParamValue::Vec3(bx, by, bz)) => {
            ParamValue::Vec3(blend(*ax, *bx), blend(*ay, *by), blend(*az, *bz))
        }
        (ParamValue::Color(ar, ag, ab, aa), ParamValue::Color(br, bg, bb, ba)) => {
            ParamValue::Color(blend(*ar, *br), blend(*ag, *bg), blend(*ab, *bb), blend(*aa, *ba))
        }
        (ParamValue::CssValue(a), ParamValue::CssValue(b)) if a.unit == b.unit => {
            ParamValue::CssValue(CssValue::new(blend(a.value, b.value), a.unit))
        }
        _ => return None,
    };
    value.has_only_finite_numbers().then_some(value)
}
