//! Sequence time in the document is expressed in milliseconds, except curve keys (seconds).
use golden_core::{
    engine::ProjectNodeRecord,
    node::{DeclId, NodeId, ParameterValidationContext},
    parameter::ParamValue,
};
use std::borrow::Cow;

const SEQUENCE: &str = "golden.timeline.sequence";

#[derive(Clone, Copy)]
struct Field {
    units: f64,
    minimum_frames: f64,
}

fn field(parent: &str, name: &str) -> Option<Field> {
    let (units, minimum_frames) = match (parent, name) {
        (SEQUENCE, "duration_ms") | ("golden.timeline.block", "length_ms") => (1000., 1.),
        (SEQUENCE, "position_ms" | "preview_position_ms")
        | ("golden.timeline.block", "start_ms" | "offset_ms" | "fade_in_ms" | "fade_out_ms")
        | ("golden.timeline.cue" | "golden.timeline.trigger", "time_ms") => (1000., 0.),
        ("animation_curve_key", "position") => (1., 0.),
        _ => return None,
    };
    Some(Field { units, minimum_frames })
}

impl Field {
    fn snap(self, value: f64, fps: f64) -> f64 {
        (value * fps / self.units).round().max(self.minimum_frames) * self.units / fps
    }
}

fn owned_field(change: &ParameterValidationContext<'_>, owner: NodeId, id: NodeId) -> Option<Field> {
    let node = change.node(id)?;
    let parent = change.node(node.node_data().parent?)?;
    let field = field(parent.get_type(), &node.node_data().meta.decl_id.0)?;
    if parent.get_type() == "animation_curve_key" {
        let curve = change.node(parent.node_data().parent?)?;
        if curve.get_type() != "animation_curve"
            || change.node(curve.node_data().parent?)?.get_type() != "golden.timeline.curve"
        {
            return None;
        }
    }
    let mut ancestor = parent;
    while ancestor.get_type() != SEQUENCE {
        ancestor = change.node(ancestor.node_data().parent?)?;
    }
    (ancestor.id() == owner).then_some(field)
}

pub(super) fn normalize(change: &ParameterValidationContext<'_>, owner: NodeId, fps: f64) -> Option<ParamValue> {
    let ParamValue::Float(value) = *change.value else {
        return None;
    };
    let next = owned_field(change, owner, change.parameter)?.snap(value, fps);
    (next != value).then_some(ParamValue::Float(next))
}

pub(super) fn retime(change: &ParameterValidationContext<'_>, owner: NodeId, fps: f64) -> Vec<(NodeId, ParamValue)> {
    let mut edits = Vec::new();
    let mut pending = Vec::from_iter(change.node(owner).and_then(|n| n.node_data().first_child));
    while let Some(id) = pending.pop() {
        let Some(node) = change.node(id) else { continue };
        pending.extend(node.node_data().next_sibling);
        if node.get_type() == SEQUENCE {
            continue;
        }
        // A new frame grid makes the previous grid's subframe offsets obsolete.
        if let Some(clip) = node.as_any().downcast_ref::<crate::nodes::ClipNode>() {
            edits.extend(clip.reset_precision(true, true));
        }
        if let Some(field) = owned_field(change, owner, id) {
            if !change.is_proposed(id)
                && !matches!(
                    node.node_data().meta.decl_id.0.as_str(),
                    "preview_position_ms" | "position_ms"
                )
                && let Some(ParamValue::Float(value)) = change.parameter_value(id)
            {
                let next = field.snap(value, fps);
                if next != value {
                    edits.push((id, ParamValue::Float(next)));
                }
            }
        } else if node.engine_param_snapshot().is_none() {
            pending.extend(node.node_data().first_child);
        }
    }
    edits
}

// An absolute frame calculation preserves phase at fractional rates. Half a nanosecond
// accounts for rounding frame boundaries to the integer transport clock.
pub(super) fn displayed_ms(nanos: u64, fps: f64) -> f64 {
    (((nanos as f64 + 0.5) * fps / 1e9).floor() * 1000.) / fps
}

