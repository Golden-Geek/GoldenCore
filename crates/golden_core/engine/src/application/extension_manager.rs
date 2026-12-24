use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

pub use crate::extensions::{ExtensionCandidatePhase, ExtensionCandidateStatus, ExtensionChange, ExtensionStatus};

use crate::{
    app::ProjectLifecycle,
    blueprints::BlueprintDecl,
    extensions::{
        ActiveExtension, ContentDigest, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExecutionClass,
        ExtensionActivationReview, ExtensionCatalogContext, ExtensionLease, ExtensionRegistryReport, GrantSet,
        HostPlatform, MAX_REGISTRATIONS, ModifierSelection, PackageArtifact, PackageId, PackageOrigin, PackageProfile,
        PackageSelection, PackageStore, PackageVersion, Participation, PermissionKind, PermissionScope,
        PreparedAuthoredType, PublishedRoutes, QualifiedId, RegistrySnapshot, ResolutionInput, ResolutionPlan,
        ResolvedPackage, SdkExport, WireCounter, extension_blueprint_id,
        guest::{GuestHost, GuestProgram, GuestScript, GuestWorker, QuotaPermit, RequestQuota},
        modifier_selections,
        native_helper::NativeHelperTrust,
        prepare_package_commands, prepare_published_decisions, prepare_services, prepare_views, resolve_extensions,
        sort_diagnostics, validate_modifier_candidate,
    },
};

mod development;
mod installation;
use development::{DevelopmentEdit, DevelopmentRequest, DevelopmentRevisions, DevelopmentSessions, attachments};
pub use development::{ExtensionDevelopmentCandidate, ExtensionDevelopmentSession};
use installation::{InstallationChange, LiveInstallation, PendingInstall};
mod native;
#[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
pub use native::NativeD3d11Subscription;
pub use native::{NativeEventSubscription, NativeStreamSample, NativeStreamSubscription};
use native::{NativeOwners, NativeRoutes};
pub(crate) use native::{NativeWorker, PendingNativeCall, supports_native_helpers};

use super::{
    ProductionRuntime,
    extension_catalog::{self, CatalogFence, CatalogPublication},
    publish_event_capture,
};

const MAX_PREPARATIONS: usize = 8;
const MAX_RETIRING_GENERATIONS: usize = 2;
const REMOVE_RETIREMENT_BUDGET: Duration = Duration::from_secs(2);
const NATIVE_LAUNCH_PATH: &str = "/variants/nativeLaunch";

fn native_review_platform(platform: Option<&HostPlatform>) -> ContractResult<&HostPlatform> {
    platform
        .filter(|platform| {
            supports_native_helpers()
                && platform.os.as_str() == std::env::consts::OS
                && platform.arch.as_str() == std::env::consts::ARCH
        })
        .ok_or_else(|| {
            extension_error(
                DiagnosticCode::Unsupported,
                "native helper ownership is unavailable on this host",
            )
        })
}

pub(super) struct ManagerState {
    store: Option<PackageStore>,
    progress: Mutex<Progress>,
    serial: AtomicU64,
    pending: AtomicUsize,
    publishing: AtomicBool,
    closed: AtomicBool,
    guest_host: GuestHost,
    native_owners: NativeOwners,
    pub(crate) files: Arc<crate::extensions::file_broker::FileBroker>,
    network: Arc<crate::extensions::network_broker::NetworkBroker>,
    devices: Arc<crate::extensions::device_broker::DeviceBroker>,
}

struct Progress {
    profile: PackageProfile,
    install: Option<Arc<PendingInstall>>,
    // Visible from the actor swap until the full profile is durable.
    live_installation: Option<LiveInstallation>,
    development: DevelopmentSessions,
    candidate: Option<ExtensionCandidateStatus>,
    retiring: Vec<RetiringExtension>,
    unsaved: Option<Unconfirmed>,
    pending_revocations: BTreeSet<(PackageSelection, PermissionScope)>,
    guest_faults: BTreeMap<PackageId, (ActiveExtension, Diagnostic)>,
}

struct RetiringExtension {
    identity: ActiveExtension,
    worker: Arc<GuestWorker>,
}

impl Progress {
    fn prune_retired(&mut self) {
        self.retiring.retain(|entry| !entry.worker.is_retired());
    }

    fn effective_grants(&self, mut grants: GrantSet) -> GrantSet {
        for (selection, permission) in &self.pending_revocations {
            grants.revoke(selection, permission);
        }
        grants
    }
}

struct Unconfirmed {
    expected: PackageProfile,
    enabled: BTreeMap<PackageId, ContentDigest>,
    failure: Diagnostic,
}

impl ManagerState {
    #[cfg(test)]
    pub(super) fn pending_preparations(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn guest_host(&self) -> &GuestHost {
        &self.guest_host
    }

    #[cfg(test)]
    pub(super) fn set_guest_reply_hook(&self, hook: crate::extensions::guest::GuestReplyHook) {
        *self.guest_host.before_reply.lock().unwrap() = Some(hook);
    }

    pub(super) fn reserve_request(&self, bytes: usize) -> ContractResult<QuotaPermit> {
        self.guest_host.reserve_request(bytes)
    }

    pub(super) fn new(store: Option<PackageStore>) -> ContractResult<Self> {
        let profile = store
            .as_ref()
            .map(PackageStore::profile)
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            store,
            progress: Mutex::new(Progress {
                profile,
                install: None,
                live_installation: None,
                development: DevelopmentSessions::default(),
                candidate: None,
                retiring: Vec::new(),
                unsaved: None,
                pending_revocations: BTreeSet::new(),
                guest_faults: BTreeMap::new(),
            }),
            serial: AtomicU64::new(0),
            pending: AtomicUsize::new(0),
            publishing: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            guest_host: GuestHost::default(),
            native_owners: NativeOwners::default(),
            files: Arc::default(),
            network: Arc::default(),
            devices: Arc::default(),
        })
    }

    fn store(&self) -> ContractResult<&PackageStore> {
        self.store
            .as_ref()
            .ok_or_else(|| extension_error(DiagnosticCode::Unavailable, "this host has no extension profile"))
    }

    fn ensure_open(&self) -> ContractResult<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(extension_error(
                DiagnosticCode::Cancelled,
                "extension manager is shutting down",
            ));
        }
        Ok(())
    }

    fn begin(
        self: &Arc<Self>,
        change: Option<ExtensionChange>,
        development: Option<&DevelopmentRequest>,
    ) -> ContractResult<Preparation> {
        self.ensure_open()?;
        let mut progress = self.progress.lock().expect("extension progress poisoned");
        if let Some(request) = development {
            request.check(&progress.development)?;
        }
        self.pending
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                (value < MAX_PREPARATIONS).then_some(value + 1)
            })
            .map_err(|_| extension_error(DiagnosticCode::Busy, "extension preparation capacity exhausted"))?;
        let Some(serial) = self.serial.load(Ordering::Relaxed).checked_add(1) else {
            self.pending.fetch_sub(1, Ordering::AcqRel);
            return Err(extension_error(
                DiagnosticCode::Deferred,
                "extension generation counter exhausted",
            ));
        };
        let serial = WireCounter::new(serial);
        self.serial.store(serial.get(), Ordering::Release);
        progress.candidate = Some(ExtensionCandidateStatus {
            serial,
            change,
            phase: ExtensionCandidatePhase::Preparing,
            diagnostic: None,
        });
        Ok(Preparation {
            manager: self.clone(),
            serial,
            install: None,
        })
    }

    fn begin_publish(&self) -> ContractResult<Publication<'_>> {
        self.ensure_open()?;
        self.publishing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| extension_error(DiagnosticCode::Busy, "another extension publication is in progress"))?;
        Ok(Publication(&self.publishing))
    }

    pub(super) fn close(&self, registry: &RegistrySnapshot) {
        self.closed.store(true, Ordering::Release);
        self.native_owners.close();
        self.files.shutdown();
        self.network.shutdown();
        self.devices.shutdown();
        for lease in registry.leases.values() {
            lease.revoke();
        }
        for worker in registry.guests.values() {
            worker.cancel();
        }
    }
}

struct Publication<'a>(&'a AtomicBool);

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Preparation {
    manager: Arc<ManagerState>,
    serial: WireCounter,
    install: Option<InstallationChange>,
}

