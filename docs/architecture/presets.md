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
