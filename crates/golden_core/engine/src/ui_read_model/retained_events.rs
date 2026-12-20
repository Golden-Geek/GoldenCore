//! Ordered, indexed retention for UI replay events.
//!
//! The replay log has two independent replacement policies:
//! `Latest` custom events replace the previous event with the same topic/origin
//! anywhere in the retained window, while coalescable parameter events replace
//! only within the current uninterrupted value run. The indexes below preserve
//! those semantics without reverse-scanning the retained window on every append.

use std::collections::{HashMap, VecDeque};

use crate::engine::EngineTime;
use crate::events::CustomEventRetention;
use crate::node::NodeId;
use crate::parameter::{ParamValue, ParameterEventBehaviour};
use crate::ui_sync::{UiEventDto, UiEventKind, UiNodeDataDto};

use super::projection_store::NodeStore;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LatestCustomKey {
    topic: String,
    origin: Option<NodeId>,
}

#[derive(Clone, Debug)]
enum ReplacementKey {
    LatestCustom(LatestCustomKey),
    PendingParam(NodeId),
    None,
}

struct RetainedEvent {
    event: UiEventDto,
    replacement: ReplacementKey,
    custom_bytes: usize,
}

struct ReplaySlot {
    time: EngineTime,
    retained: Option<RetainedEvent>,
}

/// A time-ordered replay log with constant-time append and replacement.
/// Removed slots retain their time for cursor search until the front is
/// evicted or excess vacant slots are compacted.
#[derive(Default)]
pub(super) struct RetainedEventLog {
    slots: VecDeque<ReplaySlot>,
    first_ordinal: u64,
    len: usize,
    latest_custom: HashMap<LatestCustomKey, u64>,
    pending_params: HashMap<NodeId, u64>,
    custom_bytes: u128,
}

impl RetainedEventLog {
    pub(super) fn end_value_run(&mut self) {
        self.pending_params.clear();
    }

    pub(super) fn first_event_time(&self) -> Option<EngineTime> {
        self.slots.front().map(|slot| slot.time)
    }

    /// Returns a cloned suffix after a logarithmic seek to the first event newer
    /// than `from`. Events sharing the cursor time are excluded as a group.
    pub(super) fn events_after(&self, from: Option<EngineTime>) -> Vec<UiEventDto> {
        self.iter_after(from).cloned().collect()
    }

    pub(super) fn iter_after(&self, from: Option<EngineTime>) -> impl Iterator<Item = &UiEventDto> {
        let start = from.map_or(0, |time| self.slots.partition_point(|slot| slot.time <= time));
        self.slots
            .range(start..)
            .filter_map(|slot| slot.retained.as_ref().map(|retained| &retained.event))
    }

    /// Appends one event and returns the highest time evicted by the capacity limit.
    pub(super) fn append(
        &mut self,
        nodes: &NodeStore,
        mut event: UiEventDto,
        capacity: usize,
        byte_capacity: usize,
        custom_bytes: usize,
    ) -> Option<EngineTime> {
        debug_assert!(
            self.slots.back().is_none_or(|slot| slot.time <= event.time),
            "UI replay events must be published in monotonic EngineTime order"
        );

        let replacement = replacement_key(nodes, &event);
        match &replacement {
            ReplacementKey::LatestCustom(custom_key) => {
                self.pending_params.clear();
                if let Some(previous_key) = self.latest_custom.remove(custom_key) {
                    self.remove_replaced(previous_key);
                }
            }
            ReplacementKey::PendingParam(param) => {
                if let Some(previous_key) = self.pending_params.remove(param)
                    && let Some(previous) = self.remove_replaced(previous_key)
                {
                    preserve_param_changed_old_value(&mut event.kind, previous.event.kind);
                }
            }
            ReplacementKey::None => self.pending_params.clear(),
        }

        let ordinal = self
            .first_ordinal
            .checked_add(self.slots.len() as u64)
            .expect("UI replay event ordinal exhausted");
        self.slots.push_back(ReplaySlot {
            time: event.time,
            retained: Some(RetainedEvent {
                event,
                replacement: replacement.clone(),
                custom_bytes,
            }),
        });
        self.len += 1;
        self.custom_bytes += custom_bytes as u128;
        match replacement {
            ReplacementKey::LatestCustom(custom_key) => {
                self.latest_custom.insert(custom_key, ordinal);
            }
            ReplacementKey::PendingParam(param) => {
                self.pending_params.insert(param, ordinal);
            }
            ReplacementKey::None => {}
        }

        let evicted = self.trim_to(capacity, byte_capacity);
        if self.slots.len() > self.len.saturating_mul(2).saturating_add(4096) {
            self.compact();
        }
        evicted
    }

