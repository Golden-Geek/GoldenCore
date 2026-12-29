# Golden Presets

Golden stores each preset's local entries in `PresetStates`. A key combines the UUID of
the membership with the UUID of the affected node and, for provider-owned aspects, a
stable aspect name. The owning preset supplies the third identity. Membership identity
lets two providers capture the same target independently so resolution can attribute
conflicts and show the winning member.

An entry holds a typed Golden `ParamValue` and is local or pinned. An exclusion is an
explicit entry without a value. An absent key inherits. Stored references keep their
persistent target UUID and recovery hints while clearing the process-local cache.

The store keeps ordered pages of up to 256 entries. A snapshot shares the page index and
pages. Updating a shared snapshot copies the index and the affected page. Persistence
serializes entries in key order so page splits and edit order have no effect on the
encoded result. Decode validates keys, rejects duplicate entries and rebuilds the pages.

Preset Manager, group, membership, and preset are built-in Golden node types. A group
creates three real folders for Transition, Members, and Presets. The two collection
folders expose their own item catalogs, and each preset can own child presets. Duration,
the independent transition overrides, membership source, and recall timing are typed
parameters. The normalized Custom Curve uses the standard Curve node and its enabled
state.

Participation goes through `PresetProvider`. A node can supply its provider through
`Node::preset_provider`, and an application can register providers by node type while
configuring its engine. Providers declare typed options and defaults, capture and compare
state, resolve target addresses, and prepare native work before recall. Preview reads the
same resolved state through the provider's read-only graph context. Prepared actions
carry stable keys, dependencies and scheduling points for the transition scheduler.

Ordinary nodes can participate through their authored settings. The shared provider
captures editable, persistent parameters and the enabled state of disableable nodes
in the selected subtree. It follows owned children, keeps standalone parameter
members eligible for conflict precedence, and labels nested slots by their paths.
Provider registrations and specialized node providers take precedence. Hidden
descendants and runtime-only fields are omitted. Moving a live parameter out of
the subtree leaves the stored entry in place and stops applying it from that member.
Specialized providers can include a node's own Enabled slot through the shared
`NodeEnablementPreset` helper. It captures the authored flag and prepares a
metadata edit in the recall transaction.

The parameter provider reads authored values, enablement and the active controller's
configuration. Ordinary manual values remain inline. Configured controllers use a shared
typed payload with expressions, references, or the ordered animation settings and
curve or gradient leaves. Reference recovery hints survive persistence, and native
reference caches and controller diagnostics are omitted. Comparison uses the settings
that affect operation, including nested control modes, independently of recreated key IDs.

Preset edits use the same node mutation journal as other authored edits. Undo and Redo
hold native page snapshots. Project capture also shares the pages and collects their
referenced identities when materializing a save. Only presets can admit the optional
typed state field in a node record. Sparse baseline comparisons and bootstrap projections
do not include the stored cells. Application project decode reads the graph directly into
its typed records to avoid a second dynamic tree for large saves.

Subtree duplication uses Golden's complete UUID map. States whose memberships or targets
belong to the duplicate are remapped. References to nodes outside the duplicate retain
their established identities, including missing targets. The workbench should query
bounded ranges of preset data as needed.

Resolution reads the selected branch and uses the group's authored member order. Providers
expand each level's local inputs and exclusions, identifying the captured slot that
produced each destination. The closest preset wins for each affected target. At that
depth an explicit parameter or a node's own Enabled slot wins, then the earliest
member in the group. A winning
exclusion leaves the target alone. Conflicts report only the other contenders at the
winning depth. If a member or source is unavailable, its most recent stored entry is
available for recovery on the unresolved query.

Resolution is lazy. Repeated reads share a bounded cache of recent branches. The lookup
records the levels, membership order, authored options, provider registrations and
provider graph reads used by the branch. It also tracks where a live target sits in the
hierarchy and the UUID of every target, including missing ones. Authored edits, moves
and identity changes remove only the branches that depended on the changed input.
Providers use the read context for authored inputs that influence declaration and
expansion. The cache has no periodic work.

Member and preset hierarchy pages follow the ordinary child order. Stored cell and
resolved target pages seek exclusively after a stable key. Duration and curve requests
walk the same branch and pick their closest overrides independently. An explicitly
overridden, disabled Curve selects smoothstep.

