//! Golden document nodes. Products may supply their own catalog of layer factories
//! and embed the same timing nodes in specialized block types.

use golden_core::{
    edit::NodeTree,
    node,
    node::{Node, NodeReference, NodeUserPermissions, UserContainerRules, UserCreatableItem, UserItemCreationContext},
    parameter::{Enum, ParamValue, ParameterEnumOption, ReferenceRoot, ReferenceTargetKind},
};

use crate::{
    Block, Cue, CueAction, SeekPhase, SeekPolicy, Sequence,
    extensions::TimelineBinding,
    layers::{Layers, TriggerQueue},
};
use golden_core::node::NodeId;
use golden_core::node::curve::CurveNode;
use golden_core::process_ctx::{ProcessCtx, ProcessTreeSnapshot};
use golden_time::{Clock, SystemClock};
use std::{sync::Arc, time::Instant};

mod retiming;
pub use retiming::cue_move;

fn editable() -> NodeUserPermissions {
    NodeUserPermissions {
        can_edit_name: true,
        can_edit_color: true,
        can_remove_and_duplicate: true,
        ..Default::default()
    }
}

fn options(names: &[&str]) -> Vec<ParameterEnumOption> {
    names
        .iter()
        .enumerate()
        .map(|(index, name)| ParameterEnumOption {
            variant_id: (*name).into(),
            value: ParamValue::Enum((*name).into()),
            label: (*name).into(),
            tags: Vec::new(),
            ordering: Some(index as i32),
        })
        .collect()
}

pub(crate) fn nanos(ms: f64) -> u64 {
    (ms * 1_000_000.0).round() as u64
}

/// A product supplies these alongside the generic factories it wants to expose.
#[derive(Clone, Copy)]
pub struct LayerFactory {
    pub node_type: &'static str,
    pub label: &'static str,
    pub create: fn() -> Box<dyn Node>,
}

pub const LAYER_KIND: &str = "golden.timeline.layer";
pub(crate) const CUE: &str = "golden.timeline.cue";
const GROUP: &str = "golden.timeline.group";
const BLOCK: &str = "golden.timeline.block";

fn layer_choices(catalog: &[LayerFactory]) -> Vec<UserCreatableItem> {
    std::iter::once(UserCreatableItem::new(GROUP, GROUP, "Layer Group"))
        .chain(
            catalog
                .iter()
                .map(|entry| UserCreatableItem::new(entry.node_type, LAYER_KIND, entry.label)),
        )
        .collect()
}

fn make_layer(catalog: &'static [LayerFactory], kind: &str) -> Option<Box<dyn Node>> {
    if kind == GROUP {
        let mut group = GroupNode::new();
        group.catalog = catalog;
        return Some(Box::new(group));
    }
    catalog
        .iter()
        .find(|entry| entry.node_type == kind)
        .map(|entry| (entry.create)())
}

