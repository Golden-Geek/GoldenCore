//! Piecewise linear cue retiming. Read the committed coordinates and the proposed
//! coordinates together, once per transaction, before changing any parameter.
use super::{BlockNode, CLIP_LAYER, ClipNode, CueNode, GROUP, SequenceNode};
use golden_core::{
    edit::Edit,
    engine::Engine,
    node::{Node, NodeId, ParameterValidationContext},
    parameter::{ParamValue, ParameterEventBehaviour},
};

type Changes = Vec<(NodeId, ParamValue)>;

fn children<'a>(
    node: &'a dyn Node,
    get: impl Fn(NodeId) -> Option<&'a dyn Node>,
) -> impl Iterator<Item = &'a dyn Node> {
    let mut next = node.node_data().first_child;
    std::iter::from_fn(move || {
        let child = get(next?)?;
        next = child.node_data().next_sibling;
        Some(child)
    })
}

/// Prepare one normal or ripple gesture sample. Apply the returned edit inside
/// the caller's history group. The same companion logic handles Inspector edits.
pub fn cue_move<T: Node>(engine: &Engine<T>, cue: NodeId, time_ms: f64, ripple: bool) -> Result<Edit, String> {
    let get = |id| engine.nodes.get(id).map(|node| node as &dyn Node);
    let cue = get(cue)
        .and_then(|n| n.as_any().downcast_ref::<CueNode>())
        .ok_or("Expected a cue")?;
    let manager = cue.node_data().parent.and_then(get).ok_or("Missing cue manager")?;
    let sequence = manager
        .node_data()
        .parent
        .and_then(get)
        .and_then(|n| n.as_any().downcast_ref::<SequenceNode>())
        .filter(|s| s.cue_manager_id() == Some(manager.id()))
        .ok_or("Missing cue sequence")?;
    if !time_ms.is_finite() || time_ms < 0. {
        return Err("Cue time must be finite and nonnegative".into());
    }
    let grid = Grid(f64::from(sequence.fps()));
    let frame = grid.frames(time_ms);
    let mut values = vec![(cue.time_ms.id(), ParamValue::Float(grid.ms(frame)))];
    if ripple {
        let from = grid.frames(cue.time_ms.get());
        let delta = frame - from;
        for other in children(manager, get).filter_map(|n| n.as_any().downcast_ref::<CueNode>()) {
            let at = grid.frames(other.time_ms.get());
            if at > from {
                values.push((other.time_ms.id(), ParamValue::Float(grid.ms(at + delta))));
            }
        }
        let end = grid.frames(sequence.duration_ms.get()) + delta;
        values.push((sequence.duration_ms.id(), ParamValue::Float(grid.ms(end))));
    }
    Ok(Edit::SetParamsAtomic {
        values,
        behaviour: ParameterEventBehaviour::Append,
    })
}

#[derive(Clone, Copy)]
struct Grid(f64);

impl Grid {
    fn frames(self, ms: f64) -> f64 {
        (ms * self.0 / 1000.).round()
    }
    fn ms(self, frames: f64) -> f64 {
        frames * 1000. / self.0
    }

    fn coordinate(self, change: &ParameterValidationContext<'_>, id: NodeId, old_ms: f64) -> Anchor {
        let before = self.frames(old_ms);
        let after = match change.proposed_value(id) {
            Some(ParamValue::Float(ms)) => self.frames(*ms),
            _ => before,
        };
        Anchor { before, after }
    }
}

#[derive(Clone, Copy)]
struct Anchor {
    before: f64,
    after: f64,
}

struct Intervals {
    grid: Grid,
    anchors: Vec<Anchor>,
    end: Anchor,
}

impl Intervals {
    fn new(grid: Grid, mut anchors: Vec<Anchor>, end: Anchor) -> Result<Self, String> {
        anchors.sort_by(|a, b| a.before.total_cmp(&b.before).then(a.after.total_cmp(&b.after)));
        if anchors.iter().any(|a| a.after > end.after) {
            return Err("A cue would lie beyond the sequence end".into());
        }
        if anchors
            .windows(2)
            .any(|p| p[0].after > p[1].after || (p[0].after == p[1].after && p[0].before != p[1].before))
        {
            return Err("Keep at least one frame between cues".into());
        }
        // A newly inserted/duplicated marker can coincide with another cue.
        // Keep the stationary anchor when splitting them in either direction.
        // A marker returning from outside the timeline is a new anchor too.
        anchors.retain(|a| a.before <= end.before);
        anchors.dedup_by(|other, kept| {
            if other.before != kept.before {
                return false;
            }
            if other.after == other.before {
                *kept = *other;
            }
            true
        });
        if anchors.first().is_none_or(|a| a.before > 0.) {
            anchors.insert(0, Anchor { before: 0., after: 0. });
        }
        if anchors.last().is_none_or(|a| a.before < end.before) {
            anchors.push(end);
        }
        Ok(Self { grid, anchors, end })
    }