    pub(super) fn trim_to(&mut self, capacity: usize, byte_capacity: usize) -> Option<EngineTime> {
        let mut evicted_through: Option<EngineTime> = None;
        self.prune_front();
        while self.len > 1 && (self.len > capacity || self.custom_bytes > byte_capacity as u128) {
            let ordinal = self.first_ordinal;
            let evicted = self
                .slots
                .pop_front()
                .and_then(|slot| slot.retained)
                .expect("live replay front");
            self.first_ordinal += 1;
            self.len -= 1;
            self.custom_bytes -= evicted.custom_bytes as u128;
            self.remove_indexes_for(ordinal, &evicted.replacement);
            evicted_through = Some(evicted_through.map_or(evicted.event.time, |time| time.max(evicted.event.time)));
            self.prune_front();
        }
        evicted_through
    }

    fn remove_replaced(&mut self, ordinal: u64) -> Option<RetainedEvent> {
        let index = usize::try_from(ordinal.checked_sub(self.first_ordinal)?).ok()?;
        let retained = self.slots.get_mut(index)?.retained.take()?;
        self.len -= 1;
        self.custom_bytes -= retained.custom_bytes as u128;
        self.remove_indexes_for(ordinal, &retained.replacement);
        Some(retained)
    }

    fn prune_front(&mut self) {
        while self.slots.front().is_some_and(|slot| slot.retained.is_none()) {
            self.slots.pop_front();
            self.first_ordinal += 1;
        }
    }

    fn compact(&mut self) {
        let mut old = self.first_ordinal;
        let mut next = old;
        self.slots.retain(|slot| {
            let previous = old;
            old += 1;
            let Some(event) = &slot.retained else { return false };
            let index = match &event.replacement {
                ReplacementKey::LatestCustom(key) => self.latest_custom.get_mut(key),
                ReplacementKey::PendingParam(param) => self.pending_params.get_mut(param),
                ReplacementKey::None => None,
            };
            if let Some(index) = index.filter(|index| **index == previous) {
                *index = next;
            }
            next += 1;
            true
        });
    }

    fn remove_indexes_for(&mut self, ordinal: u64, replacement: &ReplacementKey) {
        match replacement {
            ReplacementKey::LatestCustom(custom_key)
                if self
                    .latest_custom
                    .get(custom_key)
                    .is_some_and(|indexed| *indexed == ordinal) =>
            {
                self.latest_custom.remove(custom_key);
            }
            ReplacementKey::PendingParam(param)
                if self
                    .pending_params
                    .get(param)
                    .is_some_and(|indexed| *indexed == ordinal) =>
            {
                self.pending_params.remove(param);
            }
            _ => {}
        }
    }
}

pub(super) fn event_is_coalescable_value(nodes: &NodeStore, event: &UiEventDto) -> bool {
    coalescable_param(nodes, event).is_some()
}

fn replacement_key(nodes: &NodeStore, event: &UiEventDto) -> ReplacementKey {
    if let UiEventKind::Custom {
        topic,
        origin,
        retention: CustomEventRetention::Latest,
        ..
    } = &event.kind
    {
        return ReplacementKey::LatestCustom(LatestCustomKey {
            topic: topic.clone(),
            origin: *origin,
        });
    }

    coalescable_param(nodes, event).map_or(ReplacementKey::None, ReplacementKey::PendingParam)
}

fn coalescable_param(nodes: &NodeStore, event: &UiEventDto) -> Option<NodeId> {
    let UiEventKind::ParamChanged { param, new_value, .. } = &event.kind else {
        return None;
    };
    if matches!(new_value, ParamValue::Trigger()) {
        return None;
    }

    let node = nodes.get(param)?;
    let UiNodeDataDto::Parameter { param: param_dto } = &node.data else {
        return None;
    };
    (param_dto.event_behaviour == ParameterEventBehaviour::Coalesce).then_some(*param)
}

fn preserve_param_changed_old_value(new_kind: &mut UiEventKind, previous_kind: UiEventKind) {
    let (
        UiEventKind::ParamChanged {
            old_value: new_old_value,
            ..
        },
        UiEventKind::ParamChanged {
            old_value: previous_old_value,
            ..
        },
    ) = (new_kind, previous_kind)
    else {
        return;
    };
    *new_old_value = previous_old_value;
}
