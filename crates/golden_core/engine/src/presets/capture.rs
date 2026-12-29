use std::collections::{BTreeMap, HashSet};

use crate::{
    engine::{Engine, EngineEditError},
    node::{Node, NodeId, NodeUuid},
    parameter::Parameter,
};

use super::{
    NodeEnablementPreset, PresetCapture, PresetContext, PresetEntry, PresetProvider, PresetResolution, PresetStateKey,
    PresetStates, PresetTarget, PresetUnresolvedReason, edit_states,
    options::{BranchOverrides, provider_values},
    resolution::emit_slot,
    storage::validate_record,
    tree::{PresetBranch, in_preset_tree, member_provider},
};

/// Scope and comparison policy for an authored preset capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetCaptureMode {
    /// Store the current state of every eligible group member.
    IncludeAll,
    /// Keep values that differ from the resolved parent or the provider's default.
    ChangedOnly,
    /// Capture entire members, specific provider slots, or both.
    ManualSelection {
        /// Membership UUIDs whose eligible slots are included.
        members: Vec<NodeUuid>,
        /// Individually selected member slots. An explicitly selected slot may replace an exclusion.
        slots: Vec<PresetStateKey>,
    },
    /// Refresh only previously stored local and pinned values.
    Update,
    /// Refresh only previously stored local and pinned values of one membership.
    UpdateMember(NodeUuid),
}

/// Membership that could not be captured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedPresetMember {
    /// Persistent membership identity.
    pub member: NodeUuid,
    /// Live dependency that prevented capture.
    pub reason: PresetUnresolvedReason,
}

/// Result of an undoable capture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetCaptureReport {
    /// True when the selected preset started with an empty local store.
    pub was_empty: bool,
    /// Number of new or refreshed local values.
    pub written: usize,
    /// Number of equal local values removed to restore inheritance.
    pub inherited: usize,
    /// Number of local, pinned or excluded entries after capture.
    pub local_count: usize,
    /// Members with unavailable sources or providers.
    pub skipped_members: Vec<SkippedPresetMember>,
    /// Selected or previously stored slots that the live provider did not expose.
    pub missing_slots: Vec<PresetStateKey>,
}

impl<T: Node> Engine<T> {
    /// Captures the live authored state into one preset. Preparation reads the
    /// providers and validates all proposed changes before committing one history edit.
    pub fn capture_preset(&mut self, preset: NodeId, mode: PresetCaptureMode) -> Result<PresetCaptureReport, String> {
        self.apply_edits().map_err(|error| error.to_string())?;
        let (updated, report) = self.prepare_preset_capture(preset, &mode)?;
        if report.written != 0 || report.inherited != 0 {
            let editors = super::stored_parameters::edits(self, preset, &updated);
            self.apply_atomic_edit_operation(|engine| -> Result<(), EngineEditError> {
                engine.edits.push(edit_states(preset, move |states| {
                    *states = updated;
                    Ok(())
                }));
                for edit in editors {
                    engine.edits.push(edit);
                }
                engine.apply_edits()
            })
            .map_err(|error| error.to_string())?;
        }
        Ok(report)
    }