#[node("golden.timeline.sequence", label = "Sequence", user_permissions = editable())]
#[children(
    duration_ms: f64 = 30000.0 [0.000001..9000000000000.0] (label = "Duration", widget = "time", unit = "ms", constraint_policy = "reject");
    looping: bool = false (label = "Loop");
    fps: i32 = 60 [1..1000] (label = "FPS", widget = "number_field", constraint_policy = "reject");
    play: ParamValue = ParamValue::Trigger() (label = "Play");
    pause: ParamValue = ParamValue::Trigger() (label = "Pause");
    stop: ParamValue = ParamValue::Trigger() (label = "Stop");
    previous_cue: ParamValue = ParamValue::Trigger() (label = "Previous Cue");
    next_cue: ParamValue = ParamValue::Trigger() (label = "Next Cue");
    position_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Position", widget = "time", unit = "ms", transient_value = true);
    preview_position_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Preview Position", show_in_nested_inspector = false, show_in_inspector_content = false, widget = "time", unit = "ms", transient_value = true);
    cancel_preview: ParamValue = ParamValue::Trigger() (label = "Cancel Position Preview", show_in_nested_inspector = false, show_in_inspector_content = false);
    playing: bool = false (label = "Playing", read_only = true);
    node cues: CueManagerNode = CueManagerNode::new() (label = "Cues", can_be_disabled = false);
)]
pub struct SequenceNode {
    #[state(default = None::<Box<TimelineBinding>>, persist)]
    binding: Option<Box<TimelineBinding>>,
    #[state(default = GENERIC_LAYERS)]
    catalog: &'static [LayerFactory],
    #[state(default = &[])]
    companion_layers: &'static [LayerFactory],
    #[state(default = SystemClock::new())]
    clock: SystemClock,
    #[state(default = crate::Transport::default())]
    transport: crate::Transport,
    #[state(default = None)]
    score: Option<Arc<Sequence>>,
    #[state(default = None)]
    last_seek: Option<golden_core::engine::EngineTime>,
    #[state(default = None)]
    last_transport_input: Option<golden_core::engine::EngineTime>,
    #[state(default = Layers::default())]
    layers: Layers,
    #[state(default = None)]
    position_preview: Option<PositionPreview>,
    #[state(default = false)]
    trigger_overload: bool,
    #[state(default = TriggerQueue::default())]
    pending: TriggerQueue,
}

struct PositionPreview {
    origin: u64,
    resume: bool,
}

/// An independent reader of a Sequence's transport and authored cues. Clone the cursor
/// for separate consumers. Each can sample consecutive presentation instants on its own
/// thread without touching the document or dispatching cue events.
#[derive(Clone)]
pub struct PlaybackCursor {
    clock: SystemClock,
    transport: crate::Transport,
    score: Arc<Sequence>,
}

impl PlaybackCursor {
    pub fn sample_at(&mut self, instant: Instant) -> Result<u64, golden_time::TimeError> {
        self.transport.sample_at(self.clock.monotonic_at(instant)?, &self.score)
    }

    pub fn is_playing(&self) -> bool {
        self.transport.is_playing()
    }
}

impl SequenceNode {
    /// Create a timeline whose cue, layer and clip schemas come from a package.
    pub fn with_binding(binding: TimelineBinding) -> Self {
        let mut node = Self::new();
        node.binding = Some(Box::new(binding));
        node
    }

    pub fn timeline_binding(&self) -> Option<&TimelineBinding> {
        self.binding.as_deref()
    }

    pub fn with_layers(catalog: &'static [LayerFactory]) -> Self {
        let mut node = Self::new();
        node.catalog = catalog;
        node
    }

    /// Also offer these host-provided layers when a package owns the clip schema.
    /// Hosts should use the same factories when restoring an existing sequence.
    pub fn with_companion_layers(mut self, layers: &'static [LayerFactory]) -> Self {
        self.companion_layers = layers;
        self
    }