The engine indexes locally stored member and capture addresses by preset UUID. Writes
and history replay compare the sparse store's page snapshots and skip shared pages.
Reverse lookups are paged in preset UUID order and include exclusions and pins.
Membership removal uses this index to find affected local cells. A branch query
provides the effective targets after provider expansion and inheritance.

Capture reads live authored state and validates the selected providers before committing
one history edit. Changed Only compares each expanded address with the parent's resolved
value or the provider's declared default, then removes equal local entries to restore
inheritance. A parent exclusion counts as an explicit difference. Pins keep their
status and bulk capture preserves exclusions. Explicitly capturing an excluded slot
replaces it with a local value. Update refreshes existing local and pinned entries.
Unavailable members and slots are reported and their stored values stay available.

Each member owns its base timing and provider Parameters. A preset creates a real
Member Overrides folder only when needed. Each row references its membership and
contains the explicitly overridden typed Parameters. Effective options follow the
selected branch independently by setting. Capture and expansion both use these
options. Clearing an override removes its Parameter and any empty row, restoring
the inherited value. Project duplication remaps the membership reference using the
same reference rules as other authored nodes.

Providers can declare group-scoped capture filters. They are typed Parameters in
the membership's Capture Filters folder and are available in the group editor.
Golden creates missing filters when opening an earlier project or adding its
source to a group. The provider can use them to select slots for capture and
resolution throughout the group.

Removing a membership through Golden's standard node edits removes its local stored
cells and override rows from the surviving presets in its group. The cleanup joins
the originating edit journal, so one Undo restores the member, cells and overrides.
Deleting the source leaves its persistent reference and saved state available for
recovery.

Recall preflight reads the resolved winners for the whole preset, one membership,
or specific target addresses. It samples each live Parameter and resolves the
winning member's timing from the selected branch. Timed recalls prepare the shared
Curve and elapsed fractions. Automatic and interpolated choices use Set at End
for discrete values and CSS values with different units. An immediate request
prepares a zero-duration transition.

The prepared value proposal uses the same coupled-parameter validation as ordinary
atomic Golden edits. The plan carries persistent identities for unavailable targets,
members and controller references. Provider actions use stable keys and a
deterministic order. Preflight rejects duplicate actions, invalid fractions,
unavailable prerequisites and cycles before invoking any action handler.

Immediate recall builds controller settings as typed Golden nodes before opening the
edit journal. It restores ordinary values, enablement, controller configuration and
provider-owned authored edits in one transaction. Animation settings use Golden's
declared parameter constraints, curve keys and gradient stops. Rebuilt settings keep
their persistent identities when available, and references inside a copied controller
follow the reconstructed settings.

Provider handlers for a zero-duration recall run after commit. If recall is part of
an enclosing application edit, its handlers wait for the enclosing commit. Undo and
Redo replay the authored destinations through Golden history.

Timed recall uses the same authored transaction. A temporary output on the live
Parameter holds its previous value and enablement until its track advances. The
engine clock samples the shared easing once per recall per tick. Interpolation
supports numeric, vector, color and compatible CSS values. Discrete and percentage
tracks release against elapsed time, including when a tick crosses the threshold.
The output reaches normal node consumers and UI events without adding per-frame
edits. Project saves contain the authored destination, and reload starts with no
active transition.

Active tracks blend toward the Parameter's current controller sample. Binding groups
prefer a source outside the transition when available, so blended values cannot
become the source of binding feedback. A new recall samples the visible value and
takes ownership of its selected targets. Matching provider actions receive interruption
and their previous completion actions are retired.

Expressions and animations can publish a fresh controller sample during the current
tick. An interpolated target combines it with the easing already evaluated for that
tick. Committed target edits and deletion invalidate pending provider work for that
identity. History records the recall's runtime generation so Undo also retires actions
whose authored edits were made on other nodes. A rolled-back edit leaves scheduled work
eligible to run.

Runtime samples still reach the value cache, UI event stream and routed consumers.
Live dispatch skips built-in parameters whose inboxes have no callbacks or handles
to synchronize. Subscribed listeners and interested ancestors receive their events.

## Project authoring operations

An application enables Presets with `ProjectLifecycle::presets_enabled`. Golden seeds
one project-owned Manager at startup and adds it to older projects on load. The
Manager and its descendants use the ordinary graph, creation catalog and Inspector.
The saved Manager keeps its UUID across load.

Workbenches and automation use `invokeAppOperation` with the `golden.presets`
namespace. Scripts call `gc.invokeAppOperation` with the same operation and payload,
and receive the result in `onAppOperationResult`. The requests and results have shared
Rust and generated TypeScript contracts in `golden_protocol` and `golden_ui`.