impl Preparation {
    fn check(&self) -> ContractResult<()> {
        self.manager.ensure_open()?;
        if let Some(install) = &self.install {
            self.manager
                .progress
                .lock()
                .expect("extension progress poisoned")
                .check_install(install.reference)?;
        }
        if self.manager.serial.load(Ordering::Acquire) != self.serial.get() {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "extension candidate was superseded",
            ));
        }
        Ok(())
    }

    fn phase(&self, phase: ExtensionCandidatePhase, diagnostic: Option<Diagnostic>) {
        let mut progress = self.manager.progress.lock().expect("extension progress poisoned");
        if let Some(candidate) = progress
            .candidate
            .as_mut()
            .filter(|candidate| candidate.serial == self.serial)
        {
            candidate.phase = phase;
            candidate.diagnostic = diagnostic;
        }
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        let mut progress = self.manager.progress.lock().expect("extension progress poisoned");
        if progress.candidate.as_ref().is_some_and(|candidate| {
            candidate.serial == self.serial && candidate.phase != ExtensionCandidatePhase::Failed
        }) {
            progress.candidate = None;
        }
        self.manager.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A checked candidate held privately until the host publishes it.
pub struct PreparedExtensionChange<T: ProjectLifecycle> {
    admission: Preparation,
    base: Arc<RegistrySnapshot>,
    next: Arc<RegistrySnapshot>,
    fence: CatalogFence,
    blueprints: Vec<BlueprintDecl<T>>,
    retiring: Vec<ExtensionLease>,
    catalog: CatalogPublication,
    expected: PackageProfile,
    enabled: BTreeMap<PackageId, ContentDigest>,
    restore: bool,
    disable: bool,
    modifiers: Vec<ModifierSelection>,
    development: DevelopmentRevisions,
    development_edit: Option<DevelopmentEdit>,
}

impl<T: ProjectLifecycle> PreparedExtensionChange<T> {
    /// Ordered generations that will be revoked at publication.
    pub fn retirement_order(&self) -> impl Iterator<Item = &ActiveExtension> {
        self.retiring.iter().map(ExtensionLease::identity)
    }
}

/// Trusted local adapter to the one extension manager in a production runtime.
pub struct ExtensionManager<T: ProjectLifecycle> {
    runtime: ProductionRuntime<T>,
}

impl<T: ProjectLifecycle> ExtensionManager<T> {
    pub(super) fn new(runtime: ProductionRuntime<T>) -> Self {
        Self { runtime }
    }

    fn state(&self) -> &Arc<ManagerState> {
        &self.runtime.inner.extension_manager
    }

    /// Bind an explicitly selected local directory and access mode to a file scope
    /// declared by this exact staged package. Local grant approval is separate.
    pub fn bind_file_root(
        &self,
        selection: &PackageSelection,
        scope: &crate::extensions::LocalId,
        directory: &Path,
        access: crate::extensions::FileRootAccess,
    ) -> ContractResult<()> {
        let artifact = self.state().store()?.staged(&selection.package, selection.digest)?;
        if !artifact
            .manifest()
            .permissions
            .iter()
            .any(|need| need.kind == PermissionKind::File && &need.scope == scope)
        {
            return Err(extension_error(
                DiagnosticCode::PermissionDenied,
                "the package does not declare this file scope",
            ));
        }
        self.state()
            .files
            .bind(selection.clone(), scope.clone(), directory, access)
    }

    /// Withdraw this local directory binding, including from active calls.
    pub fn unbind_file_root(&self, selection: &PackageSelection, scope: &crate::extensions::LocalId) {
        self.state().files.unbind(selection, scope);
    }

    pub(crate) fn file_broker(&self) -> &Arc<crate::extensions::file_broker::FileBroker> {
        &self.state().files
    }

    /// Bind one host-selected HTTP(S) route to a declared network scope for the exact staged package.
    /// The local grant is checked separately when the application starts a service call.
    pub fn bind_http_endpoint(
        &self,
        selection: &PackageSelection,
        scope: &crate::extensions::LocalId,
        endpoint: crate::extensions::HttpEndpoint,
    ) -> ContractResult<()> {
        let artifact = self.state().store()?.staged(&selection.package, selection.digest)?;
        if !artifact
            .manifest()
            .permissions
            .iter()
            .any(|need| need.kind == PermissionKind::Network && &need.scope == scope)
        {
            return Err(extension_error(
                DiagnosticCode::PermissionDenied,
                "the package does not declare this network scope",
            ));
        }
        self.state().network.bind(selection.clone(), scope.clone(), endpoint)
    }

    /// Withdraw this local endpoint binding, including from active calls.
    pub fn unbind_http_endpoint(&self, selection: &PackageSelection, scope: &crate::extensions::LocalId) {
        self.state().network.unbind(selection, scope);
    }

    pub(crate) fn network_broker(&self) -> &Arc<crate::extensions::network_broker::NetworkBroker> {
        &self.state().network
    }

    /// Bind one selected live device connection and access mode to a scope declared
    /// by the exact staged package. The local grant is checked at service admission.
    pub fn bind_device(
        &self,
        selection: &PackageSelection,
        scope: &crate::extensions::LocalId,
        endpoint: crate::extensions::DeviceEndpoint,
        access: crate::extensions::DeviceAccess,
    ) -> ContractResult<()> {
        let artifact = self.state().store()?.staged(&selection.package, selection.digest)?;
        if !artifact
            .manifest()
            .permissions
            .iter()
            .any(|need| need.kind == PermissionKind::Device && &need.scope == scope)
        {
            return Err(extension_error(
                DiagnosticCode::PermissionDenied,
                "the package does not declare this device scope",
            ));
        }
        self.state()
            .devices
            .bind(selection.clone(), scope.clone(), endpoint, access)
    }

    /// Withdraw this local device binding, including from active calls.
    pub fn unbind_device(&self, selection: &PackageSelection, scope: &crate::extensions::LocalId) {
        self.state().devices.unbind(selection, scope);
    }

    pub(crate) fn device_broker(&self) -> &Arc<crate::extensions::device_broker::DeviceBroker> {
        &self.state().devices
    }

    /// Attach the application's native renderer and its GPU storage allowance. Only a live
    /// renderer can negotiate texture sharing when a helper starts. Replacing or removing
    /// the binding withdraws existing texture streams and begins their retirement.
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    pub fn set_native_d3d11_backend(
        &self,
        backend: Option<(golden_video::native::D3d11Control, golden_video::native::GpuFrameBudget)>,
    ) {
        self.state().native_owners.set_d3d11_backend(backend);
    }

    /// Builds the offline SDK for this host's advertised contracts.
    pub fn host_sdk(&self) -> ContractResult<SdkExport> {
        SdkExport::host(self.runtime.extension_registry().description())
    }

    /// Builds a publisher SDK from a checked, exact installed archive.
    pub fn publisher_sdk(&self, selection: &PackageSelection) -> ContractResult<SdkExport> {
        let artifact = self.state().store()?.staged(&selection.package, selection.digest)?;
        SdkExport::publisher(&artifact)
    }

    /// Reads the exact active resolution and registered contracts without a frontend.
    pub fn registry_report(&self) -> ContractResult<ExtensionRegistryReport> {
        let registry = self.runtime.extension_registry();
        let captured = registry.clone();
        let (project_generation, project_choices) = self
            .runtime
            .inner
            .control
            .call(move |state| {
                if !state
                    .engine
                    .extension_registry
                    .as_ref()
                    .is_some_and(|live| Arc::ptr_eq(live, &captured))
                {
                    return Err(extension_error(
                        DiagnosticCode::StaleGeneration,
                        "the registry changed during inspection",
                    ));
                }
                Ok((
                    WireCounter::new(state.project_generation().get()),
                    state.engine.extension_project_choices(&captured),
                ))
            })
            .map_err(control_error)?
            .output?;
        let _publication = self.state().begin_publish()?;
        if !Arc::ptr_eq(&registry, &self.runtime.extension_registry()) {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "the registry changed during inspection",
            ));
        }
        Ok(ExtensionRegistryReport {
            status: self.status(),
            project_generation,
            project_choices,
            contracts: registry.description().contracts.clone(),
            builtins: registry.builtin_implementations().collect(),
            plan: registry.plan().cloned(),
        })
    }

    /// Compares the exact installed bytes with the current local selection without preparing guest code.
    pub fn review_activation(&self, selection: &PackageSelection) -> ContractResult<ExtensionActivationReview> {
        self.review_installed(selection).map(|(review, _)| review)
    }

    /// Reopens one exact installed archive for read-only inspection.
    pub fn installed_artifact(&self, selection: &PackageSelection) -> ContractResult<PackageArtifact> {
        if let Some(artifact) = self
            .state()
            .progress
            .lock()
            .expect("extension progress poisoned")
            .live_installation
            .as_ref()
            .and_then(|live| live.artifacts.iter().find(|a| PackageSelection::from(*a) == *selection))
        {
            return Ok(artifact.clone());
        }
        self.state().store()?.staged(&selection.package, selection.digest)
    }

    /// Returns the review and the same checked archive used to build it.
    pub fn review_installed(
        &self,
        selection: &PackageSelection,
    ) -> ContractResult<(ExtensionActivationReview, PackageArtifact)> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        let registry = self.runtime.extension_registry();
        let store = state.store()?;
        let profile = store.profile()?;
        let proposed = store.staged(&selection.package, selection.digest)?;
        let current_digest = profile.enabled.get(&selection.package).copied();
        let current = current_digest.and_then(|digest| {
            if digest == selection.digest {
                Some(proposed.inspection())
            } else {
                store
                    .staged(&selection.package, digest)
                    .ok()
                    .map(|artifact| artifact.inspection())
            }
        });
        let affected_dependents = registry.plan().map_or_else(Vec::new, |plan| {
            plan.required_disable(&[selection.package.clone()].into())
                .into_iter()
                .filter(|id| id != &selection.package)
                .collect()
        });
        let grants = state
            .progress
            .lock()
            .expect("extension progress poisoned")
            .effective_grants(profile.grants);
        let approved = proposed
            .manifest()
            .permissions
            .iter()
            .map(PermissionScope::from)
            .filter(|scope| grants.allows(&proposed, scope))
            .collect();
        let review = ExtensionActivationReview {
            epoch: registry.epoch(),
            proposed: proposed.inspection(),
            current_digest,
            current,
            approved,
            affected_dependents,
        };
        Ok((review, proposed))
    }

    /// Saves the explicitly approved scopes for a reviewed revision without activating it.
    pub fn approve_activation(
        &self,
        selection: &PackageSelection,
        epoch: WireCounter,
        permissions: &BTreeSet<PermissionScope>,
    ) -> ContractResult<()> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        self.check_review_epoch(epoch)?;
        if permissions
            .iter()
            .any(|permission| permission.kind == PermissionKind::NativeHelper)
        {
            return Err(extension_error(
                DiagnosticCode::Unsupported,
                "native helper trust requires separate approval",
            ));
        }
        self.check_review_writable()?;
        state.store()?.approve_staged(selection, permissions)
    }

    /// Trusted local review of the exact native payload and its declared privileges.
    pub fn review_native_helper(
        &self,
        selection: &PackageSelection,
    ) -> ContractResult<(WireCounter, NativeHelperTrust)> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        let registry = self.runtime.extension_registry();
        let platform = native_review_platform(registry.description().platform.as_ref())?;
        let review = state.store()?.review_native_helper(selection, platform)?;
        Ok((registry.epoch(), review))
    }

    /// Trusted local consent to running the reviewed executable with the user's OS privileges.
    pub fn approve_native_helper(&self, reviewed: &NativeHelperTrust, epoch: WireCounter) -> ContractResult<()> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        self.check_review_epoch(epoch)?;
        self.check_review_writable()?;
        let registry = self.runtime.extension_registry();
        let platform = native_review_platform(registry.description().platform.as_ref())?;
        state.store()?.approve_native_helper(reviewed, platform)
    }

    fn check_review_writable(&self) -> ContractResult<()> {
        if self
            .state()
            .progress
            .lock()
            .expect("extension progress poisoned")
            .unsaved
            .is_some()
        {
            return Err(extension_error(
                DiagnosticCode::Deferred,
                "confirm the current registry before approving a revision",
            ));
        }
        Ok(())
    }

    /// Enables or updates an exact reviewed revision through the ordinary publication fence.
    pub fn apply_reviewed(&self, selection: &PackageSelection, epoch: WireCounter) -> ContractResult<ExtensionStatus> {
        self.check_review_epoch(epoch)?;
        let change = if self.status().confirmed_enabled.contains_key(&selection.package) {
            ExtensionChange::Update {
                selection: selection.clone(),
            }
        } else {
            ExtensionChange::Enable {
                selection: selection.clone(),
            }
        };
        let prepared = self.prepare_candidate(Some(change), None, Some(epoch))?;
        self.commit(prepared)
    }

    /// Activates a revision explicitly chosen for installation or update by a local user.
    /// Scoped grants are bound to that exact archive. Native trust and resource bindings
    /// remain governed by their own authorities.
    pub fn activate_local(&self, selection: &PackageSelection, epoch: WireCounter) -> ContractResult<ExtensionStatus> {
        let state = self.state();
        {
            let _publication = state.begin_publish()?;
            self.check_review_epoch(epoch)?;
            self.check_review_writable()?;
            let store = state.store()?;
            let status = self.status();
            if status
                .active
                .get(&selection.package)
                .is_some_and(|active| active.origin == PackageOrigin::Installed && active.selection == *selection)
            {
                return Ok(status);
            }
            if status.confirmed_enabled.get(&selection.package) != Some(&selection.digest) {
                let artifact = store.staged(&selection.package, selection.digest)?;
                let permissions = artifact
                    .manifest()
                    .permissions
                    .iter()
                    .filter(|permission| permission.kind != PermissionKind::NativeHelper)
                    .map(PermissionScope::from)
                    .collect();
                store.approve_staged(selection, &permissions)?;
            }
        }
        self.apply_reviewed(selection, epoch)
    }

    /// Installs and activates an explicitly chosen archive in the local profile.
    pub fn install_local_file(&self, path: &Path) -> ContractResult<PackageSelection> {
        let selection = self.stage_file(path)?;
        self.activate_local(&selection, self.runtime.extension_registry().epoch())?;
        Ok(selection)
    }

    fn check_review_epoch(&self, epoch: WireCounter) -> ContractResult<()> {
        if self.runtime.extension_registry().epoch() != epoch {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "the registry changed. Review the revision again",
            ));
        }
        Ok(())
    }

    /// Installs a checked artifact without enabling it.
    pub fn stage(&self, bytes: Vec<u8>) -> ContractResult<PackageSelection> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        self.check_review_writable()?;
        let store = state.store()?;
        let artifact = store.stage(bytes)?;
        Ok(self.remember_staged(&artifact, None))
    }

    /// Records a downloaded release for review without enabling it.
    pub fn stage_repository(
        &self,
        bytes: Vec<u8>,
        repository: &str,
        version: &PackageVersion,
        update: Option<&PackageId>,
    ) -> ContractResult<PackageSelection> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        self.check_review_writable()?;
        let artifact = state.store()?.stage_repository(bytes, repository, version, update)?;
        Ok(self.remember_staged(&artifact, Some(repository)))
    }

    fn remember_staged(&self, artifact: &PackageArtifact, repository: Option<&str>) -> PackageSelection {
        let state = self.state();
        let mut progress = state.progress.lock().expect("extension progress poisoned");
        let selection = PackageSelection::from(artifact);
        progress
            .profile
            .installed
            .entry(selection.package.clone())
            .or_default()
            .insert(selection.digest);
        if let Some(repository) = repository {
            progress
                .profile
                .repositories
                .insert(selection.package.clone(), repository.to_owned());
        }
        selection
    }

    /// Reads one explicitly chosen local archive under the host's limits.
    pub fn stage_file(&self, path: &Path) -> ContractResult<PackageSelection> {
        let file = File::open(path).map_err(|error| extension_error(DiagnosticCode::Unavailable, error.to_string()))?;
        let artifact = PackageArtifact::read(file, self.runtime.extension_registry().description().archive_limits)?;
        self.stage(artifact.archive_bytes().to_vec())
    }

    /// Captures the committed registrations, local selections and candidate state.
    pub fn status(&self) -> ExtensionStatus {
        let mut progress = self.state().progress.lock().expect("extension progress poisoned");
        let registry = self.runtime.extension_registry();
        progress.prune_retired();
        let desired_enabled = registry
            .plan()
            .map(|plan| {
                plan.desired
                    .iter()
                    .map(|(id, selection)| (id.clone(), selection.digest))
                    .collect()
            })
            .unwrap_or_else(|| progress.profile.enabled.clone());
        let mut diagnostics = registry.plan().map(|plan| plan.diagnostics.clone()).unwrap_or_default();
        diagnostics.extend(registry.guests.iter().filter_map(|(package, worker)| {
            let mut issue = worker.fault()?;
            issue.package = Some(package.clone());
            Some(issue)
        }));
        diagnostics.extend(registry.native.iter().filter_map(|(package, worker)| {
            let mut issue = worker.fault()?;
            issue.package = Some(package.clone());
            Some(issue)
        }));
        if let Some(unsaved) = &progress.unsaved {
            diagnostics.push(unsaved.failure.clone());
        }
        let mut retiring: Vec<_> = progress.retiring.iter().map(|entry| entry.identity.clone()).collect();
        for owner in self.state().native_owners.retiring() {
            if !retiring.contains(&owner) {
                retiring.push(owner);
            }
        }
        let visible = progress
            .live_installation
            .as_ref()
            .map_or(&progress.profile, |live| &live.profile);
        ExtensionStatus {
            epoch: registry.epoch(),
            locked: visible.installation_lock.packages.clone(),
            installed: visible.installed.clone(),
            repositories: visible.repositories.clone(),
            desired_enabled,
            confirmed_enabled: progress.profile.enabled.clone(),
            active: registry
                .leases
                .iter()
                .filter(|(_, lease)| lease.is_live())
                .map(|(id, lease)| (id.clone(), lease.identity().clone()))
                .collect(),
            candidate: progress.candidate.clone(),
            retiring,
            diagnostics,
            active_but_unsaved: progress.unsaved.is_some(),
        }
    }

    /// Resolves an explicit change and builds its private catalog.
    pub fn prepare(&self, change: ExtensionChange) -> ContractResult<PreparedExtensionChange<T>> {
        self.prepare_change(Some(change))
    }

    /// Applies a local operation through the same preparation and actor fence.
    pub fn apply(&self, change: ExtensionChange) -> ContractResult<ExtensionStatus> {
        let prepared = self.prepare(change)?;
        self.commit(prepared)
    }

    /// Withdraws approval for an exact local revision and fences generations
    /// that used it before attempting any replacement.
    pub fn revoke_grant(
        &self,
        selection: &PackageSelection,
        permission: &PermissionScope,
    ) -> ContractResult<ExtensionStatus> {
        let state = self.state();
        let publication = state.begin_publish()?;
        let store = state.store()?;
        let base = self.runtime.extension_registry();
        if permission.kind == PermissionKind::File {
            state.files.unbind(selection, &permission.scope);
        }
        if permission.kind == PermissionKind::Network {
            state.network.unbind(selection, &permission.scope);
        }
        if permission.kind == PermissionKind::Device {
            state.devices.unbind(selection, &permission.scope);
        }
        let revocation = (selection.clone(), permission.clone());
        let roots = {
            let mut progress = state.progress.lock().expect("extension progress poisoned");
            progress.pending_revocations.insert(revocation.clone());
            progress
                .pending_revocations
                .iter()
                .filter_map(|(selection, scope)| {
                    let active = base.plan()?.active.get(&selection.package)?;
                    (active.selection == *selection
                        && active.origin == PackageOrigin::Installed
                        && active.grants.iter().any(|need| PermissionScope::from(need) == *scope))
                    .then(|| selection.package.clone())
                })
                .collect()
        };
        let quarantine = self.quarantine_revoked(base, &roots);
        let persisted = store.revoke_grant(selection, permission)?;
        let effective = {
            let mut progress = state.progress.lock().expect("extension progress poisoned");
            if let Some(unsaved) = progress.unsaved.as_mut() {
                let mut expected = unsaved.expected.grants.clone();
                expected.revoke(selection, permission);
                if expected == persisted {
                    unsaved.expected.grants = expected;
                }
            }
            progress.profile.grants = persisted.clone();
            progress.pending_revocations.remove(&revocation);
            if let Some(live) = &mut progress.live_installation {
                live.profile.grants.revoke(selection, permission);
                live.profile.grants.clone()
            } else {
                persisted
            }
        };
        let mut quarantined = quarantine?;
        let base = self.runtime.extension_registry();
        if let Some(plan) = base.plan() {
            let development = state
                .progress
                .lock()
                .expect("extension progress poisoned")
                .development
                .revisions();
            let roots = plan
                .revoked_grants(&effective, &attachments(&development))
                .into_iter()
                .map(|grant| grant.package)
                .collect();
            quarantined |= self.quarantine_revoked(base, &roots)?;
        }
        drop(publication);
        // A failed attempt to prepare reduced bindings leaves the safe graph published.
        if quarantined && let Ok(prepared) = self.prepare_change(None) {
            let _ = self.commit(prepared);
        }
        Ok(self.status())
    }

    fn guest_fault_handler(&self) -> crate::extensions::GuestFaultHandler {
        let runtime = Arc::downgrade(&self.runtime.inner);
        Arc::new(move |owner, mut issue| {
            let Some(inner) = runtime.upgrade() else { return };
            let runtime = ProductionRuntime { inner };
            let manager = runtime.extensions();
            let id = &owner.identity().selection.package;
            issue.package = Some(id.clone());
            let mut base = {
                // Fence candidates before releasing the cutover lock. A late
                // error from a retired worker cannot withdraw its replacement.
                let state = manager.state();
                let mut progress = state.progress.lock().expect("extension progress poisoned");
                let base = runtime.extension_registry();
                if !owner.is_live() || !base.leases.get(id).is_some_and(|active| active.same(owner)) {
                    return;
                }
                progress
                    .guest_faults
                    .insert(id.clone(), (owner.identity().clone(), issue.clone()));
                for package in base.plan().unwrap().required_disable(&[id.clone()].into()) {
                    base.leases[&package].revoke();
                }
                let _ = state
                    .serial
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |serial| serial.checked_add(1));
                base
            };
            let deadline = Instant::now() + REMOVE_RETIREMENT_BUDGET;
            while base.leases.get(id).is_some_and(|active| active.same(owner)) {
                let quarantine = base.plan().unwrap().quarantine_fault(id, issue.clone());
                match manager.publish_withdrawal(base, quarantine) {
                    Ok(false) => {}
                    Err(error) if error.code == DiagnosticCode::Busy && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    _ => return,
                }
                base = runtime.extension_registry();
            }
        })
    }

    fn quarantine_revoked(&self, mut base: Arc<RegistrySnapshot>, roots: &BTreeSet<PackageId>) -> ContractResult<bool> {
        while roots.iter().any(|id| base.leases.contains_key(id)) {
            let quarantine = base
                .plan()
                .expect("revoked packages belong to a live plan")
                .quarantine(roots);
            if self.publish_withdrawal(base, quarantine)? {
                return Ok(true);
            }
            base = self.runtime.extension_registry();
        }
        Ok(false)
    }

    fn publish_withdrawal(&self, base: Arc<RegistrySnapshot>, quarantine: ResolutionPlan) -> ContractResult<bool> {
        let plan = base.plan().expect("withdrawn packages belong to a live plan");
        let mut retiring = Vec::new();
        for id in plan
            .retire_order
            .iter()
            .filter(|id| !quarantine.active.contains_key(*id))
        {
            let lease = &base.leases[id];
            lease.revoke();
            if let Some(worker) = base.native.get(id) {
                worker.cancel();
            }
            if let Some(worker) = base.guests.get(id) {
                worker.cancel();
                retiring.push(RetiringExtension {
                    identity: lease.identity().clone(),
                    worker: worker.clone(),
                });
            }
        }
        let epoch = base
            .epoch()
            .get()
            .checked_add(1)
            .map(WireCounter::new)
            .ok_or_else(|| extension_error(DiagnosticCode::Deferred, "extension publication counter exhausted"))?;
        let next = Arc::new(base.without_revoked_generations(epoch, quarantine));
        let removed: Vec<_> = base
            .blueprints
            .iter()
            .filter(|id| !next.blueprints.contains(id))
            .cloned()
            .collect();
        let manager = self.state().clone();
        let published = self.runtime.inner.extensions.clone();
        let read_model = self.runtime.inner.read_model.clone();
        let project_document = self.runtime.inner.project_document.clone();
        let publication_hook = self.runtime.inner.read_model_publication_hook.clone();
        let on_fault = self.guest_fault_handler();
        Ok(self
            .runtime
            .inner
            .control
            .call(move |state| {
                if !Arc::ptr_eq(&published.load_full(), &base) {
                    return false;
                }
                let before = state.engine.ui_event_log().last().map(|event| event.time);
                for id in &removed {
                    state.engine.unregister_blueprint(id);
                }
                state.engine.extension_registry = Some(next.clone());
                published.store(next.clone());
                {
                    let mut progress = manager.progress.lock().expect("extension progress poisoned");
                    progress.retiring.extend(retiring);
                    progress.prune_retired();
                }
                next.announce_service_availability(&published, on_fault);
                if manager.closed.load(Ordering::Acquire) {
                    manager.close(&next);
                }
                state.release_closed_ui_session();
                extension_catalog::publish_removal(&mut state.engine, epoch, &removed);
                let capture = read_model.collect_event_batch(&mut state.engine, before);
                publish_event_capture(
                    &project_document,
                    &read_model,
                    &publication_hook,
                    &mut state.engine,
                    capture,
                );
                true
            })
            .map_err(control_error)?
            .output)
    }

    /// Disables a package, verifies retirement and releases its managed archives.
    /// A stalled worker leaves the package disabled and allows removal to be retried.
    pub fn remove(&self, package: &PackageId) -> ContractResult<ExtensionStatus> {
        // A managed revision cannot be detached with the old single-archive
        // operation. A direct API call never authorizes a cascade or cleanup.
        if self
            .state()
            .store()?
            .profile()?
            .installation_lock
            .packages
            .contains_key(package)
        {
            let review = self.plan_removal(package, false, false, false)?;
            return self.commit(self.prepare_installation(review.plan, &[], &[])?);
        }
        if self.status().desired_enabled.contains_key(package) {
            self.apply(ExtensionChange::Disable {
                package: package.clone(),
            })?;
        }
        let state = self.state();
        let _publication = state.begin_publish()?;
        let retired = {
            let mut progress = state.progress.lock().expect("extension progress poisoned");
            if progress.unsaved.is_some() {
                return Err(extension_error(
                    DiagnosticCode::Deferred,
                    "confirm the current registry before removing a package",
                ));
            }
            progress.prune_retired();
            progress
                .retiring
                .iter()
                .filter(|entry| &entry.identity.selection.package == package)
                .map(|entry| entry.worker.clone())
                .collect::<Vec<_>>()
        };
        if self.runtime.extension_registry().lease(package).is_some() {
            return Err(extension_error(
                DiagnosticCode::Conflict,
                "the package was re-enabled during removal",
            ));
        }
        let deadline = Instant::now() + REMOVE_RETIREMENT_BUDGET;
        for worker in retired {
            if !worker.wait_for_retirement(deadline.saturating_duration_since(Instant::now())) {
                let mut error = extension_error(DiagnosticCode::Deferred, "the package still has a retiring worker");
                error.package = Some(package.clone());
                return Err(error);
            }
        }
        if !state.native_owners.wait_for_package(package, deadline) {
            let mut error = extension_error(DiagnosticCode::Deferred, "the native process tree is still retiring");
            error.package = Some(package.clone());
            return Err(error);
        }
        let store = state.store()?;
        let result = store.remove_disabled(package);
        // The archive index may have been committed even if file collection failed.
        let profile = store.profile();
        if let Ok(profile) = &profile {
            state.progress.lock().expect("extension progress poisoned").profile = profile.clone();
        }
        result?;
        profile?;
        Ok(self.status())
    }

    pub(super) fn restore(&self) -> ContractResult<()> {
        // A prior shutdown may have preceded worker retirement or file collection.
        if let Some(store) = &self.state().store {
            let _ = store.collect_retired_archives();
        }
        let has_selection = !self
            .state()
            .progress
            .lock()
            .expect("extension progress poisoned")
            .profile
            .enabled
            .is_empty();
        if has_selection {
            self.commit(self.prepare_change(None)?)?;
        }
        Ok(())
    }

    fn prepare_change(&self, change: Option<ExtensionChange>) -> ContractResult<PreparedExtensionChange<T>> {
        self.prepare_candidate(change, None, None)
    }

    fn prepare_candidate(
        &self,
        change: Option<ExtensionChange>,
        request: Option<DevelopmentRequest>,
        reviewed_epoch: Option<WireCounter>,
    ) -> ContractResult<PreparedExtensionChange<T>> {
        self.prepare_request(change, request, reviewed_epoch, None)
    }

    fn prepare_request(
        &self,
        change: Option<ExtensionChange>,
        request: Option<DevelopmentRequest>,
        reviewed_epoch: Option<WireCounter>,
        install: Option<InstallationChange>,
    ) -> ContractResult<PreparedExtensionChange<T>> {
        let state = self.state();
        let store = state.store()?;
        if state
            .progress
            .lock()
            .expect("extension progress poisoned")
            .unsaved
            .is_some()
        {
            return Err(extension_error(
                DiagnosticCode::Deferred,
                "confirm the current registry before applying another change",
            ));
        }
        let restore = change.is_none() && install.is_none();
        let mut admission = state.begin(change.clone(), request.as_ref())?;
        admission.install = install;
        let result = (|| {
            let (mut development, approved) = state
                .progress
                .lock()
                .expect("extension progress poisoned")
                .development
                .snapshot(request.as_ref())?;
            let limits = self.runtime.extension_registry().description().archive_limits;
            let development_edit = request
                .map(|request| request.prepare(limits, &approved, &mut development))
                .transpose()?;
            let parts = self.prepare_inner(
                store,
                &admission,
                change.as_ref(),
                development_edit.as_ref(),
                &development,
                reviewed_epoch,
            )?;
            Ok::<_, Box<Diagnostic>>((parts, development, development_edit))
        })();
        match result {
            Ok((
                (base, next, fence, blueprints, retiring, catalog, expected, enabled, modifiers),
                development,
                development_edit,
            )) => {
                admission.phase(ExtensionCandidatePhase::Ready, None);
                Ok(PreparedExtensionChange {
                    admission,
                    base,
                    next,
                    fence,
                    blueprints,
                    retiring,
                    catalog,
                    expected,
                    enabled,
                    restore,
                    disable: matches!(change, Some(ExtensionChange::Disable { .. })),
                    modifiers,
                    development,
                    development_edit,
                })
            }
            Err(error) => {
                admission.phase(ExtensionCandidatePhase::Failed, Some((*error).clone()));
                Err(error)
            }
        }
    }

    fn prepare_inner(
        &self,
        store: &PackageStore,
        admission: &Preparation,
        change: Option<&ExtensionChange>,
        development_edit: Option<&DevelopmentEdit>,
        development: &DevelopmentRevisions,
        reviewed_epoch: Option<WireCounter>,
    ) -> ContractResult<PreparedParts<T>> {
        let expected = store.profile()?;
        let batch = admission.install.as_ref().map(|install| &install.approved);
        let withdrawal = batch.map(|batch| batch.withdrawn()).filter(|ids| !ids.is_empty());
        let proposed = batch.map_or(&expected, |approved| approved.profile());
        let (grants, mut faults) = {
            let progress = admission.manager.progress.lock().expect("extension progress poisoned");
            (
                progress.effective_grants(proposed.grants.clone()),
                progress.guest_faults.clone(),
            )
        };
        let mut enabled = proposed.enabled.clone();
        let installed_change = match change {
            Some(ExtensionChange::Enable { selection } | ExtensionChange::Update { selection }) => {
                Some(&selection.package)
            }
            Some(ExtensionChange::Disable { package }) => Some(package),
            None => None,
        };
        if installed_change.is_some_and(|id| development.contains_key(id))
            || withdrawal.is_some_and(|ids| ids.iter().any(|id| development.contains_key(id)))
            || (batch.is_some() && enabled.keys().any(|id| development.contains_key(id)))
        {
            return Err(extension_error(
                DiagnosticCode::Conflict,
                "stop the development session before changing this installed selection",
            ));
        }
        match change {
            Some(ExtensionChange::Enable { selection } | ExtensionChange::Update { selection }) => {
                if matches!(change, Some(ExtensionChange::Update { .. }))
                    && !expected.enabled.contains_key(&selection.package)
                {
                    return Err(extension_error(
                        DiagnosticCode::Unavailable,
                        "only an enabled package can be updated",
                    ));
                }
                if !expected
                    .installed
                    .get(&selection.package)
                    .is_some_and(|releases| releases.contains(&selection.digest))
                {
                    return Err(extension_error(
                        DiagnosticCode::Unavailable,
                        "requested package revision is not installed",
                    ));
                }
                enabled.insert(selection.package.clone(), selection.digest);
            }
            Some(ExtensionChange::Disable { package }) => {
                enabled.remove(package);
            }
            None => {}
        }
        if enabled.len() + development.keys().filter(|id| !enabled.contains_key(*id)).count() > MAX_REGISTRATIONS {
            return Err(extension_error(
                DiagnosticCode::Deferred,
                "host extension registration capacity exhausted",
            ));
        }
        let (base, fence, modifiers) = self
            .runtime
            .inner
            .control
            .call(|state| {
                Ok::<_, Box<Diagnostic>>((
                    state
                        .engine
                        .extension_registry
                        .clone()
                        .expect("production engine has a registry"),
                    CatalogFence {
                        project: state.project_generation(),
                        graph: state.engine.catalog_graph_version(),
                    },
                    modifier_selections(&state.engine)?,
                ))
            })
            .map_err(control_error)?
            .output?;
        if reviewed_epoch.is_some_and(|epoch| base.epoch() != epoch) {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "the registry changed. Review the revision again",
            ));
        }
        let selection: Vec<_> = enabled
            .iter()
            .map(|(package, digest)| PackageSelection {
                package: package.clone(),
                digest: *digest,
            })
            .collect();
        let mut unreadable = Vec::new();
        let mut artifacts = Vec::new();
        if let Some(approved) = batch {
            artifacts.extend_from_slice(approved.artifacts());
        } else {
            for selection in selection
                .iter()
                .filter(|entry| !development.contains_key(&entry.package))
            {
                match store.staged(&selection.package, selection.digest) {
                    Ok(artifact) => artifacts.push(artifact),
                    Err(mut error) => {
                        error.package = Some(selection.package.clone());
                        unreadable.push(*error);
                    }
                }
            }
        }
        artifacts.extend(development.values().map(|revision| revision.artifact.clone()));
        let activating: BTreeSet<_> = match (change, development_edit) {
            (Some(ExtensionChange::Enable { selection } | ExtensionChange::Update { selection }), _) => {
                BTreeSet::from([selection.package.clone()])
            }
            (_, Some(edit @ DevelopmentEdit::Replace(_))) => BTreeSet::from([edit.package().clone()]),
            _ if withdrawal.is_some() => BTreeSet::new(),
            _ if batch.is_some() => enabled.keys().cloned().collect(),
            _ => BTreeSet::new(),
        };
        let mut development_attachments = attachments(development);
        faults.retain(|id, (owner, _)| {
            !activating.contains(id)
                && match owner.origin {
                    PackageOrigin::Installed => {
                        !development.contains_key(id) && enabled.get(id) == Some(&owner.selection.digest)
                    }
                    PackageOrigin::Development { attachment } => development_attachments
                        .iter()
                        .any(|root| root.attachment == attachment && root.artifact.digest() == owner.selection.digest),
                }
        });
        development_attachments.retain(|root| !faults.contains_key(&root.artifact.manifest().id));
        let available: Vec<_> = selection
            .iter()
            .filter(|entry| !faults.contains_key(&entry.package))
            .cloned()
            .collect();
        let builtins: Vec<_> = base.builtin_implementations().collect();
        let mut prepared_native = BTreeMap::new();
        let (mut plan, blueprints, authored, guests, leases, native, published) = loop {
            admission.check()?;
            let mut plan = resolve_extensions(ResolutionInput {
                host: base.description(),
                installed: &artifacts,
                enabled: &available,
                grants: &grants,
                development: &development_attachments,
                builtins: &builtins,
                modifiers: &[],
            })?;
            for (id, (_, issue)) in &faults {
                if let Some(digest) = enabled.get(id) {
                    plan.desired.insert(
                        id.clone(),
                        PackageSelection {
                            package: id.clone(),
                            digest: *digest,
                        },
                    );
                }
                plan.blocked.insert(id.clone());
                plan.diagnostics.push(issue.clone());
            }
            for package in &activating {
                if !plan.active.contains_key(package) {
                    return Err(Box::new(
                        plan.diagnostics
                            .iter()
                            .chain(&unreadable)
                            .find(|diagnostic| diagnostic.package.as_ref() == Some(package))
                            .cloned()
                            .unwrap_or_else(|| *extension_error(DiagnosticCode::Rejected, "package cannot activate")),
                    ));
                }
            }
            if !activating.is_empty()
                && let Some(previous) = base.plan()
            {
                plan.check_update_from(previous, &activating)?;
            }
            if let Some(withdrawn) = withdrawal
                && let Some(previous) = base.plan()
                && let Some(id) = previous
                    .active
                    .keys()
                    .find(|id| !withdrawn.contains(*id) && !plan.active.contains_key(*id))
            {
                return Err(extension_error(
                    DiagnosticCode::Conflict,
                    format!("Removal would also stop {id}. Review its dependencies."),
                ));
            }
            let failed_before = |package: &PackageId| {
                batch.is_none()
                    && !base.leases.contains_key(package)
                    && !activating.contains(package)
                    && !development.contains_key(package)
                    && artifacts.iter().any(|artifact| &artifact.manifest().id == package)
            };
            let prepared: ContractResult<_> = (|| {
                validate_modifier_candidate(
                    &mut plan,
                    base.plan(),
                    &modifiers,
                    matches!(change, Some(ExtensionChange::Disable { .. }))
                        || withdrawal.is_some()
                        || (batch.is_none()
                            && change.is_none()
                            && development_edit.is_none_or(DevelopmentEdit::closing)),
                )?;
                let published = PublishedRoutes {
                    commands: prepare_package_commands(&base, &plan, &artifacts)?,
                    decisions: prepare_published_decisions(&base, &plan)?,
                    services: prepare_services(&base, &plan)?,
                    views: prepare_views(&plan, &artifacts)?,
                    modules: Default::default(),
                };
                let authored = prepare_authored(&base, &plan, &artifacts)?;
                let embedded_types = Mutex::new(BTreeSet::new());
                let catalog =
                    prepare_blueprints::<T>(&base, &plan, &authored, &published, &artifacts, &embedded_types)?;
                let embedded_types = embedded_types
                    .into_inner()
                    .expect("embedded authored type selection poisoned");
                let standalone = authored.iter().filter(|(id, _)| !embedded_types.contains(*id));
                if standalone.clone().count() + catalog.len() > MAX_REGISTRATIONS {
                    return Err(extension_error(
                        DiagnosticCode::Deferred,
                        "host extension catalog capacity exhausted",
                    ));
                }
                let blueprints: Vec<_> = standalone
                    .map(|(_, definition)| definition.catalog_entry())
                    .chain(catalog)
                    .collect();
                let mut prepare: BTreeSet<_> = base
                    .plan()
                    .map(|previous| plan.impact_from(previous).prepare.into_iter().collect())
                    .unwrap_or_else(|| plan.active.keys().cloned().collect());
                {
                    let mut progress = admission.manager.progress.lock().expect("extension progress poisoned");
                    progress.prune_retired();
                    for id in &prepare {
                        let retiring = progress
                            .retiring
                            .iter()
                            .filter(|entry| &entry.identity.selection.package == id)
                            .count();
                        let active_worker = base.guests.get(id).is_some_and(|worker| !worker.is_retired());
                        // Keep one slot for cancellation of the generation being admitted.
                        if retiring + usize::from(active_worker) >= MAX_RETIRING_GENERATIONS {
                            let mut error =
                                extension_error(DiagnosticCode::Deferred, "the package still has retiring workers");
                            error.package = Some(id.clone());
                            return Err(error);
                        }
                    }
                }
                let mut guests = prepare_guests(&admission.manager.guest_host, &base, &plan, &artifacts, &mut prepare)?;
                let modules = crate::extensions::prepare_module_contributions(
                    &base,
                    &plan,
                    &artifacts,
                    &grants,
                    &development_attachments,
                    &prepare,
                )?;
                let mut leases = prepare_leases(&base, &plan, &guests, &prepare, admission.serial, &activating);
                let native = prepare_native_owners(
                    store,
                    &expected,
                    admission,
                    &base,
                    &plan,
                    &activating,
                    &mut leases,
                    &mut guests,
                    &mut prepared_native,
                )?;
                Ok((
                    blueprints,
                    authored,
                    guests,
                    leases,
                    native,
                    PublishedRoutes { modules, ..published },
                ))
            })();
            match prepared {
                Ok((blueprints, authored, guests, leases, native, published)) => {
                    break (plan, blueprints, authored, guests, leases, native, published);
                }
                Err(error) if error.package.as_ref().is_some_and(failed_before) => {
                    artifacts.retain(|artifact| Some(&artifact.manifest().id) != error.package.as_ref());
                    unreadable.push(*error);
                }
                Err(error) => return Err(error),
            }
        };
        plan.diagnostics.extend(unreadable);
        sort_diagnostics(&mut plan.diagnostics);
        let retire_order = base.plan().map(|plan| plan.retire_order.as_slice()).unwrap_or_default();
        let retiring = retire_order
            .iter()
            .filter_map(|id| {
                base.lease(id)
                    .filter(|old| !leases.get(id).is_some_and(|next| old.same(next)))
            })
            .collect();
        let epoch = WireCounter::new(
            base.epoch()
                .get()
                .checked_add(1)
                .ok_or_else(|| extension_error(DiagnosticCode::Deferred, "extension registry epoch exhausted"))?,
        );
        let blueprint_ids = blueprints.iter().map(|blueprint| blueprint.id.clone()).collect();
        let next =
            Arc::new(base.with_publication(epoch, plan, leases, blueprint_ids, authored, guests, native, published));
        let catalog = extension_catalog::prepare(&self.runtime, &base, fence, &next, &blueprints)?;
        Ok((
            base, next, fence, blueprints, retiring, catalog, expected, enabled, modifiers,
        ))
    }

    /// Publishes one prepared change on the control actor, then confirms it on disk.
    pub fn commit(&self, prepared: PreparedExtensionChange<T>) -> ContractResult<ExtensionStatus> {
        self.commit_with_confirmation_notice(prepared, || {})
    }

    /// Notify a local progress observer after cutover and before disk confirmation.
    /// The observer runs under the publication fence and must not reenter the manager.
    pub fn commit_with_confirmation_notice(
        &self,
        prepared: PreparedExtensionChange<T>,
        confirming: impl FnOnce(),
    ) -> ContractResult<ExtensionStatus> {
        let state = self.state();
        if !Arc::ptr_eq(state, &prepared.admission.manager) {
            return Err(extension_error(
                DiagnosticCode::Rejected,
                "prepared extension belongs to a different host",
            ));
        }
        let _publication = state.begin_publish()?;
        if state
            .progress
            .lock()
            .expect("extension progress poisoned")
            .unsaved
            .is_some()
        {
            return Err(extension_error(
                DiagnosticCode::Deferred,
                "confirm the current registry before applying another change",
            ));
        }
        let PreparedExtensionChange {
            admission,
            base,
            next,
            fence,
            blueprints,
            retiring,
            catalog,
            expected,
            enabled,
            restore,
            disable,
            modifiers,
            development,
            development_edit,
        } = prepared;
        let store = state.store()?;
        admission.check()?;
        let install = admission.install.as_ref();
        let proposed = install.map_or(&expected, |change| change.approved.profile());
        let grants = state
            .progress
            .lock()
            .expect("extension progress poisoned")
            .effective_grants(proposed.grants.clone());
        if next
            .plan()
            .is_some_and(|plan| !plan.revoked_grants(&grants, &attachments(&development)).is_empty())
        {
            return Err(extension_error(
                DiagnosticCode::PermissionDenied,
                "an approval was revoked during preparation",
            ));
        }
        let journal: ContractResult<_> = (|| {
            let mut journal = store.publication(&expected).map_err(|mut error| {
                if error.code == DiagnosticCode::Conflict {
                    error.code = DiagnosticCode::StaleGeneration;
                }
                error
            })?;
            if let Some(change) = install {
                journal.record_installation(&change.approved)?;
            } else if !restore {
                journal.record(enabled.clone(), disable)?;
            }
            Ok(journal)
        })();
        let journal = match journal {
            Ok(journal) => journal,
            Err(error) => {
                admission.phase(ExtensionCandidatePhase::Failed, Some((*error).clone()));
                return Err(error);
            }
        };
        let manager = state.clone();
        let serial = admission.serial;
        let reference = install.map(|change| change.reference);
        let project = install.and_then(|change| change.project.clone());
        let live_installation = install.map(|change| LiveInstallation {
            profile: change.approved.profile().clone(),
            artifacts: change.approved.artifacts().to_vec(),
        });
        let read_model = self.runtime.inner.read_model.clone();
        let project_document = self.runtime.inner.project_document.clone();
        let publication_hook = self.runtime.inner.read_model_publication_hook.clone();
        let published = self.runtime.inner.extensions.clone();
        let candidate_registry = next.clone();
        let on_fault = self.guest_fault_handler();
        let retired_workers: Vec<_> = retiring
            .iter()
            .filter_map(|lease| {
                let identity = lease.identity();
                let worker = base.guests.get(&identity.selection.package)?;
                Some(RetiringExtension {
                    identity: identity.clone(),
                    worker: worker.clone(),
                })
            })
            .collect();
        let result = self
            .runtime
            .inner
            .control
            .call(move |state| {
                if let Some(expected) = &project
                    && installation::ProjectUse::capture(&state.engine, state.project_generation())? != *expected
                {
                    return Err(extension_error(
                        DiagnosticCode::StaleProject,
                        "Project requirements changed. Review removal again.",
                    ));
                }
                if modifier_selections(&state.engine)? != modifiers {
                    return Err(extension_error(
                        DiagnosticCode::RevisionConflict,
                        "modifier selection changed before publication",
                    ));
                }
                // Serialize the final serial check and registry swap against a
                // newer preparation. Release before dispatching notifications.
                let mut cutover = manager.progress.lock().expect("extension progress poisoned");
                manager.ensure_open()?;
                if let Some(reference) = reference {
                    cutover.check_install(reference)?;
                }
                if manager.serial.load(Ordering::Acquire) != serial.get()
                    || !state
                        .engine
                        .extension_registry
                        .as_ref()
                        .is_some_and(|registry| Arc::ptr_eq(registry, &base))
                {
                    return Err(extension_error(
                        DiagnosticCode::StaleGeneration,
                        "extension candidate no longer matches the live registry",
                    ));
                }
                if state.project_generation() != fence.project || state.engine.catalog_graph_version() != fence.graph {
                    return Err(extension_error(
                        DiagnosticCode::StaleProject,
                        "catalog targets changed before publication",
                    ));
                }
                cutover
                    .development
                    .check_publication(&development, development_edit.as_ref())?;
                for (id, worker) in &next.native {
                    if base.native.get(id).is_none_or(|old| !Arc::ptr_eq(old, worker)) && !next.leases[id].is_live() {
                        let mut issue = worker.fault().map(Box::new).unwrap_or_else(|| {
                            extension_error(
                                DiagnosticCode::Unavailable,
                                "prepared native helper exited before publication",
                            )
                        });
                        issue.package = Some(id.clone());
                        return Err(issue);
                    }
                }
                for blueprint in &blueprints {
                    if state.engine.blueprint_decl(&blueprint.id).is_some() && !base.blueprints.contains(&blueprint.id)
                    {
                        return Err(extension_error(
                            DiagnosticCode::Conflict,
                            "extension catalog id collides with an application blueprint",
                        ));
                    }
                }
                let before = state.engine.ui_event_log().last().map(|event| event.time);
                let retired: Vec<_> = base
                    .blueprints
                    .iter()
                    .filter_map(|id| state.engine.unregister_blueprint(id))
                    .collect();
                for blueprint in blueprints {
                    state.engine.register_blueprint(blueprint);
                }
                // Revoke and stop each consumer before its provider. Iterating
                // the worker maps here would impose lexical package order.
                for lease in retiring {
                    let id = &lease.identity().selection.package;
                    lease.revoke();
                    if let Some(worker) = base.guests.get(id)
                        && next.guests.get(id).is_none_or(|kept| !Arc::ptr_eq(kept, worker))
                    {
                        worker.cancel();
                    }
                    if let Some(worker) = base.native.get(id)
                        && next.native.get(id).is_none_or(|kept| !Arc::ptr_eq(kept, worker))
                    {
                        worker.cancel();
                    }
                }
                cutover.development.publish(development_edit, development);
                let retired_review = cutover.install.take();
                cutover.live_installation = live_installation;
                cutover
                    .guest_faults
                    .retain(|id, _| next.plan().is_some_and(|plan| plan.blocked.contains(id)));
                state.engine.extension_registry = Some(next.clone());
                published.store(next.clone());
                cutover.retiring.extend(retired_workers);
                cutover.prune_retired();
                if let Some(candidate) = cutover.candidate.as_mut() {
                    candidate.phase = ExtensionCandidatePhase::Confirming;
                }
                drop(cutover);
                next.announce_service_availability(&published, on_fault);
                if manager.closed.load(Ordering::Acquire) {
                    manager.close(&next);
                }
                state.release_closed_ui_session();
                catalog.publish(&mut state.engine);
                let capture = read_model.collect_event_batch(&mut state.engine, before);
                publish_event_capture(
                    &project_document,
                    &read_model,
                    &publication_hook,
                    &mut state.engine,
                    capture,
                );
                Ok((retired, base, retired_review))
            })
            .map_err(control_error)
            .and_then(|receipt| receipt.output);
        let (retired, after_cutover) = match result {
            Ok(retired) => (Some(retired), None),
            Err(error) if Arc::ptr_eq(&candidate_registry, &self.runtime.extension_registry()) => (None, Some(error)),
            Err(error) => {
                let error = journal.abort().err().unwrap_or(error);
                admission.phase(ExtensionCandidatePhase::Failed, Some((*error).clone()));
                return Err(error);
            }
        };
        confirming();
        let confirmation = journal.confirm();
        drop(retired);
        if let Err(error) = confirmation {
            let mut error = error;
            error.details.recovery =
                Some("The new registry is active but unsaved. Retry confirmation before making another change.".into());
            state.progress.lock().expect("extension progress poisoned").unsaved = Some(Unconfirmed {
                expected,
                enabled,
                failure: (*error).clone(),
            });
            admission.phase(ExtensionCandidatePhase::Failed, Some((*error).clone()));
            return Err(error);
        }
        state
            .progress
            .lock()
            .expect("extension progress poisoned")
            .finish_confirmation(enabled);
        if let Some(error) = after_cutover {
            admission.phase(ExtensionCandidatePhase::Failed, Some((*error).clone()));
            return Err(error);
        }
        drop(admission);
        if reference.is_some() {
            self.collect_retired_archives(store);
        }
        Ok(self.status())
    }

    /// Retries a disk confirmation without preparing or publishing again.
    pub fn retry_confirmation(&self) -> ContractResult<ExtensionStatus> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        let store = state.store()?;
        let pending = {
            let progress = state.progress.lock().expect("extension progress poisoned");
            if progress.unsaved.is_some() && !progress.pending_revocations.is_empty() {
                return Err(extension_error(
                    DiagnosticCode::Deferred,
                    "Persist outstanding permission revocations before retrying confirmation.",
                ));
            }
            progress.unsaved.as_ref().map(|pending| {
                (
                    pending.expected.clone(),
                    pending.enabled.clone(),
                    progress.live_installation.as_ref().map(|live| live.profile.clone()),
                )
            })
        };
        if let Some((expected, enabled, installation)) = pending {
            if let Some(next) = installation {
                store.retry_installation(&expected, &next)?;
            } else {
                store.retry_publication(&expected, &enabled)?;
            }
            let mut progress = state.progress.lock().expect("extension progress poisoned");
            progress.finish_confirmation(enabled);
            progress.unsaved = None;
            if progress
                .candidate
                .as_ref()
                .is_some_and(|candidate| candidate.phase == ExtensionCandidatePhase::Failed)
            {
                progress.candidate = None;
            }
            drop(progress);
            self.collect_retired_archives(store);
        }
        Ok(self.status())
    }

    fn collect_retired_archives(&self, store: &PackageStore) {
        let mut progress = self.state().progress.lock().expect("extension progress poisoned");
        progress.prune_retired();
        if progress.retiring.is_empty() && self.state().native_owners.retiring().is_empty() {
            drop(progress);
            // A failed collection leaves a durable reservation. The confirmed
            // profile remains authoritative, and startup retries collection.
            let _ = store.collect_retired_archives();
        }
    }

    /// Stops admitting package work as the owning host shuts down.
    pub fn shutdown(&self) {
        self.state().close(&self.runtime.extension_registry());
        // An in-flight actor publication checks the same flag after installing its snapshot.
    }
}