    pub fn compile(&self, cues: Vec<Cue>) -> Result<Sequence, &'static str> {
        Sequence::new(nanos(self.duration_ms.get()), self.looping.get(), cues)
    }

    pub fn fps(&self) -> u32 {
        self.fps.get() as u32
    }

    pub fn cue_manager_id(&self) -> Option<NodeId> {
        self.cues.current_id()
    }

    pub fn position_ns(&self) -> u64 {
        self.frame_position_ns(self.transport.position())
    }

    /// The latest external transport command, including an in-flight scrub.
    pub fn last_transport_input(&self) -> Option<golden_core::engine::EngineTime> {
        self.last_transport_input
    }

    pub fn frame_position_ns(&self, position: u64) -> u64 {
        nanos(crate::frames::displayed_ms(position, f64::from(self.fps.get())))
    }

    pub fn playback_cursor(&self) -> Option<PlaybackCursor> {
        Some(PlaybackCursor {
            clock: self.clock.clone(),
            transport: self.transport.clone(),
            score: self.score.clone()?,
        })
    }

    fn is_command(&self, id: NodeId) -> bool {
        [
            self.play.id(),
            self.pause.id(),
            self.stop.id(),
            self.previous_cue.id(),
            self.next_cue.id(),
            self.position_ms.id(),
            self.preview_position_ms.id(),
            self.cancel_preview.id(),
        ]
        .contains(&id)
    }

    fn refresh_score(&mut self, snapshot: Option<&ProcessTreeSnapshot>) {
        if self.score.is_some() {
            return;
        }
        let Some(tree) = snapshot else { return };
        let cue_ids = self.cue_manager_id().map_or(&[][..], |id| tree.child_ids_slice(id));
        let cues = cue_ids
            .iter()
            .filter_map(|&id| {
                let node = tree.node(id)?;
                if node.node_type != CUE || !node.enabled {
                    return None;
                }
                let value = |key| {
                    tree.find_child_by_decl_id(id, key)
                        .and_then(|id| tree.node(id))?
                        .param_value
                        .as_ref()
                };
                let ParamValue::Float(time) = value("time_ms")? else {
                    return None;
                };
                let action = match value("action") {
                    Some(ParamValue::Enum(kind)) if kind == "Pause" => CueAction::Pause,
                    Some(ParamValue::Enum(kind)) if kind == "Jump" => match value("target") {
                        Some(ParamValue::Reference(target)) => CueAction::Jump(target.uuid.0),
                        _ => CueAction::Marker,
                    },
                    _ => CueAction::Marker,
                };
                Some(Cue {
                    id: node.uuid.0,
                    time: nanos(*time),
                    action,
                })
            })
            .collect();
        self.layers = Layers::compile(tree, self.id(), cue_ids);
        self.pending.retain_active(&self.layers);
        self.score = self.compile(cues).ok().map(Arc::new);
    }

    fn publish(&self, ctx: &mut ProcessCtx) {
        let ms = crate::frames::displayed_ms(self.transport.position(), f64::from(self.fps.get()));
        if self.position_ms.get() != ms {
            ctx.edits.push_from(
                self.id(),
                golden_core::edit::Edit::SetParamFeedback {
                    node: self.position_ms.id(),
                    value: Some(ParamValue::Float(ms)),
                    expected_input: self.last_seek,
                    guard: None,
                },
            );
        }
        if self.playing.get() != self.transport.is_playing() {
            ctx.set_param_feedback_from(
                self.id(),
                self.playing.id(),
                Some(ParamValue::Bool(self.transport.is_playing())),
            );
        }
    }

    fn observe(&mut self, ctx: &mut ProcessCtx, command: Option<(NodeId, ParamValue)>) {
        self.refresh_score(ctx.tree_snapshot());
        let Some(score) = &self.score else { return };
        let Ok(now) = self.clock.now() else { return };
        let Ok(step) = self.transport.advance(now, score) else {
            return;
        };
        if step.cue_cycle {
            ctx.set_node_warning_with(
                self.id(),
                Some("cue-cycle"),
                "Paused at a cue jump cycle with no elapsed time.",
                None,
            );
        }
        let source = self.id();
        self.layers.playback(&step, &mut self.pending);
        let mut phase = if self.transport.is_playing() || !step.runs.is_empty() {
            SeekPhase::Playback
        } else {
            SeekPhase::Commit
        };
        if let Some((id, value)) = command {
            let from = self.transport.position();
            if id == self.preview_position_ms.id() || id == self.position_ms.id() {
                if let ParamValue::Float(ms) = value {
                    if id == self.preview_position_ms.id() && self.position_preview.is_none() {
                        self.position_preview = Some(PositionPreview {
                            origin: from,
                            resume: self.transport.is_playing(),
                        });
                        let _ = self.transport.pause(now, score);
                    }
                    self.transport.seek(nanos(ms), now, score);
                    let to = self.transport.position();
                    if id == self.preview_position_ms.id() {
                        self.layers.seek(from, to, |p| p == SeekPolicy::Live, &mut self.pending);
                        phase = SeekPhase::Drag;
                    } else {
                        self.last_seek = ctx.current_event().map(|event| event.time);
                        let preview = self.position_preview.take();
                        if let Some(origin) = preview.as_ref().map(|p| p.origin).filter(|&t| t != from) {
                            self.layers.seek(from, to, |p| p == SeekPolicy::Live, &mut self.pending);
                            self.layers
                                .seek(origin, to, |p| p == SeekPolicy::OnCommit, &mut self.pending);
                        } else {
                            self.layers
                                .seek(from, to, |p| p.applies(SeekPhase::Commit), &mut self.pending);
                        }
                        phase = SeekPhase::Commit;
                        if preview.is_some_and(|p| p.resume) {
                            self.transport.resume(now);
                        }
                    }
                }
            } else if id == self.cancel_preview.id() {
                if let Some(preview) = self.position_preview.take() {
                    self.transport.seek(preview.origin, now, score);
                    if preview.resume {
                        self.transport.resume(now);
                    }
                }
                phase = SeekPhase::Commit;
            } else if let Some(preview) = self
                .position_preview
                .as_mut()
                .filter(|_| id == self.play.id() || id == self.pause.id())
            {
                preview.resume = id == self.play.id();
                if preview.resume {
                    ctx.clear_node_warning(source, Some("cue-cycle"));
                }
                phase = SeekPhase::Drag;
            } else {
                self.position_preview = None;
                if id == self.play.id() {
                    ctx.clear_node_warning(source, Some("cue-cycle"));
                    self.transport.play(now, score);
                    phase = SeekPhase::Playback;
                } else if id == self.pause.id() {
                    let _ = self.transport.pause(now, score);
                } else if id == self.stop.id() {
                    self.transport.stop();
                    phase = SeekPhase::Commit;
                } else {
                    let cue = if id == self.previous_cue.id() {
                        score.previous_cue(from)
                    } else {
                        score.next_cue(from)
                    };
                    if let Some(cue) = cue {
                        self.transport.seek(cue.time, now, score);
                        self.layers
                            .seek(from, cue.time, |p| p.applies(SeekPhase::Commit), &mut self.pending);
                        phase = SeekPhase::Commit;
                    }
                }
            }
        } else if self.position_preview.is_some() {
            phase = SeekPhase::Drag;
        }
        // Keep a parked playhead on a real frame when pausing, cancelling a
        // running scrub, or switching the rate. Active clocks retain subframe phase.
        if !self.transport.is_playing() {
            let frame = self.frame_position_ns(self.transport.position());
            if frame != self.transport.position() {
                self.transport.seek(frame, now, score);
            }
        }
        self.pending.publish(|id| {
            ctx.set_param_from(
                source,
                id,
                ParamValue::Trigger(),
                golden_core::parameter::ParameterEventBehaviour::Append,
            )
        });
        if self.trigger_overload != self.pending.pending() {
            self.trigger_overload = self.pending.pending();
            if self.trigger_overload {
                ctx.set_node_warning_with(
                    source,
                    Some("trigger-overload"),
                    "Trigger delivery is catching up with playback.",
                    None,
                );
            } else {
                ctx.clear_node_warning(source, Some("trigger-overload"));
            }
        }
        self.layers.sample(source, ctx, self.position_ns(), phase);
        self.publish(ctx);
    }
}

