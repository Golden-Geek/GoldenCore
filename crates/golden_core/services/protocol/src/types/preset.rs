use super::*;

/// Shared workbench, automation and script operation namespace.
pub const PRESET_OPERATION_NAMESPACE: &str = "golden.presets";

/// Persistent address of a parameter or a provider-defined aspect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UiPresetTarget {
    /// Persistent identity of the affected node.
    pub node: NodeUuid,
    /// Provider-defined aspect, or None for the node itself.
    pub aspect: Option<String>,
}

/// A captured slot owned by one membership.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
pub struct UiPresetSlot {
    /// Membership owning the captured slot.
    pub member: NodeUuid,
    /// Address emitted by that membership's provider.
    pub target: UiPresetTarget,
}

/// Capture scope and comparison policy.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiPresetCaptureMode {
    /// Capture every eligible group member.
    IncludeAll,
    /// Compare against the resolved parent and provider defaults.
    ChangedOnly,
    /// Capture selected members or individual slots.
    ManualSelection {
        /// Memberships to capture in full.
        members: Vec<NodeUuid>,
        /// Selected provider slots, including explicitly selected exclusions.
        slots: Vec<UiPresetSlot>,
    },
    /// Refresh existing local and pinned cells.
    Update,
    /// Refresh one membership's existing local and pinned cells.
    UpdateMember {
        /// Membership whose local entries should be refreshed.
        member: NodeUuid,
    },
}

/// Recall timing policy.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum UiPresetRecallMode {
    /// Apply the destination at once.
    Immediate,
    /// Use the duration and curve resolved from the preset hierarchy.
    Timed,
}

/// A step from the last loaded preset in the authored tree.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum UiPresetNavigation {
    /// The preceding preset in Outliner order.
    Previous,
    /// The following preset in Outliner order.
    Next,
    /// The preceding sibling in the same branch.
    PreviousSibling,
    /// The following sibling in the same branch.
    NextSibling,
}

/// Selection applied to a preset's resolved destinations.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiPresetRecallScope {
    /// All resolved destinations.
    All,
    /// Destinations supplied by one membership.
    Member {
        /// Membership that must supply the winning value.
        member: NodeUuid,
    },
    /// Winning destinations supplied by one captured slot.
    Slot {
        /// Membership and provider slot.
        slot: UiPresetSlot,
    },
    /// Destinations addressed individually.
    Targets {
        /// Resolved target addresses.
        targets: Vec<UiPresetTarget>,
    },
}

/// Destination for one new membership.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiPresetMembershipDestination {
    /// Reuse an authored group.
    ExistingGroup {
        /// Persistent identity of the group.
        group: NodeUuid,
    },
    /// Create a group and add the membership in the same transaction.
    NewGroup {
        /// Requested group name.
        label: String,
    },
}

/// Address of a typed member option.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiPresetMemberOption {
    /// Standard recall behavior.
    RecallMode,
    /// Elapsed percentage for the percentage behavior.
    RecallPercentage,
    /// A setting declared by the provider.
    Provider {
        /// Stable provider option identifier.
        name: String,
    },
}

/// Payload for the `golden.presets.edit` operation. Each request is one edit boundary.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiPresetEdit {
    /// Add a source to a group or locate its existing membership there.
    AddMember {
        /// Node participating in presets.
        source: NodeUuid,
        /// Existing or new group.
        destination: UiPresetMembershipDestination,
    },
    /// Save a source, adding it to the preset's group atomically when needed.
    SaveSource {
        /// Preset to write.
        preset: NodeUuid,
        /// Provider source.
        source: NodeUuid,
        /// Explicitly allow membership creation.
        add_to_group: bool,
        /// Save only this aspect of the source when supplied.
        #[ts(optional)]
        aspect: Option<String>,
    },
    /// Remove a member's local values and block inheritance, or restore inheritance.
    ExcludeMember {
        /// Preset receiving the edit.
        preset: NodeUuid,
        /// Membership to edit.
        member: NodeUuid,
        /// Whether the branch excludes inherited state.
        excluded: bool,
    },
    /// Store the current authored state in a preset.
    Capture {
        /// Preset to write.
        preset: NodeUuid,
        /// Scope and comparison policy.
        mode: UiPresetCaptureMode,
    },
    /// Restore a preset destination.
    Recall {
        /// Preset to resolve and apply.
        preset: NodeUuid,
        /// Timing policy.
        mode: UiPresetRecallMode,
        /// Resolved destinations to apply.
        scope: UiPresetRecallScope,
    },
    /// Load the adjacent preset using its transition settings.
    RecallAdjacent {
        /// Step to take from the last loaded preset.
        direction: UiPresetNavigation,
    },
    /// Edit a typed option on a membership or its preset override.
    SetMemberOption {
        /// Preset receiving the sparse override. None edits the group member.
        preset: Option<NodeUuid>,
        /// Membership owning the setting.
        member: NodeUuid,
        /// Option address.
        option: UiPresetMemberOption,
        /// Typed value. None restores inheritance or the declared default.
        value: Option<ParamValue>,
    },
    /// Change one stored Matrix slot without recalling the preset.
    SetCell {
        /// Preset receiving the local change.
        preset: NodeUuid,
        /// Membership and provider slot.
        slot: UiPresetSlot,
        /// Change to the local sparse state.
        change: UiPresetCellChange,
    },
}