| Operation | Payload kinds |
| --- | --- |
| `edit` | `addMember`, `saveSource`, `capture`, `recall`, `setMemberOption` |
| `inspect` | `preset`, `slots`, `memberOptions`, `forSource`, `progress` |

Operate on groups, members, presets and targets by UUID. The standard node intents
still own rename, reorder, nested preset creation and removal. `addMember` can create
a group and assign its first source in one transaction. Repeating an add to the same
group returns the existing membership. Native source providers declare the typed
options that are initially materialized on the member.

`capture` supports include all, changed only, manual selection of memberships or
individual slots, and update of all local entries or one membership's local entries.
`saveSource` accepts an optional aspect such as `node-enabled` to capture a
single slot while adding the source membership in the same history entry.
`recall` accepts immediate or timed mode and can apply
all destinations, one membership's winning destinations, or explicit target addresses.
The enclosing application transaction owns history. A rejected operation rolls back
authored changes, and recall handlers run after commit.

`inspect` preserves history. It reads resolved timing and target origins, including
competing members, effective member options, provider slot choices and active recall
progress from the engine clock. The resolved rows and slot choices return bounded
pages. Clients refresh progress on demand while a recall is active.

## Workbench

The Preset Manager dock panel shows groups and nested presets in one Outliner.
The optional member pane displays the selected group's real Folder hierarchy
and previews the selected preset's resolved state. Drag the divider or use
the arrow keys while it has focus to resize the pane. The dock layout saves
the width. The group and preset Inspectors share the member rows. Group members own defaults. A preset can store
individual overrides and clear them to inherit. Interpolatable parameters
default to **Interpolate**. Discrete parameters default to **Set at Start**
and support **Set at End**, **Set at %**, and **Disabled** as alternatives.
Aggregate providers continue to control their own scheduled actions.
The preset Member List button cycles through this preset, preset and inherited
members, and all group members. Rows distinguish saved values, inherited values
and group members that have no saved value in the selected branch.
The runtime keeps authored member order across all the views, including the
Preset Matrix.

Choose **Save** for all, changed or manually selected state. **Update** refreshes
local state. **Load** uses the preset transition and **Set** applies immediately.
A source's context menu can save it into a preset, remove its contribution, or
remove its group memberships. Saving a new source adds it to the group in the
same history entry. Both Outliners and the corresponding Matrix column
highlight the last loaded whole preset in the current project. Golden includes
its identity in runtime snapshots and updates it when a whole-preset load
commits. A reconnect restores the marker, and opening another project starts
with that project's runtime state. The same identity supplies the **Last Loaded**
menu action.
Removing a member from a preset clears its local state and prevents inheritance
from earlier ancestors until explicitly restored or replaced by new local state.

Each preset has a Members Folder in the project tree. Editable stored slots
are standard typed Parameter children of a member's Folder. Golden's usual
parameter widgets use the same nodes in the Inspector, Manager and Matrix.
Writing a saved value updates the compact preset state in the same history
entry. The Enabled slot uses a Boolean control that edits the saved flag.
Load or Set applies that flag to the source node. The pages also retain captured
controllers and provider actions. The group's authored order drives the compact member list.
Drag a node's Enabled dot onto a preset row or Matrix column to save just the flag.
The dot's context menu also saves or excludes the flag for an individual preset.

**Load** and **Direct Load** are ordinary Trigger parameters. They queue the
shared preset operation after the trigger is admitted. A whole-preset load
retires active transitions belonging to descendant presets. A descendant's
remaining tracks hand off to their committed destinations. Unrelated presets
can keep transitioning. Both Outliners and the Matrix column headers mark the
newest load in Golden pink and other active loads in blue. They share one
engine-clock progress query while presets are transitioning. The Outliner
fills the preset row as it loads, with a bright line along its bottom edge.
The Matrix animates the line inside the column header. A preset's enabled
Duration and Interpolation Curve take precedence over their inherited settings.
Group Duration and Curve supply the fallback. Loading an older project upgrades
the former transition toggles and gives its editable stored values ordinary
parameter nodes before publishing the project graph.

### Hover preview

