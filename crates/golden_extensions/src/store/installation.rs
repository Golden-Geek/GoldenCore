//! An installation is held entirely in memory until the publication fence.
//! A pending proposal is never a source of startup approvals.
use super::*;
use crate::{
    ImplementationKey, InstallAction, InstallPlanItem, InstallSolution, PackageApproval, PackageProvenance,
    PermissionKind,
};

/// Exact inputs read under a single profile lock. The stamp includes pending
/// publication state even when startup would use the previous confirmed graph.
pub struct InstallationSnapshot {
    id: uuid::Uuid,
    profile: PackageProfile,
    stamp: ContentDigest,
    artifacts: Vec<PackageArtifact>,
}

/// An immutable, locally approved candidate. Only the exact reviewed archives
/// and scopes can be carried across the publication boundary.
pub struct ApprovedInstallation {
    withdrawn: BTreeSet<PackageId>,
    stamp: ContentDigest,
    profile: PackageProfile,
    artifacts: Vec<PackageArtifact>,
    available: BTreeSet<ContentDigest>,
}

impl Profile {
    pub(super) fn stamp(&self) -> ContractResult<ContentDigest> {
        Ok(ContentDigest::hash(&canonical_serialized(self)?))
    }

    fn matches_snapshot(&self, snapshot: &PackageProfile) -> bool {
        self.confirmed == snapshot.enabled
            && self.installed == snapshot.installed
            && self.repositories == snapshot.repositories
            && self.grants == snapshot.grants
            && self.installation_lock == snapshot.installation_lock
    }

    pub(super) fn apply_installation(&mut self, next: PackageProfile) {
        for (id, digests) in &self.installed {
            if !next.installed.contains_key(id) {
                self.garbage.extend(digests);
            }
        }
        self.installed = next.installed;
        self.repositories = next.repositories;
        self.installation_lock = next.installation_lock;
        self.confirmed = next.enabled;
        self.grants = next.grants;
        self.garbage
            .retain(|digest| !self.installed.values().any(|ids| ids.contains(digest)));
    }
}

impl PackageStore {
    /// Capture verified installed archives for an offline or network solve.
    /// A missing file can be repaired. Mismatched bytes are a hard failure.
    pub fn installation_snapshot(&self) -> ContractResult<InstallationSnapshot> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        let stamp = profile.stamp()?;
        profile.recover();
        let mut artifacts = Vec::new();
        for (id, digests) in &profile.installed {
            for digest in digests {
                match self.open_content(id, *digest) {
                    Ok(artifact) => artifacts.push(artifact),
                    Err(issue) if issue.code == DiagnosticCode::Unavailable => {}
                    Err(issue) => return Err(issue),
                }
            }
        }
        let profile = PackageProfile {
            installed: profile.installed,
            repositories: profile.repositories,
            installation_lock: profile.installation_lock,
            enabled: profile.confirmed,
            grants: profile.grants,
        };
        Ok(InstallationSnapshot {
            id: uuid::Uuid::new_v4(),
            profile,
            stamp,
            artifacts,
        })
    }

    /// Reject changes to the complete baseline, including previous journal state.
    pub fn check_snapshot(&self, snapshot: &InstallationSnapshot) -> ContractResult<()> {
        let _lock = self.lock()?;
        if self.read_profile()?.stamp()? != snapshot.stamp {
            return Err(stale());
        }
        Ok(())
    }

    /// Complete only the exact full journal published by this runtime. A
    /// matching already-confirmed record handles a failed final storage sync.
    pub fn retry_installation(&self, expected: &PackageProfile, next: &PackageProfile) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        if profile.pending.is_none() && profile.matches_snapshot(next) {
            return Ok(());
        }
        if !profile.matches_snapshot(expected)
            || !profile.pending.as_ref().is_some_and(|journal| {
                !journal.disable && journal.enabled == next.enabled && journal.installation.as_deref() == Some(next)
            })
        {
            return Err(stale());
        }
        for (id, digest) in &next.enabled {
            self.open_content(id, *digest)?;
        }
        profile.pending = None;
        profile.apply_installation(next.clone());
        self.write_profile(&profile)
    }
}

fn stale() -> Box<Diagnostic> {
    store_error(
        DiagnosticCode::StaleGeneration,
        "The installation profile or journal changed. Review the graph again.",
    )
}

impl InstallationSnapshot {
    /// Stable from private acquisition through cancellation or publication.
    pub fn reference(&self, epoch: crate::WireCounter) -> crate::InstallPlanRef {
        crate::InstallPlanRef { id: self.id, epoch }
    }

    pub fn profile(&self) -> &PackageProfile {
        &self.profile
    }
    pub fn artifacts(&self) -> &[PackageArtifact] {
        &self.artifacts
    }

