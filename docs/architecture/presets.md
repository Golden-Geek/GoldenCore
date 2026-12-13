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
depth an explicit parameter wins, then the earliest member in the group. A winning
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

Removing a membership through Golden's standard node edits removes its local stored
cells and override rows from the surviving presets in its group. The cleanup joins
the originating edit journal, so one Undo restores the member, cells and overrides.
Deleting the source leaves its persistent reference and saved state available for
recovery.