The workbench session tracks hovered nodes and controls inside the viewport.
Hovering a source looks up the visible preset rows, including destinations
expanded by an aggregate provider. The session's Preview on hover control defaults to on and projects the hovered preset into visible
Inspector and Dashboard controls. Specialized editors can register an
address with `observePresetPreview` and render the typed destination from
`session.presetPreview`. The Outliner rounds decimal preview values to at most
three decimal places. Numeric controls draw the preset's name on the slider
and show the captured number in its value field. Other previews fill the parameter's value area
while the pointer is over the preset. Local and inherited destinations use
distinct colors, with the originating preset and provider available on each preview.
Hover a preset to preview the saved flag on each visible Enabled dot. Hover a dot
to see that flag on visible preset rows and Matrix columns.

The runtime serves these batches with the observation capability. It checks
the project generation on the engine actor and asks the winning provider for
its pure preview description. The request makes no edit, prepares no recall
actions and publishes no runtime changes. The session aborts obsolete reads
and checks the active hover, project, snapshot, history and live target
identity before showing a result. A refresh in the same document keeps the
current preview until its replacement arrives. An active edit gesture takes
precedence.

### Preset Matrix

The Preset Matrix follows selection within a preset group and keeps that group
when selection moves elsewhere. Its panel tab can lock the displayed group.
Double-click a preset's column label or focus it and press F2 to rename the
preset through the ordinary Golden node edit. The Matrix reads the ordered
preset tree from the ordinary Golden graph and renders a window of member and
slot rows and preset columns with fixed-size cells and pinned headers.
A parent header leads a horizontal wrap around its descendant columns. Nested
parents add inner wraps. Each wrap uses its parent's preset color and stays
visible when its parent header scrolls out of view. Right-click a header for
the preset's context menu, including **Set Color**. The pinned **Live value**
column shows each ordinary parameter's current Golden editor even while
hover previews appear elsewhere. Editing it changes the source value directly.
Collapse the column at its header to make room for more presets. The workspace
remembers that choice. Direct parameter members occupy one row. Expanding an aggregate member reads
slot labels and addresses in pages using the selected column's provider
options, and exposes live editors for its ordinary parameter slots. The `matrixCells` inspection returns
up to 48 requested rows by 12 requested columns. The graph snapshot carries
the axes, while the matrix query carries the captured values and origin data.
Viewport requests retain the current projection while the new window loads.
Changing the session, project or group clears the previous projection.
A history change refreshes the projection in place.

Cells show the closest authored entry, the resolved value for an individual
destination, inheritance and any missing target or competing membership.
The branch cache tracks winning destinations by membership and indexes
expanded slots and conflicting claims. A Matrix read can look up an ordinary
parameter slot directly and does not walk the full resolved state per cell.

Save uses the ordinary manual selection operation. Set selects
the winners supplied by that membership and captured slot, including any
expanded destinations. `setCell` updates the sparse preset page in one
history edit. It can write a typed parameter value, pin an effective
entry, exclude a slot or remove the local entry to restore inheritance.
Cells embed the ordinary controls for the stored parameter. Inherited
cells read the ancestor's control and can create a local value with the
override button. Save, Set, pin, exclusion and inheritance actions are
available from the cell's context menu. A stored edit leaves the live value
until Load or Set applies the destination.

## Preset Command

Add a Preset Command under the Manager and assign its Preset reference. Execute
reads the typed Operation and the optional Member reference. Save Member
requires a membership. Update, Load and Set use all eligible entries or only the
assigned member. Inspect reads the first 16 targets and returns the next page
cursor alongside the timing and conflict summary.

Commands pass through the same bounded application operation service as the
workbench and scripts. They start after their originating edit commits and retire
queued work when the node is disabled or removed. Each accepted or rejected
request publishes the standard reply envelope internally on the transient
`golden.presets.commandResult` event. Hosted scripts can call the command's
`execute(requestId)` method or use `gc.invokeAppOperation` directly. Inspect leaves
the document and its history unchanged.

## Runtime publication and qualification

The production actor forwards a complete tick to the UI read model before
trimming the engine's replay history. The read model keeps a full value burst
available for scoped replay and coalesces it with previous values in time
order. Replay slots use indexed replacement and compact unused space without
changing cursors or crossing authored event boundaries. Large recalls update
the current projection even when one tick exceeds the usual replay capacity.

The `preset_scale` fixture stores one million entries across 100 presets.
The production workload paces 10,000 live targets for one minute at 60 Hz
and verifies the live values and the UI projection. It also measures cold
and cached recall, interruption, capture, and previews of 64 visible targets.
The codec test measures save and load across repeated samples and checks each
restored entry. The basic interpolation kernel has a separate allocation test.