#[node("golden.timeline.sequence", from_struct)]
impl Node for SequenceNode {
    fn normalize_parameter_change(
        &self,
        change: &golden_core::node::ParameterValidationContext<'_>,
    ) -> Result<Option<ParamValue>, String> {
        let fps = match change.proposed_value(self.fps.id()) {
            Some(ParamValue::Int(fps)) => f64::from(*fps),
            _ => f64::from(self.fps.get()),
        };
        Ok(crate::frames::normalize(change, self.id(), fps))
    }
    fn parameter_companion_changes(
        &self,
        change: &golden_core::node::ParameterValidationContext<'_>,
    ) -> Result<Vec<(NodeId, ParamValue)>, String> {
        if change.parameter == self.fps.id()
            && let ParamValue::Int(fps) = *change.value
            && fps != self.fps.get()
        {
            return Ok(crate::frames::retime(change, self.id(), f64::from(fps)));
        }
        retiming::companions(self, change)
    }
    fn project_migrate_children<'a>(
        &self,
        children: &'a [golden_core::engine::ProjectNodeRecord],
    ) -> Result<std::borrow::Cow<'a, [golden_core::engine::ProjectNodeRecord]>, String> {
        crate::frames::migrate(children)
    }
    fn init(&mut self, ctx: &mut ProcessCtx) {
        ctx.add_event_listener_subtree(self.id(), self.id(), u32::MAX);
    }
    fn execution_rule(&self) -> golden_core::engine::NodeExecutionRule {
        golden_core::engine::NodeExecutionRule::periodic(60).with_compiled_kernel("golden.timeline.sequence")
    }
    fn needs_update(&self) -> bool {
        self.transport.is_playing() || self.score.is_none() || self.pending.pending()
    }
    fn update_requires_tree_snapshot(&self) -> bool {
        self.score.is_none()
    }
    fn inbox_requires_tree_snapshot(&self, events: &golden_core::events::EventFrame) -> bool {
        use golden_core::events::EventKind::*;
        events.iter().any(|e| match &e.kind {
            ParamChanged { param, source, .. } => *source != Some(self.id()) && self.is_command(*param),
            ChildAdded { .. } | ChildMoved { .. } | ChildReplaced { .. } | NodeCreated { .. } => true,
            _ => false,
        })
    }
    fn update(&mut self, ctx: &mut ProcessCtx) {
        self.observe(ctx, None);
    }
    fn on_structure_changed(&mut self, ctx: &mut ProcessCtx) {
        crate::frames::align_structure(ctx, self.id(), f64::from(self.fps.get()));
        self.score = None;
    }
    fn on_meta_changed(&mut self, _: &mut ProcessCtx, _: NodeId, _: golden_core::node::NodeMetaPatch) {
        self.score = None;
    }
    fn on_param_change(&mut self, ctx: &mut ProcessCtx, id: NodeId, _: ParamValue) {
        use golden_core::events::EventKind;
        let Some(EventKind::ParamChanged { source, new_value, .. }) = ctx.current_event().map(|event| &event.kind)
        else {
            return;
        };
        if *source == Some(self.id()) || id == self.playing.id() {
            return;
        }
        if self.is_command(id) {
            self.last_transport_input = ctx.current_event().map(|event| event.time);
            self.observe(ctx, Some((id, new_value.clone())));
        } else if id == self.fps.id()
            || id == self.duration_ms.id()
            || id == self.looping.id()
            || self.layers.watches(id)
        {
            self.score = None;
        }
    }
    fn destroy(&mut self, _: &mut ProcessCtx) {
        self.score = None;
        self.last_seek = None;
        self.last_transport_input = None;
        self.layers = Layers::default();
        self.pending = TriggerQueue::default();
        self.position_preview = None;
        self.transport.stop();
    }
    fn on_effective_enabled_changed(&mut self, ctx: &mut ProcessCtx, enabled: bool) {
        if !enabled {
            self.pending = TriggerQueue::default();
            self.position_preview = None;
            self.transport.stop();
            self.publish(ctx);
        }
    }
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        if self.binding.is_some() {
            return Some(UserContainerRules::new(&[LAYER_KIND]));
        }
        Some(UserContainerRules::new(&[GROUP, LAYER_KIND]))
    }
    fn user_container_accepts_item(&self, item_type: &str, item_kind: &str) -> bool {
        if self.binding.is_some() {
            return item_kind == LAYER_KIND
                && (item_type == CLIP_LAYER.node_type
                    || self.companion_layers.iter().any(|entry| entry.node_type == item_type));
        }
        matches!(item_kind, GROUP | LAYER_KIND)
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        if let Some(binding) = self.timeline_binding() {
            return std::iter::once(UserCreatableItem::new(
                CLIP_LAYER.node_type,
                LAYER_KIND,
                binding.layer_label(),
            ))
            .chain(
                self.companion_layers
                    .iter()
                    .map(|entry| UserCreatableItem::new(entry.node_type, LAYER_KIND, entry.label)),
            )
            .collect();
        }
        layer_choices(self.catalog)
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        if self.binding.is_some() {
            return if kind == CLIP_LAYER.node_type {
                Some((CLIP_LAYER.create)())
            } else {
                self.companion_layers
                    .iter()
                    .find(|entry| entry.node_type == kind)
                    .map(|entry| (entry.create)())
            };
        }
        make_layer(self.catalog, kind)
    }
    fn create_user_item_tree_with_context(
        &self,
        kind: &str,
        context: &UserItemCreationContext<'_>,
    ) -> Option<NodeTree> {
        crate::extensions::create_item(self, kind, context)
    }
}

