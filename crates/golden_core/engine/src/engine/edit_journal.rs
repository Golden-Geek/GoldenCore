use std::collections::{HashMap, HashSet};

use super::history::{HistoryStep, HistoryTransaction};
use super::{Engine, EngineEditError, NodeAttachment};
use crate::edit::{CompletionToken, EditRequest};
use crate::node::{Node, NodeId, NodeUuid};
use crate::presets::{ActivePresetRecall, PresetOutput};

/// One ordered history collector shared by nested edits. Atomic scopes retain
/// original-tree boundaries; ordinary drains retain their applied prefix.
pub(super) struct EditJournal<T: Node> {
    original_nodes: Option<HashSet<NodeId>>,
    entries: Vec<(u64, HistoryStep<T>)>,
    next_order: u64,
    added_nodes: HashSet<NodeId>,
    previous_attachments: HashMap<NodeUuid, Option<NodeAttachment>>,
    authored_dirty: bool,
    completions: Vec<CompletionToken>,
    replay_feedback: Vec<EditRequest>,
    preset_recalls: Vec<ActivePresetRecall>,
    preset_outputs: HashMap<NodeId, Option<Box<PresetOutput>>>,
    preset_interruptions: HashMap<NodeUuid, u64>,
    preset_generations: Vec<u64>,
}

pub(super) enum JournalMode {
    AppliedPrefix,
    Atomic,
}

impl<T: Node> Engine<T> {
    pub(crate) fn has_atomic_journal(&self) -> bool {
        self.edit_journal
            .as_ref()
            .is_some_and(|journal| journal.original_nodes.is_some())
    }

    pub(super) fn capture_opaque_history(&self, capture_history: bool, node: NodeId) -> bool {
        self.edit_journal.as_ref().map_or(capture_history, |journal| {
            journal
                .original_nodes
                .as_ref()
                .is_none_or(|nodes| nodes.contains(&node))
        })
    }

    pub(super) fn begin_edit_journal(&mut self, mode: JournalMode) {
        assert!(self.edit_journal.is_none(), "edit journals cannot be nested");
        self.edit_journal = Some(EditJournal {
            original_nodes: match mode {
                JournalMode::AppliedPrefix => None,
                JournalMode::Atomic => Some(self.nodes.keys().collect()),
            },
            entries: Vec::new(),
            next_order: 0,
            added_nodes: HashSet::new(),
            previous_attachments: HashMap::new(),
            authored_dirty: false,
            completions: Vec::new(),
            replay_feedback: Vec::new(),
            preset_recalls: Vec::new(),
            preset_outputs: HashMap::new(),
            preset_interruptions: HashMap::new(),
            preset_generations: Vec::new(),
        });
    }

    pub(super) fn capture_attachment_change(&mut self, uuid: NodeUuid, previous: Option<NodeAttachment>) {
        if let Some(journal) = &mut self.edit_journal
            && journal.original_nodes.is_some()
        {
            journal.previous_attachments.entry(uuid).or_insert(previous);
        }
    }

    /// Reserve order before executing a request: its callbacks can execute nested
    /// requests before the outer request returns its completed history effect.
    pub(super) fn edit_order(&mut self) -> Option<u64> {
        let journal = self.edit_journal.as_mut()?;
        let order = journal.next_order;
        journal.next_order += 1;
        Some(order)
    }

    pub(super) fn capture_journal_step(&mut self, order: u64, mut step: HistoryStep<T>) {
        let journal = self.edit_journal.as_mut().expect("edit journal is active");
        if journal
            .original_nodes
            .as_ref()
            .is_none_or(|nodes| step.touches_original_nodes(nodes))
        {
            if let Some(node) = step.added_node()
                && !journal.added_nodes.insert(node)
            {
                step.dispose_detached(self);
                return;
            }
            journal.authored_dirty |= matches!(&step, HistoryStep::AuthoredNode(effect) if effect.graph_dirty);
            journal.entries.push((order, step));
        } else {
            // Detached payloads from candidate-only removals must release their
            // reserved identities even though the candidate root owns their history.
            step.dispose_detached(self);
        }
    }

    pub(super) fn commit_edit_journal(&mut self) {
        self.flush_edit_journal();
        let journal = self.edit_journal.take().expect("edit journal is active");
        for completion in journal.completions {
            completion.applied();
        }
        self.preset_runtime.interruptions.extend(journal.preset_interruptions);
        for recall in journal.preset_recalls {
            let failures = self.activate_preset_recall(recall);
            self.log_preset_action_failures(failures);
        }
        self.edits.pending.extend(journal.replay_feedback);
    }

    pub(crate) fn record_preset_recall_generation(&mut self, generation: u64) {
        if let Some(journal) = &mut self.edit_journal {
            journal.preset_generations.push(generation);
        }
    }

    pub(super) fn note_preset_value_edit(&mut self, node: NodeId) {
        if !self.preset_runtime.committing
            && !self.preset_runtime.applying_actions
            && self.has_preset_actions_to_interrupt()
            && let Some(uuid) = self.nodes.get(node).map(|node| node.node_data().meta.uuid)
        {
            self.note_preset_target_loss(uuid);
        }
    }

