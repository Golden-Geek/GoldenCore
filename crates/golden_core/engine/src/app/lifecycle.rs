//! Public app policy and lifecycle hooks, independent of host and persistence plumbing.

use super::{ProjectFileSpec, add_default_project_nodes};
use crate::{
    engine::Engine,
    extensions::{ContractResult, ExtensionBuilder, ExtensionCatalogContext, ModuleExtensions},
    node::{DashboardNode, Folder, Node, NodeMeta},
};

/// App node contract required by the default runtime host.
pub trait ProjectNode: Node {
    /// Creates one node from its default constructor path without applying persisted data.
    fn project_create_node(node_type: &str) -> Option<Self>
    where
        Self: Sized;

    /// Recreates one node from project persistence payload.
    fn project_decode_node(node_type: &str, data: &serde_json::Value, meta: &NodeMeta) -> Result<Self, String>
    where
        Self: Sized;
}

/// App-controlled lifecycle hooks for engine recreation and new-project setup.
pub trait ProjectLifecycle: ProjectNode + From<Folder> + From<DashboardNode> {
    /// Validates app-owned document schemas before sparse expansion or recoverable decoding.
    /// Rejections are fatal even during recovery; this pure hook must not modify records.
    fn validate_project_file(_project: &crate::engine::ProjectFile) -> Result<(), String> {
        Ok(())
    }

    /// Bounded declared-child expansion allowed during new-project and project-load setup.
    fn project_lifecycle_limits() -> crate::engine::LifecycleLimits {
        crate::engine::LifecycleLimits::default()
    }