#[node("golden.timeline.group", label = "Layer Group", user_permissions = editable())]
pub struct GroupNode {
    #[state(default = GENERIC_LAYERS)]
    catalog: &'static [LayerFactory],
}
#[node("golden.timeline.group", from_struct)]
impl Node for GroupNode {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[GROUP, LAYER_KIND]))
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        layer_choices(self.catalog)
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        make_layer(self.catalog, kind)
    }
}

#[node("golden.timeline.cues", label = "Cues", user_permissions = NodeUserPermissions::none())]
pub struct CueManagerNode {}
#[node("golden.timeline.cues", from_struct)]
impl Node for CueManagerNode {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[CUE]))
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        vec![UserCreatableItem::new(CUE, CUE, "Cue")]
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        (kind == CUE).then(|| Box::new(CueNode::new()) as Box<dyn Node>)
    }
    fn create_user_item_tree_with_context(
        &self,
        kind: &str,
        context: &UserItemCreationContext<'_>,
    ) -> Option<NodeTree> {
        crate::extensions::create_item(self, kind, context)
    }
}

#[node("golden.timeline.cue", label = "Cue", user_permissions = editable())]
#[children(
    time_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Time", widget = "time", unit = "ms", constraint_policy = "reject");
    action: Enum = "Marker" (label = "Action", enum_options = options(&["Marker","Pause","Jump"]), constraint_policy = "reject");
    target: NodeReference = NodeReference::empty() (label = "Jump to Cue", reference_target_kind = ReferenceTargetKind::AnyNode,
        reference_root = ReferenceRoot::RelativeToOwner { path: vec!["..".into()] },
        reference_allowed_node_types = vec![CUE.into()], dependency = |node: &Self| node.action.get_ref().as_str() == "Jump");
)]
pub struct CueNode {}
#[node("golden.timeline.cue", from_struct)]
impl Node for CueNode {}
impl CueNode {
    pub fn cue(&self) -> Cue {
        let action = match self.action.get_ref().as_str() {
            "Pause" => CueAction::Pause,
            "Jump" => CueAction::Jump(self.target.get_ref().uuid.0),
            _ => CueAction::Marker,
        };
        Cue {
            id: self.node_data().meta.uuid.0,
            time: nanos(self.time_ms.get()),
            action,
        }
    }
}