type PreparedParts<T> = (
    Arc<RegistrySnapshot>,
    Arc<RegistrySnapshot>,
    CatalogFence,
    Vec<BlueprintDecl<T>>,
    Vec<ExtensionLease>,
    CatalogPublication,
    PackageProfile,
    BTreeMap<PackageId, ContentDigest>,
    Vec<ModifierSelection>,
);

fn prepare_authored(
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
    artifacts: &[PackageArtifact],
) -> ContractResult<BTreeMap<QualifiedId, Arc<PreparedAuthoredType>>> {
    let mut authored = BTreeMap::new();
    for artifact in artifacts {
        let manifest = artifact.manifest();
        if !plan
            .active
            .get(&manifest.id)
            .is_some_and(|active| active.selection.digest == artifact.digest())
        {
            continue;
        }
        for definition in &manifest.authored_types {
            if authored.len() == MAX_REGISTRATIONS {
                return Err(extension_error(
                    DiagnosticCode::Deferred,
                    "host authored type capacity exhausted",
                ));
            }
            let prepared = Arc::new(PreparedAuthoredType::new(definition).map_err(|mut diagnostic| {
                diagnostic.package = Some(manifest.id.clone());
                diagnostic
            })?);
            if base.authored.get(&definition.id).is_some_and(|previous| {
                previous.identity.schema == prepared.identity.schema && previous.identity != prepared.identity
            }) {
                let mut diagnostic = extension_error(
                    DiagnosticCode::Conflict,
                    "the authored shape changed without a new schema identity",
                );
                diagnostic.package = Some(manifest.id.clone());
                diagnostic.declaration = Some(definition.id.to_string());
                return Err(diagnostic);
            }
            authored.insert(definition.id.clone(), prepared);
        }
    }
    Ok(authored)
}