    /// Stable application identifier used by discovery and client state isolation.
    fn application_id() -> &'static str {
        "golden"
    }

    /// Human-readable application name used by generic desktop hosts.
    fn application_display_name() -> &'static str {
        Self::project_file_spec().display_name
    }

    /// Application release version advertised independently of the UI protocol version.
    fn application_version() -> &'static str {
        "0.0.0"
    }

    /// Creates the root node used for fresh engine instances.
    fn create_project_root() -> Self {
        Folder::new("Root").into()
    }

    /// Declares the project file label and extension used by hosts and UIs.
    fn project_file_spec() -> ProjectFileSpec {
        ProjectFileSpec::default()
    }

    /// Directory name under the OS app-data root for host-managed app data.
    fn app_data_directory_name() -> &'static str {
        Self::project_file_spec().display_name
    }

    /// File name used for the host-managed Preferences tree.
    fn preferences_file_name() -> &'static str {
        "preferences.json"
    }

    /// Default port offered by the shared host's opt-in OSCQuery service.
    fn oscquery_default_port() -> u16 {
        42000
    }

    /// Declares app-wide typed Preferences, before the host starts the live engine.
    /// Extend the default tree with real app-owned nodes; keep external IO out of this hook.
    /// Missing declarations are merged without resetting saved values or identities.
    fn preferences_tree(default_data_folder: String) -> crate::edit::NodeTree {
        super::default_preferences_tree(default_data_folder)
    }

    /// Opts into typed Project Settings. Their declarations belong to the document and
    /// are merged into new and loaded projects while retaining authored values.
    fn project_settings_tree() -> Option<crate::edit::NodeTree> {
        None
    }

    /// Installs the shared project-owned Presets and its authoring operations.
    fn presets_enabled() -> bool {
        false
    }

    /// Registers contracts from explicitly enabled Golden modules, before the app.
    /// Registration describes capabilities and installs callables without invoking them.
    fn register_extension_modules(_modules: &mut ModuleExtensions<'_>) -> ContractResult<()> {
        Ok(())
    }

    /// Registers the app's own contracts without reading or starting a project.
    fn register_extensions(_builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        Ok(())
    }

    /// Additional package references stored by an application, beyond Golden
    /// authored types, project decisions and modifiers. Used to protect dependencies
    /// during cleanup. Project references never grant installation authority.
    fn project_extension_packages(
        _engine: &Engine<Self>,
    ) -> ContractResult<std::collections::BTreeSet<crate::extensions::PackageId>>
    where
        Self: Sized,
    {
        Ok(Default::default())
    }

    /// Reads the ordered, enabled modifier choices from the application's authored Golden nodes.
    /// Called on the control actor before decision dispatch and registry publication.
    fn extension_modifier_selections(
        _engine: &Engine<Self>,
    ) -> ContractResult<Vec<crate::extensions::ModifierSelection>>
    where
        Self: Sized,
    {
        Ok(Vec::new())
    }

    /// Maps a locally approved observation scope to an app-owned feature, type and field allowlist.
    fn extension_observation_scope(
        _scope: &crate::extensions::LocalId,
    ) -> Option<crate::application::ExtensionObservationScope> {
        None
    }

    /// Opts a scoped observer into autonomous commands on the listed fields.
    /// The caller still needs the applicable local grants and the live field binding.
    fn extension_reaction_fields(
        _scope: &crate::extensions::LocalId,
    ) -> std::collections::HashSet<crate::node::DeclId> {
        std::collections::HashSet::new()
    }

    /// Maps a user gesture scope to its editable target and fields.
    fn extension_gesture_scope(
        _scope: &crate::extensions::LocalId,
    ) -> Option<crate::application::ExtensionProjectScope> {
        None
    }

    /// Applies an application edit declared by an authorized extension viewport.
    /// The actor has checked the grants, target attachment and input bounds. The
    /// application validates that the view/action belongs to its feature and
    /// queues ordinary engine edits inside the host's atomic history boundary.
    fn apply_extension_viewport_action(
        _engine: &mut Engine<Self>,
        _view: &crate::extensions::QualifiedId,
        _target: crate::node::NodeId,
        _action: &crate::extensions::ExtensionViewportAction,
        _input: crate::extensions::ExtensionViewportActionInput,
    ) -> Result<(), String>
    where
        Self: Sized,
    {
        Err("the application does not implement this viewport action".into())
    }

    /// Routes an approved pointer sample to transient application state. The view and
    /// target have been authorized on the actor. The application fences continuing
    /// input by the gesture, client lifetime, and the consuming feature's lifetime.
    fn apply_extension_viewport_pointer(
        _engine: &Engine<Self>,
        _view: &crate::extensions::QualifiedId,
        _target: crate::node::NodeId,
        _tool: &crate::extensions::LocalId,
        _client: &crate::application::UiClientLease,
        _gesture: uuid::Uuid,
        _input: crate::extensions::ExtensionViewportPointer,
    ) -> Result<(), String>
    where
        Self: Sized,
    {
        Err("the application does not implement this viewport pointer tool".into())
    }

    /// Prepares an admitted declarative contribution as an ordinary Golden blueprint.
    /// Preparation runs off the actor and may not acquire live resources or edit a project.
    fn prepare_extension_catalog(
        _entry: &crate::extensions::ResolvedContribution,
    ) -> ContractResult<crate::blueprints::BlueprintDecl<Self>>
    where
        Self: Sized,
    {
        Err(Box::new(crate::extensions::Diagnostic::new(
            crate::extensions::DiagnosticPhase::Prepare,
            crate::extensions::DiagnosticCode::Unsupported,
            "application has no factory for this catalog contribution",
        )))
    }

    /// Prepares a catalog entry that can include checked settings from the contributing package.
    fn prepare_extension_catalog_with_context(
        entry: &crate::extensions::ResolvedContribution,
        _context: &ExtensionCatalogContext<'_>,
    ) -> ContractResult<crate::blueprints::BlueprintDecl<Self>>
    where
        Self: Sized,
    {
        Self::prepare_extension_catalog(entry)
    }

    /// Applies runtime-only engine setup that must run on every recreation.
    fn configure_engine(_engine: &mut Engine<Self>) -> Result<(), String>
    where
        Self: Sized,
    {
        Ok(())
    }

    /// Validates a user/transport intent before any mutation or history boundary is entered.
    /// App policy may require a domain intent instead of generic structural edits to owned nodes.
    /// Pure engines remain independent of app policy; default application hosts use this hook.
    fn validate_ui_intent(_engine: &Engine<Self>, _intent: &crate::ui_sync::UiEditIntent) -> Result<(), String>
    where
        Self: Sized,
    {
        Ok(())
    }

    /// Handles a recognized app-owned read without entering a mutation/history boundary.
    ///
    /// Return `None` to route the request to `apply_app_operation`; `Some(Err(..))` rejects
    /// a recognized query without falling back to mutation. The host settles pending engine
    /// edits before this call. Queries must not perform external effects or mutate shared
    /// runtime state through interior mutability. Results use the ordinary admission/callback
    /// path, including script result limits. No post-mutation settlement hook runs for reads.
    fn query_app_operation(
        _engine: &Engine<Self>,
        _namespace: &str,
        _operation: &str,
        _payload: &serde_json::Value,
    ) -> Option<Result<serde_json::Value, String>>
    where
        Self: Sized,
    {
        None
    }

    /// Applies one app-owned operation inside the host's atomic edit/history boundary.
    ///
    /// Validate domain policy here, queue authored changes through engine edits, and
    /// return the app's result DTO. Do not mutate node state directly or perform
    /// external side effects: a later lifecycle failure rolls authored edits back.
    /// The caller receives the result only after all queued edits have stabilized.
    fn apply_app_operation(
        _engine: &mut Engine<Self>,
        namespace: &str,
        operation: &str,
        _payload: serde_json::Value,
    ) -> Result<serde_json::Value, String>
    where
        Self: Sized,
    {
        Err(format!("unsupported app operation '{namespace}.{operation}'"))
    }

    /// Resolves an app operation to a typed extension command for the production runtime.
    /// Return `None` to keep ordinary query and mutation dispatch. This hook only decodes
    /// the request and captures callbacks. The actor checks project policy and commits writes.
    fn extension_app_operation(
        _namespace: &str,
        _operation: &str,
        _payload: &serde_json::Value,
    ) -> Option<Result<crate::application::ExtensionAppOperation<Self>, String>>
    where
        Self: Sized,
    {
        None
    }

    /// Seeds a fresh project with default content.
    fn initialize_new_project(engine: &mut Engine<Self>) -> Result<(), String>
    where
        Self: Sized,
    {
        add_default_project_nodes(engine);
        Ok(())
    }

    /// Applies post-load setup after deserializing a project file.
    fn project_opened(_engine: &mut Engine<Self>) -> Result<(), String>
    where
        Self: Sized,
    {
        Ok(())
    }

    /// Settles app-owned backend operations requested by ordinary node edits.
    ///
    /// The default runtime invokes this on its authoritative control thread
    /// after UI/headless transactions and runtime ticks. Implementations may
    /// perform atomic, app-specific structural operations that require access
    /// to persistence codecs and therefore cannot run inside a node callback.
    fn settle_pending_operations(_engine: &mut Engine<Self>) -> Result<(), String>
    where
        Self: Sized,
    {
        Ok(())
    }

    /// Performs app-owned, detached candidate validation before live resource handoff.
    ///
    /// Implementations may inspect or mutate only `engine`. They must not acquire output devices,
    /// bind listening sockets, publish externally, or otherwise assume the candidate is live.
    /// Any edits queued here are settled and compiled while the current project remains active.
    fn prepare_project_candidate(_engine: &mut Engine<Self>) -> Result<(), String>
    where
        Self: Sized,
    {
        Ok(())
    }
}