#[node("golden.timeline.block", label = "Block", user_permissions = editable())]
#[children(
    start_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Start", widget = "time", unit = "ms", constraint_policy = "reject");
    length_ms: f64 = 1000.0 [0.000001..9000000000000.0] (label = "Length", widget = "time", unit = "ms", constraint_policy = "reject");
    offset_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Source Offset", widget = "time", unit = "ms", constraint_policy = "reject");
    fade_in_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Fade In", widget = "time", unit = "ms", constraint_policy = "reject");
    fade_out_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Fade Out", widget = "time", unit = "ms", constraint_policy = "reject");
)]
pub struct BlockNode {}
#[node("golden.timeline.block", from_struct)]
impl Node for BlockNode {}
impl BlockNode {
    pub fn block(&self) -> Block {
        let start = nanos(self.start_ms.get());
        // Round both absolute boundaries once so adjacent frame-aligned blocks meet.
        let end = nanos(self.start_ms.get() + self.length_ms.get());
        Block {
            id: self.node_data().meta.uuid.0,
            start,
            length: end.saturating_sub(start).max(1),
            source_offset: nanos(self.offset_ms.get()),
            fade_in: nanos(self.fade_in_ms.get()),
            fade_out: nanos(self.fade_out_ms.get()),
        }
    }
}