fn prepare_blueprints<T: ProjectLifecycle>(
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
    authored: &BTreeMap<QualifiedId, Arc<PreparedAuthoredType>>,
    published: &PublishedRoutes,
    artifacts: &[PackageArtifact],
    embedded_types: &Mutex<BTreeSet<QualifiedId>>,
) -> ContractResult<Vec<BlueprintDecl<T>>> {
    let contributions = &plan.contributions;
    if contributions.len() > MAX_REGISTRATIONS {
        return Err(extension_error(
            DiagnosticCode::Deferred,
            "host extension contribution capacity exhausted",
        ));
    }
    contributions
        .iter()
        .filter_map(|entry| {
            if base.prepares_module(entry) {
                return None;
            }
            if entry
                .declaration
                .execution_class()
                .is_some_and(ExecutionClass::uses_guest_wire)
                && match entry.declaration.kind {
                    Participation::Provide | Participation::Replace => {
                        base.accepts_guest_decision(&entry.key.contract)
                            || published.decisions.contains_key(&entry.key.contract)
                    }
                    Participation::Modify => {
                        base.accepts_guest_modifier(&entry.key.contract)
                            || published.decisions.contains_key(&entry.key.contract)
                    }
                    _ => false,
                }
            {
                return None;
            }
            let result = if entry.declaration.kind == Participation::Contribute
                && entry.declaration.execution_class().is_none()
                && base.is_catalog(&entry.key.contract)
            {
                artifacts
                    .iter()
                    .find(|artifact| PackageSelection::from(*artifact) == entry.package)
                    .ok_or_else(|| extension_error(DiagnosticCode::Unavailable, "catalog package archive unavailable"))
                    .and_then(|artifact| {
                        T::prepare_extension_catalog_with_context(
                            entry,
                            &ExtensionCatalogContext {
                                package: &entry.package.package,
                                artifact,
                                authored,
                                plan,
                                views: &published.views,
                                embedded_types,
                            },
                        )
                    })
            } else {
                Err(extension_error(
                    DiagnosticCode::Unsupported,
                    "host cannot prepare this extension contribution",
                ))
            };
            Some(
                result
                    .map(|mut blueprint| {
                        blueprint.id = extension_blueprint_id(&entry.key.implementation);
                        blueprint.unprefixed_catalog_id = false;
                        blueprint
                    })
                    .map_err(|mut diagnostic| {
                        diagnostic.package = Some(entry.package.package.clone());
                        diagnostic.declaration = Some(entry.key.implementation.to_string());
                        diagnostic
                    }),
            )
        })
        .collect()
}