    /// Recompute the exact affected set before deriving the next durable profile.
    pub fn approve_removal(
        &self,
        impact: &crate::RemovalImpact,
        project: &BTreeSet<PackageId>,
    ) -> ContractResult<ApprovedInstallation> {
        if self.review_removal(
            &impact.package,
            impact.disable_only,
            impact.cascade,
            impact.remove_orphans,
            project,
        )? != *impact
        {
            return Err(stale());
        }
        if !impact.cascade && impact.needs_cascade() {
            return Err(store_error(
                DiagnosticCode::Conflict,
                "Review the dependent packages and approve the cascade.",
            ));
        }
        let withdrawn: BTreeSet<_> = impact.changes().cloned().collect();
        let mut next = self.profile.clone();
        for id in &withdrawn {
            next.enabled.remove(id);
            if !impact.disable_only {
                next.installed.remove(id);
                next.repositories.remove(id);
                next.installation_lock.packages.remove(id);
                next.grants.remove_package(id);
            }
        }
        if !impact.disable_only {
            // Only optional links can cross the removal boundary. Keep explicit
            // source mappings, which can outlive an installed revision.
            for entry in next.installation_lock.packages.values_mut() {
                entry
                    .dependencies
                    .retain(|edge| !edge.optional || !withdrawn.contains(&edge.id));
            }
            next.installation_lock.check()?;
        }
        let artifacts = self
            .artifacts
            .iter()
            .filter(|a| next.enabled.get(&a.manifest().id) == Some(&a.digest()))
            .cloned()
            .collect();
        Ok(ApprovedInstallation {
            withdrawn,
            profile: next,
            artifacts,
            stamp: self.stamp,
            available: self.artifacts.iter().map(PackageArtifact::digest).collect(),
        })
    }

    fn disabled(&self, id: &PackageId) -> bool {
        !self.profile.enabled.contains_key(id)
            && (self.profile.installation_lock.packages.contains_key(id) || self.profile.installed.contains_key(id))
    }

    /// Project the immutable solution into one row per selected revision.
    pub fn review(&self, solution: &InstallSolution) -> ContractResult<Vec<InstallPlanItem>> {
        if self.profile != solution.baseline {
            return Err(stale());
        }
        Ok(solution
            .artifacts()
            .iter()
            .map(|artifact| {
                let manifest = artifact.manifest();
                let id = &manifest.id;
                let locked = &solution.installation_lock().packages[id];
                let previous = self.profile.installation_lock.packages.get(id);
                let current = self.profile.enabled.get(id);
                let previous_version = previous.map(|p| p.version.clone()).or_else(|| {
                    self.artifacts
                        .iter()
                        .find(|a| Some(&a.digest()) == current)
                        .map(|a| a.manifest().version.clone())
                });
                let action = if current == Some(&artifact.digest())
                    && self.artifacts.iter().any(|a| a.digest() == artifact.digest())
                {
                    InstallAction::Reuse
                } else if current.is_some_and(|digest| *digest != artifact.digest())
                    || previous.is_some_and(|p| p.digest != artifact.digest())
                {
                    InstallAction::ChangeVersion
                } else if self.artifacts.iter().any(|a| a.digest() == artifact.digest()) {
                    InstallAction::Enable
                } else {
                    InstallAction::Install
                };
                InstallPlanItem {
                    name: manifest.name.clone(),
                    optional: manifest
                        .dependencies
                        .iter()
                        .filter(|edge| {
                            edge.optional
                                && !previous
                                    .is_some_and(|p| p.dependencies.iter().any(|d| d.optional && d.id == edge.id))
                        })
                        .cloned()
                        .collect(),
                    selection: artifact.into(),
                    version: manifest.version.clone(),
                    previous_version,
                    provenance: locked.provenance.clone(),
                    action,
                    direct: locked.root.is_some(),
                    manually_disabled: self.disabled(id),
                    required_by: solution
                        .requirements(id)
                        .iter()
                        .map(|r| (r.path[r.path.len() - 2].clone(), r.dependency.range.clone()))
                        .collect(),
                    archive_bytes: artifact.archive_bytes().len() as u32,
                    permissions: manifest.permissions.clone(),
                    approved: manifest
                        .permissions
                        .iter()
                        .map(PermissionScope::from)
                        .filter(|scope| self.profile.grants.allows(artifact, scope))
                        .collect(),
                }
            })
            .collect())
    }