/// One local Matrix cell edit.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiPresetCellChange {
    /// Write a typed value, preserving stored controller and enablement settings.
    Value {
        /// New authored value.
        value: ParamValue,
    },
    /// Store the slot's current effective value as a local pin.
    Pin,
    /// Block inheritance of this slot.
    Exclude,
    /// Remove any local value, pin or exclusion.
    Inherit,
}

/// Payload for the history-free `golden.presets.inspect` operation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiPresetQuery {
    /// Inspect a preset and page through its resolved targets.
    Preset {
        /// Preset to resolve.
        preset: NodeUuid,
        /// Last target from the previous page.
        after: Option<UiPresetTarget>,
        /// Requested number of rows, capped by the server.
        limit: u16,
    },
    /// Inspect the provider's selectable slots with effective member settings.
    Slots {
        /// Preset supplying the member overrides.
        preset: NodeUuid,
        /// Membership supplying the provider and source.
        member: NodeUuid,
        /// Number of slots to skip in provider order.
        offset: u32,
        /// Requested number of slots, capped by the server.
        limit: u16,
    },
    /// Inspect effective typed member options.
    MemberOptions {
        /// Preset supplying resolved overrides, if selected.
        preset: Option<NodeUuid>,
        /// Membership supplying base options.
        member: NodeUuid,
    },
    /// Inspect eligibility and direct memberships for a source.
    ForSource {
        /// Persistent identity of the selected node.
        source: NodeUuid,
    },
    /// Check a bounded set of presets for effective participation of a member.
    Participation {
        /// Membership to look up.
        member: NodeUuid,
        /// Presets in this member's group.
        presets: Vec<NodeUuid>,
        /// Restrict participation to this captured slot when supplied.
        #[ts(optional)]
        target: Option<UiPresetTarget>,
    },
    /// Read progress from the engine clock.
    Progress {
        /// Preset whose active recalls should be inspected.
        preset: NodeUuid,
    },
    /// Read all active whole-preset loads in one engine-clock sample.
    ActiveLoads,
    /// Resolve a bounded rectangle of currently visible Matrix cells.
    MatrixCells {
        /// Group that owns the requested axes.
        group: NodeUuid,
        /// Preset columns in display order.
        presets: Vec<NodeUuid>,
        /// Membership or provider slot rows in display order.
        rows: Vec<UiPresetMatrixRow>,
    },
    /// Read one page of an expanded membership's exposed slots.
    MatrixSlots {
        /// Preset from which to read effective provider options.
        preset: NodeUuid,
        /// Membership to expand.
        member: NodeUuid,
        /// First row of this page.
        offset: u32,
        /// Requested page size.
        limit: u16,
    },
}

/// Identifies a membership heading or an exposed slot row.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
pub struct UiPresetMatrixRow {
    /// Membership owning the row.
    pub member: NodeUuid,
    /// Provider slot, or None for the membership row.
    pub target: Option<UiPresetTarget>,
}

