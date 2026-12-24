use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::extensions::{
    ApprovedInstallation, InstallPlanPhase, InstallPlanRef, InstallPlanReview, InstallSolution, InstallationSnapshot,
    PackageApproval,
};

const REVIEW_LIFETIME: Duration = Duration::from_secs(15 * 60);

pub(super) struct PendingInstall {
    snapshot: InstallationSnapshot,
    proposal: Proposal,
    review: InstallPlanReview,
    expires: Instant,
}

enum Proposal {
    Install(Box<InstallSolution>),
    Removal(ProjectUse),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ProjectUse {
    generation: crate::app::ProjectGeneration,
    packages: BTreeSet<PackageId>,
}

impl ProjectUse {
    pub(super) fn capture<T: ProjectLifecycle>(
        engine: &crate::engine::Engine<T>,
        generation: crate::app::ProjectGeneration,
    ) -> ContractResult<Self> {
        let mut packages = T::project_extension_packages(engine)?;
        let mut keep = |id: &QualifiedId| {
            if let Ok(package) = id.owner().as_str().parse::<PackageId>() {
                packages.insert(package);
            }
        };
        for (id, _) in engine.nodes.iter() {
            if let Some(identity) = engine.authored_extension_type(id) {
                keep(&identity.id);
            }
        }
        if let Some(registry) = engine.extension_registry() {
            for entry in engine.extension_project_choices(registry) {
                for id in entry.choice.requested.iter().chain(&entry.choice.effective) {
                    keep(id);
                }
            }
        }
        for selection in modifier_selections(engine)? {
            for id in selection.enabled.iter().chain(&selection.user_order) {
                keep(id);
            }
        }
        Ok(Self { generation, packages })
    }
}

pub(super) struct InstallationChange {
    pub reference: InstallPlanRef,
    pub approved: ApprovedInstallation,
    pub project: Option<ProjectUse>,
}

pub(super) struct LiveInstallation {
    pub profile: PackageProfile,
    pub artifacts: Vec<PackageArtifact>,
}

impl Progress {
    pub(super) fn finish_confirmation(&mut self, enabled: BTreeMap<PackageId, ContentDigest>) {
        if let Some(live) = self.live_installation.take() {
            self.profile = live.profile;
        } else {
            self.profile.enabled = enabled;
        }
    }

    // The same mutex guards cancellation and the final pre-swap check.
    pub(super) fn check_install(&self, reference: InstallPlanRef) -> ContractResult<&Arc<PendingInstall>> {
        let pending = self
            .install
            .as_ref()
            .filter(|pending| pending.review.plan == reference)
            .ok_or_else(|| {
                extension_error(
                    DiagnosticCode::StaleGeneration,
                    "The installation plan was cancelled or replaced.",
                )
            })?;
        if Instant::now() >= pending.expires {
            return Err(extension_error(
                DiagnosticCode::Timeout,
                "The installation review expired.",
            ));
        }
        Ok(pending)
    }
}

impl<T: ProjectLifecycle> ExtensionManager<T> {
    /// Capture the exact profile and inspected archives for a trusted local
    /// manager request. No lock is held during acquisition or user review.
    pub fn installation_snapshot(&self) -> ContractResult<(WireCounter, InstallationSnapshot)> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        self.check_review_writable()?;
        let epoch = self.runtime.extension_registry().epoch();
        Ok((epoch, state.store()?.installation_snapshot()?))
    }

    /// Retain the immutable solution in this manager. Only its opaque reference
    /// and review data need to cross the desktop boundary.
    pub fn plan_installation(
        &self,
        epoch: WireCounter,
        snapshot: InstallationSnapshot,
        solution: InstallSolution,
    ) -> ContractResult<InstallPlanReview> {
        self.retain_review(epoch, snapshot, Proposal::Install(Box::new(solution)), None)
    }

    /// Preview the saved graph, including disabled consumers and protected
    /// project references. Changing either option produces a new reference.
    pub fn plan_removal(
        &self,
        package: &PackageId,
        disable_only: bool,
        cascade: bool,
        remove_orphans: bool,
    ) -> ContractResult<InstallPlanReview> {
        let (epoch, snapshot) = self.installation_snapshot()?;
        let project = self
            .runtime
            .inner
            .control
            .call(|state| ProjectUse::capture(&state.engine, state.project_generation()))
            .map_err(control_error)?
            .output?;
        let removal = snapshot.review_removal(package, disable_only, cascade, remove_orphans, &project.packages)?;
        self.retain_review(epoch, snapshot, Proposal::Removal(project), Some(removal))
    }