    /// Validate per-archive consent and repeat exact admission against real
    /// approvals. Native executable trust is always a separate decision.
    pub fn approve(
        &self,
        solution: &InstallSolution,
        approvals: &[PackageApproval],
        native: &[NativeHelperTrust],
        host: &HostDescription,
        builtins: &[ImplementationKey],
    ) -> ContractResult<ApprovedInstallation> {
        if self.profile != solution.baseline {
            return Err(stale());
        }
        let mut next = self.profile.clone();
        next.installation_lock = solution.installation_lock().clone();
        let mut allowed: BTreeMap<_, _> = approvals.iter().map(|a| (&a.selection, a)).collect();
        let mut helpers: BTreeMap<_, _> = native.iter().map(|a| (&a.selection, a)).collect();
        if allowed.len() != approvals.len() || helpers.len() != native.len() {
            return Err(store_error(
                DiagnosticCode::Conflict,
                "Duplicate approval for one archive.",
            ));
        }
        for artifact in solution.artifacts() {
            let selection = PackageSelection::from(artifact);
            let id = &selection.package;
            let approval = allowed.remove(&selection).ok_or_else(|| {
                store_error(
                    DiagnosticCode::PermissionDenied,
                    format!("Missing approval for {id} at {}.", selection.digest),
                )
            })?;
            if self.disabled(id) && !approval.reenable {
                return Err(store_error(
                    DiagnosticCode::PermissionDenied,
                    format!("Explicit approval is required to re-enable {id}."),
                ));
            }
            for scope in &approval.grants {
                if scope.kind == PermissionKind::NativeHelper {
                    return Err(store_error(
                        DiagnosticCode::PermissionDenied,
                        "Native helper trust requires separate approval.",
                    ));
                }
                next.grants.set(artifact, scope, true)?;
            }
            if let Some(review) = helpers.remove(&selection) {
                let platform = host
                    .platform
                    .as_ref()
                    .ok_or_else(|| store_error(DiagnosticCode::Unsupported, "No native platform."))?;
                if NativeHelperTrust::review(artifact, platform)? != *review {
                    return Err(stale());
                }
                next.grants.set_native(review.clone());
            }
            if let PackageProvenance::Git { url } = &next.installation_lock.packages[id].provenance {
                next.repositories.insert(id.clone(), url.to_string());
                next.installation_lock.source_pins.insert(id.clone(), url.clone());
            }
            next.installed.entry(id.clone()).or_default().insert(selection.digest);
            next.enabled.insert(id.clone(), selection.digest);
        }
        if !allowed.is_empty() || !helpers.is_empty() || next.enabled.len() != solution.artifacts().len() {
            return Err(store_error(
                DiagnosticCode::Conflict,
                "Approvals and selected graph differ.",
            ));
        }
        next.installation_lock.check()?;
        solution.admit(host, builtins, &next.grants)?;
        Ok(ApprovedInstallation {
            withdrawn: BTreeSet::new(),
            profile: next,
            artifacts: solution.artifacts().to_vec(),
            stamp: self.stamp,
            available: self.artifacts.iter().map(PackageArtifact::digest).collect(),
        })
    }
}

impl ApprovedInstallation {
    pub fn withdrawn(&self) -> &BTreeSet<PackageId> {
        &self.withdrawn
    }

    pub fn profile(&self) -> &PackageProfile {
        &self.profile
    }
    pub fn artifacts(&self) -> &[PackageArtifact] {
        &self.artifacts
    }
}

impl PackagePublication<'_> {
    /// Stage a separately approved native launch from private, verified bytes.
    pub fn admit_installation_helper<'a>(
        &'a self,
        installation: &'a ApprovedInstallation,
        selection: &PackageSelection,
        platform: &HostPlatform,
    ) -> ContractResult<NativeHelperLaunch<'a>> {
        if self.stamp != installation.stamp {
            return Err(stale());
        }
        let artifact = installation
            .artifacts
            .iter()
            .find(|a| PackageSelection::from(*a) == *selection)
            .ok_or_else(stale)?;
        let trust = NativeHelperTrust::review(artifact, platform)?;
        let target = installation.profile.grants.native_target(&trust).ok_or_else(|| {
            store_error(
                DiagnosticCode::PermissionDenied,
                "Native helper trust requires separate approval.",
            )
        })?;
        Ok(NativeHelperLaunch {
            target,
            artifact: artifact.clone(),
            profile_root: &self.store.root,
        })
    }

    /// Reserve all profile fields before cutover. Only confirm can expose them.
    pub fn record_installation(&mut self, installation: &ApprovedInstallation) -> ContractResult<()> {
        if self.stamp != installation.stamp || self.profile.pending.is_some() {
            return Err(stale());
        }
        if self.store.content.canonicalize().map_err(store_io)? != self.store.content {
            return Err(store_error(DiagnosticCode::Rejected, "Archive directory changed."));
        }
        let next = &installation.profile;
        let result = (|| {
            for artifact in &installation.artifacts {
                let id = &artifact.manifest().id;
                if !installation.available.contains(&artifact.digest()) && self.store.store_archive(artifact)? {
                    self.created.push(self.store.content_path(artifact.digest()));
                }
                self.store.open_content(id, artifact.digest())?;
            }
            self.profile.pending = Some(SelectionJournal {
                enabled: next.enabled.clone(),
                disable: false,
                installation: Some(Box::new(next.clone())),
            });
            self.store.write_profile(&self.profile)
        })();
        if let Err(issue) = result {
            if self.profile.pending.take().is_some() {
                self.store.write_profile(&self.profile)?;
            }
            self.discard_created()?;
            return Err(issue);
        }
        Ok(())
    }

    pub(super) fn discard_created(&mut self) -> ContractResult<()> {
        for path in self.created.drain(..) {
            fs::remove_file(path).map_err(store_io)?;
        }
        Ok(())
    }
}