fn prepare_leases(
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
    guests: &BTreeMap<PackageId, Arc<GuestWorker>>,
    prepare: &BTreeSet<PackageId>,
    generation: WireCounter,
    activating: &BTreeSet<PackageId>,
) -> BTreeMap<PackageId, ExtensionLease> {
    plan.active
        .iter()
        .map(|(id, package)| {
            let prior = base.lease(id);
            let failed_native = base.native.contains_key(id)
                && prior.as_ref().is_some_and(|lease| !lease.is_live())
                && package
                    .grants
                    .iter()
                    .any(|need| need.kind == PermissionKind::NativeHelper);
            let retry = failed_native && activating.contains(id);
            let lease = if prepare.contains(id) || retry {
                let requests = guests
                    .get(id)
                    .map_or_else(RequestQuota::package, |worker| worker.request_budget());
                let lease = ExtensionLease::new(
                    ActiveExtension {
                        selection: package.selection.clone(),
                        origin: package.origin.clone(),
                        generation,
                    },
                    requests,
                );
                if failed_native && !retry {
                    lease.revoke();
                }
                lease
            } else {
                prior.expect("unchanged generation has a lease")
            };
            (id.clone(), lease)
        })
        .collect()
}

fn prepare_native_owners(
    store: &PackageStore,
    expected: &PackageProfile,
    admission: &Preparation,
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
    activating: &BTreeSet<PackageId>,
    leases: &mut BTreeMap<PackageId, ExtensionLease>,
    guests: &mut BTreeMap<PackageId, Arc<GuestWorker>>,
    prepared: &mut BTreeMap<PackageId, PreparedNative>,
) -> ContractResult<BTreeMap<PackageId, Arc<NativeWorker>>> {
    let manager = &admission.manager;
    let mut owners = BTreeMap::new();
    for id in &plan.prepare_order {
        let package = &plan.active[id];
        if !package
            .grants
            .iter()
            .any(|need| need.kind == PermissionKind::NativeHelper)
        {
            continue;
        }
        if !activating.contains(id)
            && let Some(previous) = base.plan()
            && previous.desired.get(id) == Some(&package.selection)
            && let Some(issue) = previous
                .diagnostics
                .iter()
                .find(|issue| issue.package.as_ref() == Some(id) && issue.details.path == NATIVE_LAUNCH_PATH)
        {
            return Err(Box::new(issue.clone()));
        }
        // Startup can resolve the remaining graph again after another helper
        // fails. Reuse an unchanged private generation without replaying it.
        if let Some(previous) = prepared.get(id) {
            if previous.package != *package || !previous.lease.is_live() {
                let mut issue =
                    extension_error(DiagnosticCode::Deferred, "the native candidate changed during startup");
                issue.package = Some(id.clone());
                issue.details.path = NATIVE_LAUNCH_PATH.into();
                return Err(issue);
            }
            if let Some(guest) = &previous.guest {
                guests.insert(id.clone(), guest.clone());
            }
            leases.insert(id.clone(), previous.lease.clone());
            owners.insert(id.clone(), previous.worker.clone());
            continue;
        }
        let incumbent = base.native.get(id);
        let lease = &leases[id];
        if let Some(worker) = incumbent
            && (!lease.is_live() || base.leases[id].same(lease))
        {
            owners.insert(id.clone(), worker.clone());
            continue;
        }
        let start = || {
            let _publication = manager.begin_publish()?;
            admission.check()?;
            let platform = native_review_platform(base.description().platform.as_ref())?;
            let progress = manager.progress.lock().expect("extension progress poisoned");
            let revoked = progress.pending_revocations.iter().any(|(selection, scope)| {
                *selection == package.selection
                    && package.grants.iter().any(|need| PermissionScope::from(need) == *scope)
            });
            drop(progress);
            if revoked || package.origin != PackageOrigin::Installed {
                return Err(extension_error(
                    DiagnosticCode::PermissionDenied,
                    "native helper has no current local approval",
                ));
            }
            let publication = store.publication(expected)?;
            let launch = if let Some(install) = &admission.install {
                publication.admit_installation_helper(&install.approved, &package.selection, platform)?
            } else {
                publication.admit_native_helper(&package.selection, platform)?
            };
            manager.native_owners.start(
                lease.clone(),
                &launch,
                incumbent.map(Arc::as_ref),
                NativeRoutes::prepare(plan, package),
                manager.guest_host.host_request_budget(),
            )
        };
        let worker = start().map_err(|mut issue| {
            issue.package = Some(id.clone());
            issue.details.path = NATIVE_LAUNCH_PATH.into();
            issue
        })?;
        admission.check()?;
        prepared.insert(
            id.clone(),
            PreparedNative {
                package: package.clone(),
                lease: lease.clone(),
                guest: guests.get(id).cloned(),
                worker: worker.clone(),
            },
        );
        owners.insert(id.clone(), worker);
    }
    Ok(owners)
}