macro_rules! block_layer {
    ($name:ident, $kind:literal, $label:literal) => {
        #[node($kind, label = $label, user_permissions = editable())]
        #[children(
            seek_policy: Enum = "Live" (label = "Seek Behavior", enum_options = options(&["Live","OnCommit","OnPlayback"]), constraint_policy = "reject");
        )]
        pub struct $name {}
        #[node($kind, from_struct)]
        impl Node for $name {
            fn user_item_kind(&self) -> &str { LAYER_KIND }
            fn user_container_rules(&self) -> Option<UserContainerRules> { Some(UserContainerRules::new(&[BLOCK])) }
            fn user_creatable_items(&self) -> Vec<UserCreatableItem> { vec![UserCreatableItem::new(BLOCK, BLOCK, "Block")] }
            fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
                (kind == BLOCK).then(|| Box::new(BlockNode::new()) as Box<dyn Node>)
            }
        }
    }
}

block_layer!(VideoLayerNode, "golden.timeline.video", "Video Layer");
block_layer!(AudioLayerNode, "golden.timeline.audio", "Audio Layer");

/// Opt in by including this factory and the two clip node variants in the host.
/// A clip may carry an arbitrary payload alongside its standard block timing.
pub const CLIP_LAYER: LayerFactory = LayerFactory {
    node_type: "golden.timeline.clips",
    label: "Clip Layer",
    create: || Box::new(ClipLayerNode::new()),
};
pub const CLIP: &str = "golden.timeline.clip";

#[node("golden.timeline.clips", label = "Clip Layer", user_permissions = editable(), can_be_disabled = true)]
pub struct ClipLayerNode {}
#[node("golden.timeline.clips", from_struct)]
impl Node for ClipLayerNode {
    fn user_item_kind(&self) -> &str {
        LAYER_KIND
    }
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[CLIP]))
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        vec![UserCreatableItem::new(CLIP, CLIP, "Clip")]
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        (kind == CLIP).then(|| Box::new(ClipNode::new()) as Box<dyn Node>)
    }
    fn create_user_item_tree_with_context(
        &self,
        kind: &str,
        context: &UserItemCreationContext<'_>,
    ) -> Option<NodeTree> {
        crate::extensions::create_item(self, kind, context)
    }
}

fn clip_timing() -> BlockNode {
    let mut node = BlockNode::new();
    node.node_data_mut().meta.user_permissions = NodeUserPermissions::none();
    node
}

// Keep the rounding error of each endpoint in the document. Repeated live edits
// and reopening a project must preserve fractions smaller than one display frame.
#[node("golden.timeline.clip", label = "Clip", user_permissions = editable(), can_be_disabled = true)]
#[children(
    follow_cues: bool = true (label = "Follow Cues", description = "Stretch this clip with its surrounding cues. Turn off to keep absolute timing.");
    node timing: BlockNode = (clip_timing()) (label = "Block Timing", can_be_disabled = false);
    start_residual_ms: f64 = 0.0 [-500.0..500.0] (show_in_nested_inspector = false, show_in_inspector_content = false, constraint_policy = "reject");
    end_residual_ms: f64 = 0.0 [-500.0..500.0] (show_in_nested_inspector = false, show_in_inspector_content = false, constraint_policy = "reject");
)]
pub struct ClipNode {}
#[node("golden.timeline.clip", from_struct)]
impl Node for ClipNode {
    fn parameter_companion_changes(
        &self,
        change: &golden_core::node::ParameterValidationContext<'_>,
    ) -> Result<Vec<(NodeId, ParamValue)>, String> {
        Ok(retiming::manual_edit(self, change))
    }
}