    fn prepare_preset_capture(
        &self,
        preset: NodeId,
        mode: &PresetCaptureMode,
    ) -> Result<(PresetStates, PresetCaptureReport), String> {
        let branch = PresetBranch::read(self, preset)?;
        let current = branch.levels.last().expect("a validated preset has local state").states;
        if current.is_empty() && matches!(mode, PresetCaptureMode::Update | PresetCaptureMode::UpdateMember(_)) {
            return Err("this preset has no local state; choose a capture mode before using Update".into());
        }
        let mut report = PresetCaptureReport {
            was_empty: current.is_empty(),
            ..Default::default()
        };
        let mut updated = current.clone();
        let members: Vec<_> = super::tree::members(self, branch.members).collect();
        let selection = CaptureSelection::read(mode, &members)?;
        let overrides = BranchOverrides::read(self, &branch);
        let parent = if *mode == PresetCaptureMode::ChangedOnly {
            branch
                .levels
                .iter()
                .rev()
                .nth(1)
                .and_then(|level| self.node_id_by_uuid(level.preset))
                .map(|parent| self.resolve_preset(parent))
                .transpose()?
        } else {
            None
        };

        for member in members {
            let member_id = member.node_data().meta.uuid;
            let selected = selection.for_member(mode, member_id, current);
            if selected.is_empty() {
                continue;
            }
            let options = provider_values(self, member, &overrides);
            let (provider, context) = match member_provider(self, member, &options) {
                Ok(binding) => binding,
                Err(reason) => {
                    report.skipped_members.push(SkippedPresetMember {
                        member: member_id,
                        reason,
                    });
                    continue;
                }
            };
            let provider_error = |error| format!("preset member '{}': {error}", member.node_data().meta.label);
            let mut captures = provider.capture(context).map_err(&provider_error)?;
            if let Some(enabled) = NodeEnablementPreset::capture(context.source()) {
                let key = PresetStateKey {
                    member: member_id,
                    target: enabled.target.clone(),
                };
                if (selection.is_explicit(&key) || current.get(&key).is_some())
                    && !captures.iter().any(|capture| capture.target == key.target)
                    && (context.source().as_any().is::<Parameter>()
                        || provider
                            .declare(context)
                            .map_err(&provider_error)?
                            .targets
                            .iter()
                            .any(|slot| slot.target == key.target))
                {
                    captures.push(enabled);
                }
            }
            captures.retain(|capture| {
                let key = PresetStateKey {
                    member: member_id,
                    target: capture.target.clone(),
                };
                let explicit = selection.is_explicit(&key);
                selected.includes(&capture.target)
                    && (explicit || !matches!(current.get(&key), Some(PresetEntry::Excluded)))
            });
            let emitted = expand(self, provider, context, member_id, &captures).map_err(&provider_error)?;
            selected.report_missing(member_id, selection.slots.get(&member_id), &captures, &mut report);
            let changed = if *mode == PresetCaptureMode::ChangedOnly {
                Some(
                    changed_slots(
                        self,
                        provider,
                        context,
                        member_id,
                        &captures,
                        &emitted,
                        parent.as_deref(),
                    )
                    .map_err(&provider_error)?,
                )
            } else {
                None
            };

            for capture in captures {
                let key = PresetStateKey {
                    member: member_id,
                    target: capture.target,
                };
                let previous = current.get(&key);
                let entry = if matches!(previous, Some(PresetEntry::Pinned(_))) {
                    PresetEntry::Pinned(capture.value)
                } else if changed.as_ref().is_some_and(|changed| !changed.contains(&key.target)) {
                    if updated.remove(&key).is_some() {
                        report.inherited += 1;
                    }
                    continue;
                } else {
                    PresetEntry::Local(capture.value)
                };
                if previous != Some(&entry) {
                    updated.insert(key, entry)?;
                    report.written += 1;
                }
            }
        }

        report.missing_slots.sort_unstable();
        report.local_count = updated.len();
        Ok((updated, report))
    }
}

#[derive(Default)]
struct CaptureSelection {
    whole_members: HashSet<NodeUuid>,
    slots: BTreeMap<NodeUuid, HashSet<PresetTarget>>,
}

impl CaptureSelection {
    fn read<T: Node>(mode: &PresetCaptureMode, group_members: &[&T]) -> Result<Self, String> {
        let mut result = Self::default();
        if let PresetCaptureMode::UpdateMember(selected) = mode
            && !group_members
                .iter()
                .any(|member| member.node_data().meta.uuid == *selected)
        {
            return Err(format!(
                "selected member {} does not belong to this preset group",
                selected.0
            ));
        }
        let PresetCaptureMode::ManualSelection { members, slots } = mode else {
            return Ok(result);
        };
        let known: HashSet<_> = group_members
            .iter()
            .map(|member| member.node_data().meta.uuid)
            .collect();
        for member in members {
            if !known.contains(member) {
                return Err(format!(
                    "selected member {} does not belong to this preset group",
                    member.0
                ));
            }
            result.whole_members.insert(*member);
        }
        for key in slots {
            if !known.contains(&key.member) {
                return Err(format!(
                    "selected slot belongs to a member outside this preset group: {}",
                    key.member.0
                ));
            }
            validate_record(key, &PresetEntry::Excluded)?;
            result.slots.entry(key.member).or_default().insert(key.target.clone());
        }
        Ok(result)
    }

    fn for_member(&self, mode: &PresetCaptureMode, member: NodeUuid, current: &PresetStates) -> CaptureSlots {
        match mode {
            PresetCaptureMode::IncludeAll | PresetCaptureMode::ChangedOnly => CaptureSlots::All,
            PresetCaptureMode::ManualSelection { .. } if self.whole_members.contains(&member) => CaptureSlots::All,
            PresetCaptureMode::ManualSelection { .. } => {
                CaptureSlots::Selected(self.slots.get(&member).cloned().unwrap_or_default())
            }
            PresetCaptureMode::UpdateMember(selected) if *selected != member => CaptureSlots::Selected(HashSet::new()),
            PresetCaptureMode::Update | PresetCaptureMode::UpdateMember(_) => CaptureSlots::Selected(
                current
                    .member_entries(member)
                    .filter_map(|(key, entry)| entry.value().map(|_| key.target.clone()))
                    .collect(),
            ),
        }
    }