struct PreparedNative {
    package: ResolvedPackage,
    lease: ExtensionLease,
    guest: Option<Arc<GuestWorker>>,
    worker: Arc<NativeWorker>,
}

fn prepare_guests(
    host: &GuestHost,
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
    artifacts: &[PackageArtifact],
    prepare: &mut BTreeSet<PackageId>,
) -> ContractResult<BTreeMap<PackageId, Arc<GuestWorker>>> {
    let service_owners: BTreeSet<_> = plan
        .services
        .iter()
        .filter(|service| service.descriptor.execution == crate::extensions::ServiceExecution::QuickJs)
        .map(|service| &service.publisher.package)
        .collect();
    let mut active: BTreeMap<_, Vec<_>> = service_owners.iter().map(|id| (*id, Vec::new())).collect();
    for entry in &plan.contributions {
        if entry
            .declaration
            .execution_class()
            .is_some_and(ExecutionClass::uses_guest_wire)
        {
            active
                .entry(&entry.package.package)
                .or_default()
                .push(&entry.declaration);
        }
    }
    let mut guests = BTreeMap::new();
    for artifact in artifacts {
        let manifest = artifact.manifest();
        let Some(bindings) = active.get(&manifest.id) else {
            continue;
        };
        if !plan
            .active
            .get(&manifest.id)
            .is_some_and(|active| active.selection.digest == artifact.digest())
        {
            continue;
        }
        if !prepare.contains(&manifest.id)
            && let Some(worker) = base.guests.get(&manifest.id)
            && worker.is_live()
        {
            guests.insert(manifest.id.clone(), worker.clone());
            continue;
        }
        let script = if service_owners.contains(&manifest.id)
            || bindings
                .iter()
                .any(|entry| entry.execution_class() == Some(ExecutionClass::QuickJs))
        {
            let (handlers, services) = manifest.behavior_bindings();
            let (path, source) = manifest
                .behavior
                .as_ref()
                .and_then(|path| artifact.file(path.as_str()).map(|source| (path, source)))
                .ok_or_else(|| {
                    let mut diagnostic =
                        extension_error(DiagnosticCode::InvalidPackage, "extension behavior module is missing");
                    diagnostic.package = Some(manifest.id.clone());
                    diagnostic
                })?;
            Some(GuestScript {
                composites: manifest.composite_bindings(),
                source: source.to_vec(),
                source_map: artifact.bundle_source_map(path).map(<[u8]>::to_vec),
                handlers,
                services,
            })
        } else {
            None
        };
        #[cfg(feature = "wasm-extensions")]
        let wasm = bindings
            .iter()
            .filter(|entry| entry.execution_class() == Some(ExecutionClass::Wasm))
            .map(|entry| {
                let path = entry.wasm.as_ref().or_else(|| {
                    let variant = entry.variant.as_ref()?;
                    manifest
                        .variants
                        .iter()
                        .find(|candidate| &candidate.id == variant)
                        .map(|variant| &variant.path)
                });
                let result = path
                    .and_then(|path| artifact.file(path.as_str()))
                    .ok_or_else(|| extension_error(DiagnosticCode::InvalidPackage, "Wasm module is missing"))
                    .and_then(|bytes| host.compile_wasm(bytes));
                result
                    .map(|module| (entry.id.clone(), module))
                    .map_err(|mut diagnostic| {
                        diagnostic.package = Some(manifest.id.clone());
                        diagnostic.declaration = Some(entry.id.to_string());
                        diagnostic
                    })
            })
            .collect::<ContractResult<_>>()?;
        let worker = GuestWorker::prepare(
            host,
            GuestProgram {
                script,
                #[cfg(feature = "wasm-extensions")]
                wasm,
            },
        )
        .map_err(|mut diagnostic| {
            diagnostic.package = Some(manifest.id.clone());
            diagnostic
        })?;
        prepare.insert(manifest.id.clone());
        guests.insert(manifest.id.clone(), Arc::new(worker));
    }
    Ok(guests)
}

pub(super) fn extension_error(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Prepare, code, message))
}

pub(super) fn control_error(error: crate::application::ControlError) -> Box<Diagnostic> {
    extension_error(DiagnosticCode::Busy, error.to_string())
}