pub(super) fn migrate(children: &[ProjectNodeRecord]) -> Result<Cow<'_, [ProjectNodeRecord]>, String> {
    let name = |r: &ProjectNodeRecord| {
        r.meta
            .decl_id
            .as_ref()
            .map(|d| d.0.as_str().to_owned())
            .unwrap_or_default()
    };
    let lookup = |key| children.iter().find(|r| name(r) == key);
    let read = |r: &ProjectNodeRecord, variant: &str| r.data.as_ref()?.get("value")?.get(variant)?.as_f64();
    let num = lookup("frame_rate_numerator");
    let den = lookup("frame_rate_denominator");
    let legacy = num.is_some() || den.is_some();
    let authored = lookup("fps");
    let previous_float = authored.and_then(|r| read(r, "Float"));
    let fps = authored
        .and_then(|r| read(r, "Int"))
        .or(previous_float)
        .unwrap_or_else(|| {
            if legacy {
                num.and_then(|r| read(r, "Int")).unwrap_or(30.) / den.and_then(|r| read(r, "Int")).unwrap_or(1.)
            } else {
                60.
            }
        });
    if !fps.is_finite() || fps <= 0. {
        return Err("invalid Sequence FPS".into());
    }
    let fps = fps.round().clamp(1., 1000.);
    let mut result = Cow::Borrowed(children);
    if legacy || previous_float.is_some() {
        let list = result.to_mut();
        list.retain(|r| !matches!(name(r).as_str(), "frame_rate_numerator" | "frame_rate_denominator"));
        if previous_float.is_some() || authored.is_none() {
            let mut record = authored.or(num).or(den).unwrap().clone();
            record.meta = Default::default();
            record.meta.decl_id = Some(DeclId("fps".into()));
            record.data = Some(serde_json::json!({"value":{"Int":fps as i32}}));
            if let Some(existing) = list.iter_mut().find(|r| name(r) == "fps") {
                *existing = record;
            } else {
                list.push(record);
            }
        }
    }
    fn align(record: &ProjectNodeRecord, parent: &str, curve_layer: bool, fps: f64) -> Option<ProjectNodeRecord> {
        if record.node_type == SEQUENCE {
            return None;
        }
        let key = record.meta.decl_id.as_ref().map(|d| d.0.as_str()).unwrap_or("");
        let mut updated = None;
        if (parent != "animation_curve_key" || curve_layer)
            && let Some(field) = field(parent, key)
            && let Some(value) = record
                .data
                .as_ref()
                .and_then(|d| d.pointer("/value/Float"))
                .and_then(|v| v.as_f64())
        {
            let next = field.snap(value, fps);
            if next != value {
                let mut copy = record.clone();
                copy.data.as_mut().unwrap()["value"]["Float"] = next.into();
                updated = Some(copy);
            }
        }
        let in_curve = match record.node_type.as_str() {
            "animation_curve" => parent == "golden.timeline.curve",
            "animation_curve_key" => curve_layer,
            _ => false,
        };
        for (i, child) in record.children.iter().enumerate() {
            if let Some(child) = align(child, &record.node_type, in_curve, fps) {
                updated.get_or_insert_with(|| record.clone()).children[i] = child;
            }
        }
        updated
    }
    for i in 0..result.len() {
        if let Some(record) = align(&result[i], SEQUENCE, false, fps) {
            result.to_mut()[i] = record;
        }
    }
    Ok(result)
}

pub(super) fn align_structure(ctx: &mut golden_core::process_ctx::ProcessCtx, owner: NodeId, fps: f64) {
    let Some(tree) = ctx.tree_snapshot() else { return };
    let mut pending = vec![owner];
    let mut values = Vec::new();
    while let Some(parent) = pending.pop() {
        let Some(node) = tree.node(parent) else { continue };
        if parent != owner && node.node_type == SEQUENCE {
            continue;
        }
        if node.node_type == "animation_curve"
            && !node
                .parent
                .and_then(|id| tree.node(id))
                .is_some_and(|p| p.node_type == "golden.timeline.curve")
        {
            continue;
        }
        for &id in tree.child_ids_slice(parent) {
            let Some(child) = tree.node(id) else { continue };
            if child.param_value.is_none() {
                pending.push(id);
                continue;
            }
            if matches!(child.decl_id.as_str(), "position_ms" | "preview_position_ms") {
                continue;
            }
            if let Some(field) = field(&node.node_type, &child.decl_id)
                && let Some(ParamValue::Float(value)) = child.param_value
            {
                let next = field.snap(value, fps);
                if next != value {
                    values.push((id, ParamValue::Float(next)));
                }
            }
        }
    }
    if !values.is_empty() {
        ctx.edits.push(golden_core::edit::Edit::SetParamsAtomic {
            values,
            behaviour: golden_core::parameter::ParameterEventBehaviour::Append,
        });
    }
}
