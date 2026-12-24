use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::extensions::{
    ApprovedInstallation, InstallPlanPhase, InstallPlanRef, InstallPlanReview, InstallSolution, InstallationSnapshot,
    PackageApproval,
};

const REVIEW_LIFETIME: Duration = Duration::from_secs(15 * 60);

pub(super) struct PendingInstall {
    snapshot: InstallationSnapshot,
    solution: InstallSolution,
    review: InstallPlanReview,
    expires: Instant,
}

pub(super) struct InstallationChange {
    pub reference: InstallPlanRef,
    pub approved: ApprovedInstallation,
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
        let state = self.state();
        let _publication = state.begin_publish()?;
        self.check_review_writable()?;
        self.check_review_epoch(epoch)?;
        state.store()?.check_snapshot(&snapshot)?;
        let items = snapshot.review(&solution)?;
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
                solution
                    .artifacts()
                    .iter()
                    .filter_map(move |artifact| NativeHelperTrust::review(artifact, platform).ok())
            })
            .collect();
        let review = InstallPlanReview {
            plan: snapshot.reference(epoch),
            target: solution.target().clone(),
            helpers,
            expires_at_ms: WireCounter::new(expires_at_ms),
            phase: InstallPlanPhase::AwaitingReview,
            items,
            diagnostics: Vec::new(),
        };
        let pending = PendingInstall {
            snapshot,
            solution,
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
        let artifact = pending
            .solution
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
        let approved = {
            let _publication = self.state().begin_publish()?;
            let pending = self.pending_installation(reference)?;
            let registry = self.runtime.extension_registry();
            if !native.is_empty() {
                native_review_platform(registry.description().platform.as_ref())?;
            }
            let builtins: Vec<_> = registry.builtin_implementations().collect();
            pending
                .snapshot
                .approve(&pending.solution, approvals, native, registry.description(), &builtins)?
        };
        self.prepare_request(
            None,
            None,
            Some(reference.epoch),
            Some(InstallationChange { reference, approved }),
        )
    }
}