/// One displayed Matrix cell.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetMatrixCell {
    /// Slot address for target cells, including direct parameter member rows.
    pub target: Option<UiPresetTarget>,
    /// State of the closest authored entry or aggregate representative.
    pub state: Option<UiPresetEntryState>,
    /// Stored value, or None for an excluded, empty or aggregate cell.
    pub value: Option<ParamValue>,
    /// Resolved value when the slot supplies one live destination.
    pub resolved_value: Option<ParamValue>,
    /// Origin of the closest entry, if one exists.
    pub origin: Option<UiPresetOrigin>,
    /// Number of this cell's winning live destinations.
    pub destinations: u32,
    /// Number of exposed value-editor slots for an aggregate with a provider-selected list.
    pub value_slots: Option<u32>,
    /// A target or provider is unavailable.
    pub missing: bool,
    /// Winning origin of a destination claimed by competing memberships.
    pub conflict: Option<UiPresetOrigin>,
    /// The selected preset has at least one local entry for the cell.
    pub local: bool,
    /// Current typed parameter value used to initialize the editor for an empty cell.
    pub editable_value: Option<ParamValue>,
    /// The provider currently declares the addressed slot.
    pub declared: bool,
}

/// Authoring origin of a resolved value or competing membership.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetOrigin {
    /// Preset defining the entry.
    pub preset: NodeUuid,
    /// Membership providing the state.
    pub member: NodeUuid,
    /// Captured slot before provider expansion.
    pub slot: UiPresetTarget,
    /// Current label of the membership.
    pub member_label: String,
}

/// A bounded, read-only workbench hover request for the active project.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetPreviewRequest {
    /// Project generation the mounted views belong to.
    pub project_generation: u64,
    /// One direction of the hover projection.
    pub query: UiPresetPreviewQuery,
}

/// Visible identities to inspect for one hover direction.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiPresetPreviewQuery {
    /// Project a preset destination into mounted controls.
    Targets {
        /// Preset currently under the pointer.
        preset: NodeUuid,
        /// Nodes represented by visible controls.
        nodes: Vec<NodeUuid>,
    },
    /// Inspect how visible preset rows affect the hovered node.
    Presets {
        /// Parameter or higher-level source under the pointer.
        source: NodeUuid,
        /// Visible preset rows to inspect.
        presets: Vec<NodeUuid>,
        /// Specific aspect of the source under the pointer.
        #[ts(optional)]
        aspect: Option<String>,
    },
}

/// Pure display projection of one resolved target.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetPreviewRow {
    /// Preset being inspected.
    pub preset: NodeUuid,
    /// Parameter or provider aspect affected by the destination.
    pub target: UiPresetTarget,
    /// Stored entry state relative to its origin.
    pub state: UiPresetEntryState,
    /// Typed destination offered by the provider for display.
    pub value: Option<ParamValue>,
    /// Explanation supplied by the provider for display.
    pub summary: Option<String>,
    /// Winning origin of the destination.
    pub origin: UiPresetOrigin,
    /// Current label of the preset that supplied the destination.
    pub origin_label: String,
    /// Current label of the node that provided the state.
    pub provider_label: String,
}

/// The destinations matching one bounded hover request.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
pub struct UiPresetPreviewResponse {
    /// Resolved targets and their display projections.
    pub rows: Vec<UiPresetPreviewRow>,
}

/// Authored state of a resolved entry relative to its origin.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum UiPresetEntryState {
    /// Captured value.
    Local,
    /// Explicit value retained when it matches the parent.
    Pinned,
    /// Inheritance is blocked.
    Excluded,
}

/// One resolved target in a preset inspection page.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetResolvedRow {
    /// Resolved target address.
    pub target: UiPresetTarget,
    /// Display name of the target.
    pub label: String,
    /// Winning authored entry state.
    pub state: UiPresetEntryState,
    /// Stored typed value when the entry supplies one.
    pub value: Option<ParamValue>,
    /// Origin of the winning state.
    pub origin: UiPresetOrigin,
    /// Other memberships competing at the winning depth, in precedence order.
    pub conflicts: Vec<UiPresetOrigin>,
    /// The addressed node is no longer available.
    pub missing_target: bool,
}

/// Selectable provider slot for manual capture.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetSlotChoice {
    /// Address of the captured slot.
    pub target: UiPresetTarget,
    /// Display name supplied by the provider.
    pub label: String,
}

/// Effective typed member option and its authoring origin.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetOptionValue {
    /// Stable option address.
    pub option: UiPresetMemberOption,
    /// Inspector label.
    pub label: String,
    /// Effective typed value.
    pub value: ParamValue,
    /// Member or preset defining the value. None identifies a provider default.
    pub origin: Option<NodeUuid>,
}