impl ClipNode {
    /// Preseed the standard timing slot before the subtree is attached.
    pub(crate) fn timed_tree(start_ms: f64, length_ms: f64) -> NodeTree {
        let mut timing = clip_timing();
        timing.node_data_mut().meta.decl_id = golden_core::node::DeclId("timing".into());
        timing.start_ms.apply_runtime_value(&ParamValue::Float(start_ms));
        timing.length_ms.apply_runtime_value(&ParamValue::Float(length_ms));
        NodeTree::new(Self::new())
            .with_child(NodeTree::new(timing))
            .as_user_item()
    }

    pub fn timing_id(&self) -> Option<NodeId> {
        self.timing.current_id()
    }

    pub fn follows_cues(&self) -> bool {
        self.follow_cues.get()
    }

    pub(crate) fn reset_precision(&self, start: bool, end: bool) -> Vec<(NodeId, ParamValue)> {
        let mut edits = Vec::new();
        if start && self.start_residual_ms.get() != 0. {
            edits.push((self.start_residual_ms.id(), ParamValue::Float(0.)));
        }
        if end && self.end_residual_ms.get() != 0. {
            edits.push((self.end_residual_ms.id(), ParamValue::Float(0.)));
        }
        edits
    }
}

#[node("golden.timeline.curve", label = "Curve Layer", user_permissions = editable())]
#[children(
    seek_policy: Enum = "Live" (label = "Seek Behavior", enum_options = options(&["Live","OnCommit","OnPlayback"]), constraint_policy = "reject");
    value: f64 = 0.0 (label = "Value", read_only = true);
    node curve: CurveNode = CurveNode::new_with_label("Curve") (label = "Curve");
)]
pub struct CurveLayerNode {}
#[node("golden.timeline.curve", from_struct)]
impl Node for CurveLayerNode {
    fn user_item_kind(&self) -> &str {
        LAYER_KIND
    }
}

const TRIGGER: &str = "golden.timeline.trigger";
#[node("golden.timeline.trigger", label = "Timed Trigger", user_permissions = editable())]
#[children(
    time_ms: f64 = 0.0 [0.0..9000000000000.0] (label = "Time", widget = "time", unit = "ms", constraint_policy = "reject");
    flag_y: f64 = 0.0 [0.0..1.0] (label = "Flag Position", description = "Vertical position of the flag within its layer.");
    fired: ParamValue = ParamValue::Trigger() (label = "Triggered", read_only = true);
)]
pub struct TimedTriggerNode {}
#[node("golden.timeline.trigger", from_struct)]
impl Node for TimedTriggerNode {}

#[node("golden.timeline.triggers", label = "Trigger Layer", user_permissions = editable())]
#[children(
    seek_policy: Enum = "OnPlayback" (label = "Seek Behavior", enum_options = options(&["Live","OnCommit","OnPlayback"]), constraint_policy = "reject");
)]
pub struct TriggerLayerNode {}
#[node("golden.timeline.triggers", from_struct)]
impl Node for TriggerLayerNode {
    fn user_item_kind(&self) -> &str {
        LAYER_KIND
    }
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[TRIGGER]))
    }
    fn user_creatable_items(&self) -> Vec<UserCreatableItem> {
        vec![UserCreatableItem::new(TRIGGER, TRIGGER, "Timed Trigger")]
    }
    fn create_user_item(&self, kind: &str) -> Option<Box<dyn Node>> {
        (kind == TRIGGER).then(|| Box::new(TimedTriggerNode::new()) as Box<dyn Node>)
    }
}

pub const GENERIC_LAYERS: &[LayerFactory] = &[
    LayerFactory {
        node_type: "golden.timeline.curve",
        label: "Curve Layer",
        create: || Box::new(CurveLayerNode::new()),
    },
    LayerFactory {
        node_type: "golden.timeline.triggers",
        label: "Trigger Layer",
        create: || Box::new(TriggerLayerNode::new()),
    },
    LayerFactory {
        node_type: "golden.timeline.video",
        label: "Video Layer",
        create: || Box::new(VideoLayerNode::new()),
    },
    LayerFactory {
        node_type: "golden.timeline.audio",
        label: "Audio Layer",
        create: || Box::new(AudioLayerNode::new()),
    },
];
