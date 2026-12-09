//! Compiled outputs of the generic Curve and Trigger layers. Only groups are transparent:
//! an embedded media object can own an independent Sequence and its own outputs.
use crate::{Advance, SeekPhase, SeekPolicy, Span};
use golden_core::{
    node::{
        NodeId,
        curve::{Curve, CurveCursor, curve_from_snapshot},
    },
    parameter::ParamValue,
    process_ctx::{ProcessCtx, ProcessTreeSnapshot},
};
use std::collections::{HashSet, VecDeque};

#[derive(Default)]
pub(crate) struct Layers {
    inputs: HashSet<NodeId>,
    outputs: HashSet<NodeId>,
    curves: Vec<CurveOutput>,
    triggers: Vec<Trigger>,
}

struct CurveOutput {
    parameter: NodeId,
    policy: SeekPolicy,
    curve: Curve,
    cursor: CurveCursor,
    last: Option<f64>,
}

struct Trigger {
    time: u64,
    parameter: NodeId,
    policy: SeekPolicy,
}

fn policy(tree: &ProcessTreeSnapshot, layer: NodeId) -> SeekPolicy {
    let value = tree
        .find_child_by_decl_id(layer, "seek_policy")
        .and_then(|id| tree.node(id))
        .and_then(|n| n.param_value.as_ref());
    match value {
        Some(ParamValue::Enum(kind)) if kind == "OnCommit" => SeekPolicy::OnCommit,
        Some(ParamValue::Enum(kind)) if kind == "OnPlayback" => SeekPolicy::OnPlayback,
        _ => SeekPolicy::Live,
    }
}

impl Layers {
    pub fn compile(tree: &ProcessTreeSnapshot, owner: NodeId, cue_ids: &[NodeId]) -> Self {
        let mut result = Self::default();
        for &id in cue_ids {
            if tree.node(id).is_some_and(|node| node.node_type == crate::nodes::CUE) {
                result.inputs.extend(tree.child_ids_slice(id));
            }
        }
        let mut stack: Vec<_> = tree.child_ids_slice(owner).iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            let Some(node) = tree.node(id).filter(|n| n.enabled) else {
                continue;
            };
            match node.node_type.as_str() {
                "golden.timeline.group" => stack.extend(tree.child_ids_slice(id).iter().rev()),
                "golden.timeline.curve" => {
                    let Some(parameter) = tree.find_child_by_decl_id(id, "value") else {
                        continue;
                    };
                    let Some(model) = tree.find_child_by_decl_id(id, "curve") else {
                        continue;
                    };
                    let Some(curve) = curve_from_snapshot(tree, model) else {
                        continue;
                    };
                    let mut keys = vec![model];
                    while let Some(key) = keys.pop() {
                        result.inputs.insert(key);
                        keys.extend(tree.child_ids_slice(key));
                    }
                    result.curves.push(CurveOutput {
                        parameter,
                        curve,
                        cursor: CurveCursor::new(),
                        last: None,
                        policy: policy(tree, id),
                    });
                }
                "golden.timeline.triggers" => {
                    let policy = policy(tree, id);
                    for &marker in tree.child_ids_slice(id) {
                        if !tree
                            .node(marker)
                            .is_some_and(|n| n.enabled && n.node_type == "golden.timeline.trigger")
                        {
                            continue;
                        }
                        let Some(time_id) = tree.find_child_by_decl_id(marker, "time_ms") else {
                            continue;
                        };
                        let Some(ParamValue::Float(time)) = tree.node(time_id).and_then(|n| n.param_value.as_ref())
                        else {
                            continue;
                        };
                        let Some(parameter) = tree.find_child_by_decl_id(marker, "fired") else {
                            continue;
                        };
                        result.inputs.insert(time_id);
                        result.outputs.insert(parameter);
                        result.triggers.push(Trigger {
                            time: super::nodes::nanos(*time),
                            parameter,
                            policy,
                        });
                    }
                }
                _ => continue,
            }
            if let Some(id) = tree.find_child_by_decl_id(id, "seek_policy") {
                result.inputs.insert(id);
            }
        }
        result.triggers.sort_by_key(|trigger| trigger.time);
        result
    }
    pub fn watches(&self, id: NodeId) -> bool {
        self.inputs.contains(&id)
    }
    pub fn sample(&mut self, source: NodeId, ctx: &mut ProcessCtx, time: u64, phase: SeekPhase) {
        for curve in &mut self.curves {
            if !curve.policy.applies(phase) {
                continue;
            }
            // The curve editor authors key positions in seconds.
            let value = curve
                .curve
                .sample_with_cursor(time as f64 / 1e9, &mut curve.cursor)
                .unwrap_or_default();
            if Some(value) != curve.last {
                ctx.set_param_feedback_from(source, curve.parameter, Some(ParamValue::Float(value)));
                curve.last = Some(value);
            }
        }
    }

    fn crossing(&self, span: Span) -> &[Trigger] {
        let first = self
            .triggers
            .partition_point(|t| t.time < span.from || (t.time == span.from && !span.include_start));
        let end = self.triggers.partition_point(|t| t.time <= span.to);
        &self.triggers[first.min(end)..end]
    }

    pub fn playback(&self, advance: &Advance, output: &mut TriggerQueue) {
        if self.triggers.is_empty() {
            return;
        }
        for run in &advance.runs {
            let hits = run
                .spans
                .iter()
                .flat_map(|&span| self.crossing(span))
                .map(|hit| hit.parameter)
                .collect();
            output.enqueue(hits, u128::from(run.repetitions));
        }
    }

    pub fn seek(&self, from: u64, to: u64, admitted: impl Fn(SeekPolicy) -> bool, output: &mut TriggerQueue) {
        if from == to {
            return;
        }
        let hits = if from < to {
            self.crossing(Span {
                from,
                to,
                include_start: false,
            })
            .iter()
            .filter(|e| admitted(e.policy))
            .map(|e| e.parameter)
            .collect()
        } else {
            let start = self.triggers.partition_point(|t| t.time < to);
            let end = self.triggers.partition_point(|t| t.time < from);
            self.triggers[start..end]
                .iter()
                .rev()
                .filter(|e| admitted(e.policy))
                .map(|e| e.parameter)
                .collect()
        };
        output.enqueue(hits, 1);
    }
}