    fn is_explicit(&self, key: &PresetStateKey) -> bool {
        self.slots
            .get(&key.member)
            .is_some_and(|slots| slots.contains(&key.target))
    }
}

enum CaptureSlots {
    All,
    Selected(HashSet<PresetTarget>),
}

impl CaptureSlots {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Selected(slots) if slots.is_empty())
    }

    fn includes(&self, target: &PresetTarget) -> bool {
        match self {
            Self::All => true,
            Self::Selected(slots) => slots.contains(target),
        }
    }

    fn report_missing(
        &self,
        member: NodeUuid,
        explicit: Option<&HashSet<PresetTarget>>,
        captures: &[PresetCapture],
        report: &mut PresetCaptureReport,
    ) {
        let asked = match self {
            Self::Selected(slots) => Some(slots),
            Self::All => explicit,
        };
        if let Some(slots) = asked {
            let found: HashSet<_> = captures.iter().map(|capture| &capture.target).collect();
            report
                .missing_slots
                .extend(
                    slots
                        .iter()
                        .filter(|target| !found.contains(target))
                        .map(|target| PresetStateKey {
                            member,
                            target: target.clone(),
                        }),
                );
        }
    }
}

type ExpandedCapture = BTreeMap<PresetTarget, (PresetTarget, PresetEntry)>;

fn expand<T: Node>(
    engine: &Engine<T>,
    provider: &dyn PresetProvider,
    context: PresetContext<'_>,
    member: NodeUuid,
    captures: &[PresetCapture],
) -> Result<ExpandedCapture, String> {
    if captures.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut supplied = HashSet::with_capacity(captures.len());
    for capture in captures {
        if !supplied.insert(&capture.target) {
            return Err(format!(
                "provider captured the same slot more than once: {:?}",
                capture.target
            ));
        }
        validate_record(
            &PresetStateKey {
                member,
                target: capture.target.clone(),
            },
            &PresetEntry::Local(capture.value.clone()),
        )?;
        if in_preset_tree(engine, engine.node_id_by_uuid(capture.target.node)) {
            return Err("provider captured a slot within the Presets node".into());
        }
    }
    let mut expanded = BTreeMap::new();
    provider.resolve(context, captures, &mut |source, resolved| {
        if !supplied.contains(source) {
            return Err("provider emitted a value from a slot absent from its local input".into());
        }
        if in_preset_tree(engine, engine.node_id_by_uuid(resolved.target.node)) {
            return Err("preset provider targeted a node within the Presets node".into());
        }
        emit_slot(
            &mut expanded,
            source,
            &resolved.target,
            PresetEntry::Local(resolved.value.clone()),
        )
    })?;
    Ok(expanded)
}

fn changed_slots<T: Node>(
    engine: &Engine<T>,
    provider: &dyn PresetProvider,
    context: PresetContext<'_>,
    member: NodeUuid,
    captures: &[PresetCapture],
    expanded: &ExpandedCapture,
    parent: Option<&PresetResolution>,
) -> Result<HashSet<PresetTarget>, String> {
    let declared = provider.declare(context)?;
    let defaults: Vec<_> = declared
        .targets
        .into_iter()
        .filter_map(|target| {
            Some(PresetCapture {
                target: target.target,
                value: target.default?,
            })
        })
        .collect();
    let expanded_defaults = expand(engine, provider, context, member, &defaults)?;
    let mut covered = HashSet::new();
    let mut changed = HashSet::new();
    for (target, (source, entry)) in expanded {
        covered.insert(source);
        let baseline = match parent.and_then(|parent| parent.get(target)) {
            Some(row) => row.entry.value(),
            None => expanded_defaults.get(target).and_then(|(_, entry)| entry.value()),
        };
        if baseline.is_none_or(|baseline| {
            !provider.equivalent(target, entry.value().expect("expanded captured value"), baseline)
        }) {
            changed.insert(source.clone());
        }
    }
    let defaults: BTreeMap<_, _> = defaults
        .iter()
        .map(|capture| (&capture.target, &capture.value))
        .collect();
    for capture in captures.iter().filter(|capture| !covered.contains(&capture.target)) {
        if defaults
            .get(&capture.target)
            .is_none_or(|default| !provider.equivalent(&capture.target, &capture.value, default))
        {
            changed.insert(capture.target.clone());
        }
    }
    Ok(changed)
}