    // Exact boundaries belong to their cue. The surrounding identities are
    // resolved anew after insert/remove, so structure edits never retime clips.
    fn project(&self, old_frame: f64, residual_ms: f64) -> (f64, f64) {
        let t = old_frame + residual_ms * self.grid.0 / 1000.;
        let index = self.anchors.partition_point(|a| a.before < t);
        let frame = match (index, self.anchors.get(index)) {
            (_, None) => self.anchors.last().unwrap().after,
            (0, Some(first)) => first.after,
            (_, Some(right)) => {
                let left = self.anchors[index - 1];
                if right.after - right.before == left.after - left.before {
                    return (old_frame + (left.after - left.before), residual_ms);
                }
                let fraction = (t - left.before) / (right.before - left.before);
                left.after + fraction * (right.after - left.after)
            }
        };
        let snapped = frame.round();
        let delta = self.grid.ms(frame - snapped);
        (snapped, if delta.abs() < 1e-9 { 0. } else { delta })
    }

    fn retime(&self, clip: &ClipNode, block: &BlockNode, edits: &mut Changes) -> Result<(), String> {
        let old_start = self.grid.frames(block.start_ms.get());
        let old_length = self.grid.frames(block.length_ms.get()).max(1.);
        let old_end = old_start + old_length;
        if !clip.follows_cues() || old_end > self.end.before {
            if old_end > self.end.after && self.end.after < self.end.before {
                return Err("The new duration would truncate a clip with absolute timing".into());
            }
            return Ok(());
        }
        let (start, start_error) = self.project(old_start, clip.start_residual_ms.get());
        let (end, end_error) = self.project(old_end, clip.end_residual_ms.get());
        if end <= start {
            return Err("Cue movement would shorten a clip to less than one frame".into());
        }
        for (id, value, old) in [
            (block.start_ms.id(), self.grid.ms(start), block.start_ms.get()),
            (block.length_ms.id(), self.grid.ms(end - start), block.length_ms.get()),
            (clip.start_residual_ms.id(), start_error, clip.start_residual_ms.get()),
            (clip.end_residual_ms.id(), end_error, clip.end_residual_ms.get()),
        ] {
            if value != old {
                edits.push((id, ParamValue::Float(value)));
            }
        }
        Ok(())
    }
}

pub(super) fn companions(sequence: &SequenceNode, change: &ParameterValidationContext<'_>) -> Result<Changes, String> {
    let duration = sequence.duration_ms.id();
    let Some(manager) = sequence.cue_manager_id().and_then(|id| change.node(id)) else {
        return Ok(Vec::new());
    };
    if change.parameter != duration {
        if change.is_proposed(duration) {
            return Ok(Vec::new());
        }
        let Some(parent) = change
            .node(change.parameter)
            .and_then(|n| n.node_data().parent)
            .and_then(|id| change.node(id))
        else {
            return Ok(Vec::new());
        };
        if parent.node_data().parent != Some(manager.id())
            || !parent
                .as_any()
                .downcast_ref::<CueNode>()
                .is_some_and(|cue| cue.time_ms.id() == change.parameter)
        {
            return Ok(Vec::new());
        }
    }
    let mut layers = Vec::new();
    let mut stack: Vec<&dyn Node> = vec![sequence];
    while let Some(parent) = stack.pop() {
        for node in children(parent, |id| change.node(id)) {
            if node.get_type() == GROUP {
                stack.push(node);
            } else if node.get_type() == CLIP_LAYER.node_type {
                layers.push(node);
            }
        }
    }
    if layers.is_empty() && sequence.timeline_binding().is_none() {
        return Ok(Vec::new());
    }
    if change.is_proposed(sequence.fps.id()) {
        return Err("Change frame rate separately from cue timing".into());
    }
    let grid = Grid(f64::from(sequence.fps()));
    let end = grid.coordinate(change, duration, sequence.duration_ms.get());
    let mut anchors = Vec::new();
    let mut leader = change.is_proposed(duration);
    for cue in children(manager, |id| change.node(id)).filter_map(|n| n.as_any().downcast_ref::<CueNode>()) {
        let id = cue.time_ms.id();
        if change.is_proposed(id) && !leader {
            if id != change.parameter {
                return Ok(Vec::new());
            }
            leader = true;
        }
        anchors.push(grid.coordinate(change, id, cue.time_ms.get()));
    }
    if end.before == end.after && anchors.iter().all(|a| a.before == a.after) {
        return Ok(Vec::new());
    }
    let intervals = Intervals::new(grid, anchors, end)?;
    let mut edits = Vec::new();
    for layer in layers {
        for clip in children(layer, |id| change.node(id)).filter_map(|n| n.as_any().downcast_ref::<ClipNode>()) {
            let block = clip
                .timing_id()
                .and_then(|id| change.node(id))
                .and_then(|n| n.as_any().downcast_ref::<BlockNode>())
                .ok_or("Missing clip timing")?;
            intervals.retime(clip, block, &mut edits)?;
        }
    }
    Ok(edits)
}

// Editing a displayed boundary establishes a new exact position. No source
// offset, fade or other payload edit may detach or resnap the clip.
pub(super) fn manual_edit(clip: &ClipNode, change: &ParameterValidationContext<'_>) -> Changes {
    let Some(block) = clip
        .timing_id()
        .and_then(|id| change.node(id))
        .and_then(|n| n.as_any().downcast_ref::<BlockNode>())
    else {
        return Vec::new();
    };
    let start = (change.parameter == block.start_ms.id() && *change.value != ParamValue::Float(block.start_ms.get()))
        || (change.parameter == clip.follow_cues.id() && *change.value != ParamValue::Bool(clip.follows_cues()));
    let end = start
        || (change.parameter == block.length_ms.id() && *change.value != ParamValue::Float(block.length_ms.get()));
    clip.reset_precision(start, end)
}