/// Keep late loop crossings in transport order. Even a nanosecond loop is represented
/// by a repeat count. Downstream Golden parameters receive individual trigger events.
#[derive(Default)]
pub(crate) struct TriggerQueue {
    runs: VecDeque<TriggerRun>,
}

struct TriggerRun {
    cycle: Vec<NodeId>,
    next: usize,
    remaining: u128,
}

impl TriggerQueue {
    fn enqueue(&mut self, events: Vec<NodeId>, repetitions: u128) {
        if events.is_empty() || repetitions == 0 {
            return;
        }
        let count = events.len() as u128 * repetitions;
        if let Some(tail) = self.runs.back_mut() {
            let period = tail.cycle.len();
            let start = (tail.next + (tail.remaining % period as u128) as usize) % period;
            if (repetitions == 1 || events.len().is_multiple_of(period))
                && events
                    .iter()
                    .zip(tail.cycle.iter().cycle().skip(start))
                    .all(|(a, b)| a == b)
            {
                tail.remaining += count;
                return;
            }
        }
        self.runs.push_back(TriggerRun {
            cycle: events,
            next: 0,
            remaining: count,
        });
    }

    pub fn pending(&self) -> bool {
        !self.runs.is_empty()
    }

    pub fn retain_active(&mut self, layers: &Layers) {
        for run in std::mem::take(&mut self.runs) {
            if run.cycle.iter().all(|id| layers.outputs.contains(id)) {
                self.runs.push_back(run);
                continue;
            }
            let period = run.cycle.len();
            let rotated = run.cycle.iter().cycle().skip(run.next);
            let active = |length| {
                rotated
                    .clone()
                    .take(length)
                    .filter(|id| layers.outputs.contains(id))
                    .copied()
                    .collect()
            };
            self.enqueue(active(period), run.remaining / period as u128);
            self.enqueue(active((run.remaining % period as u128) as usize), 1);
        }
    }

    pub fn publish(&mut self, mut fire: impl FnMut(NodeId)) {
        // Leave capacity in the engine's event queue for other nodes. Carry every
        // remaining repetition into the next update, including after a pause cue.
        let mut budget = 1024;
        while budget > 0 {
            let Some(run) = self.runs.front_mut() else { break };
            let take = run.remaining.min(budget as u128) as usize;
            for id in run.cycle.iter().cycle().skip(run.next).take(take) {
                fire(*id);
            }
            run.next = (run.next + take) % run.cycle.len();
            run.remaining -= take as u128;
            budget -= take;
            if run.remaining == 0 {
                self.runs.pop_front();
            }
        }
    }
}

#[cfg(test)]
#[path = "../tests/support/trigger_queue.rs"]
mod tests;