    fn retain_review(
        &self,
        epoch: WireCounter,
        snapshot: InstallationSnapshot,
        proposal: Proposal,
        removal: Option<crate::extensions::RemovalImpact>,
    ) -> ContractResult<InstallPlanReview> {
        let state = self.state();
        let _publication = state.begin_publish()?;
        self.check_review_writable()?;
        self.check_review_epoch(epoch)?;
        state.store()?.check_snapshot(&snapshot)?;
        let (target, items, artifacts) = match &proposal {
            Proposal::Install(solution) => (
                solution.target().clone(),
                snapshot.review(solution)?,
                solution.artifacts(),
            ),
            Proposal::Removal(_) => (
                removal.as_ref().expect("removal review").package.clone(),
                Vec::new(),
                &[][..],
            ),
        };
        let expires = Instant::now() + REVIEW_LIFETIME;
        let expires_at_ms = (SystemTime::now() + REVIEW_LIFETIME)
            .duration_since(UNIX_EPOCH)
            .map_err(|_| extension_error(DiagnosticCode::Unavailable, "System clock is unavailable."))?
            .as_millis() as u64;
        let registry = self.runtime.extension_registry();
        let helpers = registry
            .description()
            .platform
            .iter()
            .flat_map(|platform| {
                artifacts
                    .iter()
                    .filter_map(move |artifact| NativeHelperTrust::review(artifact, platform).ok())
            })
            .collect();
        let review = InstallPlanReview {
            plan: snapshot.reference(epoch),
            target,
            removal,
            helpers,
            expires_at_ms: WireCounter::new(expires_at_ms),
            phase: InstallPlanPhase::AwaitingReview,
            items,
            diagnostics: Vec::new(),
        };
        let pending = PendingInstall {
            snapshot,
            proposal,
            review: review.clone(),
            expires,
        };
        state.progress.lock().expect("extension progress poisoned").install = Some(Arc::new(pending));
        Ok(review)
    }

    fn pending_installation(&self, reference: InstallPlanRef) -> ContractResult<Arc<PendingInstall>> {
        self.check_review_writable()?;
        self.check_review_epoch(reference.epoch)?;
        let pending = self
            .state()
            .progress
            .lock()
            .expect("extension progress poisoned")
            .check_install(reference)?
            .clone();
        self.state().store()?.check_snapshot(&pending.snapshot)?;
        Ok(pending)
    }

    /// Reopen a still-current review without re-fetching any release.
    pub fn review_installation(&self, reference: InstallPlanRef) -> ContractResult<InstallPlanReview> {
        Ok(self.pending_installation(reference)?.review.clone())
    }

    /// Inspect a planned native executable separately from ordinary grants.
    pub fn review_installation_helper(
        &self,
        reference: InstallPlanRef,
        selection: &PackageSelection,
    ) -> ContractResult<NativeHelperTrust> {
        let pending = self.pending_installation(reference)?;
        let registry = self.runtime.extension_registry();
        let platform = native_review_platform(registry.description().platform.as_ref())?;
        let Proposal::Install(solution) = &pending.proposal else {
            return Err(extension_error(
                DiagnosticCode::Rejected,
                "Removal cannot grant native trust.",
            ));
        };
        let artifact = solution
            .artifacts()
            .iter()
            .find(|a| PackageSelection::from(*a) == *selection)
            .ok_or_else(|| {
                extension_error(
                    DiagnosticCode::Rejected,
                    "Native selection is outside the reviewed installation.",
                )
            })?;
        NativeHelperTrust::review(artifact, platform)
    }

    /// Invalidate a pending review or preparation. A cutover that already won
    /// the publication fence cannot be cancelled.
    pub fn cancel_installation(&self, reference: InstallPlanRef) -> ContractResult<()> {
        let mut progress = self.state().progress.lock().expect("extension progress poisoned");
        if !progress.install.as_ref().is_some_and(|p| p.review.plan == reference) {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "The installation review is no longer pending.",
            ));
        }
        let retired = progress.install.take();
        drop(progress);
        drop(retired);
        Ok(())
    }

    /// Prepare one candidate for every selected revision. No profile writes
    /// or public registry changes occur until `commit`.
    pub fn prepare_installation(
        &self,
        reference: InstallPlanRef,
        approvals: &[PackageApproval],
        native: &[NativeHelperTrust],
    ) -> ContractResult<PreparedExtensionChange<T>> {
        let (approved, project) = {
            let _publication = self.state().begin_publish()?;
            let pending = self.pending_installation(reference)?;
            let registry = self.runtime.extension_registry();
            if !native.is_empty() {
                native_review_platform(registry.description().platform.as_ref())?;
            }
            match &pending.proposal {
                Proposal::Install(solution) => {
                    let builtins: Vec<_> = registry.builtin_implementations().collect();
                    (
                        pending
                            .snapshot
                            .approve(solution, approvals, native, registry.description(), &builtins)?,
                        None,
                    )
                }
                Proposal::Removal(project) => {
                    if !approvals.is_empty() || !native.is_empty() {
                        return Err(extension_error(
                            DiagnosticCode::Rejected,
                            "Removal cannot include grants.",
                        ));
                    }
                    let impact = pending.review.removal.as_ref().expect("removal review");
                    (
                        pending.snapshot.approve_removal(impact, &project.packages)?,
                        Some(project.clone()),
                    )
                }
            }
        };
        self.prepare_request(
            None,
            None,
            Some(reference.epoch),
            Some(InstallationChange {
                reference,
                approved,
                project,
            }),
        )
    }
}