/// A membership and the group that owns it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetMembership {
    /// Persistent group identity.
    pub group: NodeUuid,
    /// Persistent membership identity.
    pub member: NodeUuid,
}

/// Progress of the latest active whole-preset load for one preset.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UiPresetLoadProgress {
    /// Preset whose load is running.
    pub preset: NodeUuid,
    /// Runtime identity of the load, used to reset animations on restart.
    #[ts(type = "number")]
    pub generation: u64,
    /// Elapsed time as a fraction of the configured duration.
    pub elapsed_fraction: f64,
}

/// Bounded read replies for workbenches and automation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiPresetQueryResult {
    /// Resolved timing, local state counts and one page of targets.
    Preset {
        /// Selected preset.
        preset: NodeUuid,
        /// Owning group.
        group: NodeUuid,
        /// Number of entries stored directly in the preset.
        local_count: u32,
        /// Number of targets with competing members at the winning depth.
        conflict_count: u32,
        /// Number of captured slots with unavailable members or providers.
        unresolved_count: u32,
        /// Resolved transition duration in seconds.
        duration_seconds: f64,
        /// Group or preset defining the duration.
        duration_origin: NodeUuid,
        /// Enabled Custom Curve, or None for smoothstep.
        curve: Option<NodeUuid>,
        /// Group or preset defining the curve option.
        curve_origin: NodeUuid,
        /// Requested targets in address order.
        rows: Vec<UiPresetResolvedRow>,
        /// Cursor for the following page, if any.
        next: Option<UiPresetTarget>,
    },
    /// Bounded page of slots for manual capture.
    Slots {
        /// Provider slots in declaration order.
        rows: Vec<UiPresetSlotChoice>,
        /// Offset of the following page, if any.
        next: Option<u32>,
    },
    /// Effective settings on a member or preset.
    MemberOptions {
        /// Basic and native provider options.
        options: Vec<UiPresetOptionValue>,
    },
    /// Eligibility and direct group memberships.
    ForSource {
        /// The node supports a native preset provider.
        eligible: bool,
        /// All direct memberships of this source in authored order.
        memberships: Vec<UiPresetMembership>,
        /// The last successfully loaded whole preset in the current project.
        last_loaded: Option<NodeUuid>,
    },
    /// Presets containing local or inherited state for the requested member.
    Participation {
        /// Participating presets in request order.
        presets: Vec<NodeUuid>,
    },
    /// Elapsed progress of the least advanced active recall of the preset.
    Progress {
        /// A fraction between zero and one, or None when idle.
        elapsed_fraction: Option<f64>,
    },
    /// One clock sample for the active whole-preset loads.
    ActiveLoads {
        /// Newest active load for each running preset.
        loads: Vec<UiPresetLoadProgress>,
    },
    /// Bounded rectangle in column-major request order.
    MatrixCells {
        /// One array per requested column, in row request order.
        columns: Vec<Vec<UiPresetMatrixCell>>,
    },
    /// One page of declared and previously authored provider slots.
    MatrixSlots {
        /// Display labels and stable slot addresses.
        rows: Vec<UiPresetSlotChoice>,
        /// Total slots in this expansion.
        total: u32,
    },
}

/// Result of an accepted preset edit operation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiPresetEditResult {
    /// The source now belongs to the group.
    AddedMember {
        /// Created or existing membership.
        membership: UiPresetMembership,
        /// Runtime identity for workbench selection after the graph edit arrives.
        member_node: NodeId,
    },
    /// Capture results and availability warnings.
    Captured {
        /// Number of entries written or refreshed.
        written: u32,
        /// Number of redundant local entries removed.
        inherited: u32,
        /// Remaining number of local entries, including pins and exclusions.
        local_count: u32,
        /// Reasons members or slots could not be captured.
        warnings: Vec<String>,
    },
    /// Authored destinations were committed for recall.
    Recalled {
        /// Number of ordinary parameter destinations.
        parameters: u32,
        /// Unavailable destinations and inputs.
        warnings: Vec<String>,
    },
    /// There is no last loaded preset or it has no neighbor in this direction.
    NoAdjacentPreset,
    /// The typed member option edit was accepted.
    SetMemberOption,
    /// A stored Matrix cell edit was accepted.
    SetCell,
}