    pub(super) fn has_preset_actions_to_interrupt(&self) -> bool {
        self.preset_runtime.has_actions
            || self
                .edit_journal
                .as_ref()
                .is_some_and(|journal| journal.preset_recalls.iter().any(ActivePresetRecall::has_actions))
    }

    pub(super) fn note_preset_target_loss(&mut self, uuid: NodeUuid) {
        if self.rollback_replay || !self.has_preset_actions_to_interrupt() {
            return;
        }
        let sequence = self.preset_runtime.sequence;
        if let Some(journal) = &mut self.edit_journal {
            journal.preset_interruptions.insert(uuid, sequence);
        } else {
            self.preset_runtime.interruptions.insert(uuid, sequence);
        }
    }

    pub(crate) fn stage_preset_recall(&mut self, recall: ActivePresetRecall) -> Option<ActivePresetRecall> {
        if let Some(journal) = &mut self.edit_journal {
            journal.preset_recalls.push(recall);
            None
        } else {
            Some(recall)
        }
    }

    pub(super) fn remember_preset_output(&mut self, node: NodeId, previous: Option<Box<PresetOutput>>) {
        if let Some(journal) = &mut self.edit_journal
            && journal
                .original_nodes
                .as_ref()
                .is_some_and(|nodes| nodes.contains(&node))
        {
            journal.preset_outputs.entry(node).or_insert(previous);
        }
    }

    pub(super) fn defer_replay_feedback(&mut self, request: EditRequest) {
        if let Some(journal) = &mut self.edit_journal {
            journal.replay_feedback.push(request);
        }
    }

    /// Atomic success is provisional until commit; rollback drops these tokens as failed.
    pub(super) fn complete_edit_requests(&mut self, completions: Vec<CompletionToken>) {
        if self.has_atomic_journal() {
            self.edit_journal
                .as_mut()
                .expect("atomic journal is active")
                .completions
                .extend(completions);
        } else {
            for completion in completions {
                completion.applied();
            }
        }
    }

    pub(super) fn flush_edit_journal(&mut self) {
        let authored_dirty = std::mem::take(
            &mut self
                .edit_journal
                .as_mut()
                .expect("edit journal is active")
                .authored_dirty,
        );
        if authored_dirty {
            self.sync_missing_reference_warnings();
            self.rebuild_user_context_registry_from_nodes();
            self.mark_user_context_graph_changed();
        }
        let journal = self.edit_journal.as_mut().expect("edit journal is active");
        let mut entries = std::mem::take(&mut journal.entries);
        let generations = std::mem::take(&mut journal.preset_generations);
        entries.sort_by_key(|(order, _)| *order);
        if entries.is_empty() {
            return;
        }
        if !self.in_ui_edit_session() {
            self.clear_redo_history();
        }
        if self.has_active_edit_session() {
            self.active_edit_session
                .as_mut()
                .expect("active session")
                .transaction
                .preset_generations
                .extend(generations);
            for (_, step) in entries {
                self.push_step_into_active_history_transaction(step);
            }
        } else {
            let mut transaction = HistoryTransaction::new();
            transaction.preset_generations = generations;
            for (_, step) in entries {
                transaction.push(step);
            }
            self.push_undo_transaction(transaction);
        }
    }

    pub(super) fn rollback_edit_journal(&mut self) -> Result<(), EngineEditError> {
        let mut journal = self.edit_journal.take().expect("edit journal is active");
        let original_nodes = journal.original_nodes.expect("only atomic journals can roll back");
        journal.entries.sort_by_key(|(order, _)| *order);
        self.rollback_replay = true;
        let mut failure = None;
        let mut restored = Vec::new();
        for (_, step) in journal.entries.iter_mut().rev() {
            restored.extend(
                step.nodes_restored_on_undo()
                    .into_iter()
                    .filter(|id| original_nodes.contains(id)),
            );
            if let Err(error) = step.undo_for_rollback(self)
                && failure.is_none()
            {
                failure = Some(error);
            }
        }
        for (_, mut step) in journal.entries {
            step.dispose_detached(self);
        }
        let mut output_roots = Vec::new();
        for (node, output) in journal.preset_outputs {
            self.replace_preset_output(node, output);
            output_roots.push(node);
        }
        for node in output_roots {
            let changes = self.subtree_effective_enabled_changes(node);
            self.queue_effective_enabled_callbacks(&changes)
                .expect("rollback only refreshes cached enablement");
        }
        self.rollback_replay = false;
        let mut reactivated = std::collections::HashSet::new();
        restored.retain(|node| self.nodes.contains(*node) && reactivated.insert(*node));
        if let Err(error) = self.run_node_ready_for_batch(&restored, crate::node::NodeCreationContext::HistoryRestore)
            && failure.is_none()
        {
            failure = Some(error);
        }
        // An unpublished detach/reattach does not revoke a live attachment.
        // Keep the new serials spent so later attachments can never reuse them.
        for (uuid, previous) in journal.previous_attachments {
            if let Some(previous) = previous
                && self.node_id_by_uuid(uuid) == Some(previous.node)
            {
                self.uuid_index.insert(uuid, previous);
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}
