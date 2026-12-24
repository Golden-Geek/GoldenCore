use super::*;

impl Problem<'_> {
    pub(super) fn finish(
        &self,
        selected: &Selected,
        constraints: Constraints,
        evaluations: usize,
    ) -> ContractResult<InstallSolution> {
        let input = &self.input;
        let mut lock = input.profile.installation_lock.clone();
        let mut pending = BTreeMap::<_, BTreeSet<_>>::new();
        // This scratch copy never leaves the solver. It allows exact admission
        // to distinguish unavailable capabilities from unreviewed permissions.
        let mut provisional = input.profile.grants.clone();
        let mut artifacts = Vec::with_capacity(selected.len());
        for (id, choice) in selected {
            let artifact = &choice.artifact;
            let manifest = artifact.manifest();
            let previous = lock.packages.get(id);
            let direct = id == &self.target
                && !matches!(
                    input.target,
                    InstallTarget::Update { .. }
                        | InstallTarget::Repair { .. }
                        | InstallTarget::Installed { promote: false, .. }
                );
            let legacy = previous.is_none() && input.profile.installed.contains_key(id);
            let mut root = previous.and_then(|p| p.root.clone());
            if root.is_none() && (direct || legacy) {
                let range = if manifest.version.version().pre.is_empty() {
                    "*".to_owned()
                } else {
                    format!("={}", manifest.version)
                };
                root = Some(range.parse().map_err(|_| {
                    error(
                        DiagnosticCode::InvalidPackage,
                        format!("Cannot represent the root version range for {id}."),
                    )
                })?);
            }
            let pinned = previous.is_some_and(|p| p.pinned);
            let dependencies = self.edges(choice).cloned().collect();
            lock.packages.insert(
                id.clone(),
                LockedPackage {
                    version: manifest.version.clone(),
                    digest: artifact.digest(),
                    provenance: choice.source.clone(),
                    root,
                    pinned,
                    dependencies,
                },
            );
            for need in manifest.permissions.iter().filter(|need| need.required) {
                let scope = PermissionScope::from(need);
                if provisional.allows(artifact, &scope) {
                    continue;
                }
                if need.kind == PermissionKind::NativeHelper {
                    // Only the matching platform variant is reviewable. The
                    // resolver reports a missing required native platform.
                    let Some(platform) = &input.host.platform else { continue };
                    let review = NativeHelperTrust::review(artifact, platform)?;
                    if review.permission() != scope {
                        continue;
                    }
                    provisional.set_native(review);
                } else {
                    provisional.set(artifact, &scope, true)?;
                }
                pending.entry(id.clone()).or_default().insert(scope);
            }
            artifacts.push(artifact.clone());
        }
        lock.check()?;
        let admitted = exact(&artifacts, input.host, input.builtins, &provisional)?;
        let artifacts = admitted
            .prepare_order
            .iter()
            .map(|id| selected[id].artifact.clone())
            .collect();
        Ok(InstallSolution {
            baseline: input.profile.clone(),
            target: self.target.clone(),
            artifacts,
            lock,
            pending,
            incoming: constraints.incoming,
            evaluations,
        })
    }
}

pub(super) fn exact(
    artifacts: &[PackageArtifact],
    host: &HostDescription,
    builtins: &[ImplementationKey],
    grants: &GrantSet,
) -> ContractResult<ResolutionPlan> {
    let enabled: Vec<_> = artifacts.iter().map(PackageSelection::from).collect();
    let plan = resolve_extensions(ResolutionInput {
        host,
        installed: artifacts,
        enabled: &enabled,
        grants,
        development: &[],
        builtins,
        modifiers: &[],
    })?;
    if !plan.blocked.is_empty() || plan.active.len() != enabled.len() {
        let issue = plan
            .diagnostics
            .iter()
            .filter(|d| d.package.as_ref().is_some_and(|id| plan.blocked.contains(id)))
            .min_by_key(|d| match d.code {
                DiagnosticCode::Cycle => 0,
                DiagnosticCode::DependencyMissing => 2,
                _ => 1,
            });
        return Err(issue
            .cloned()
            .map(Box::new)
            .unwrap_or_else(|| error(DiagnosticCode::Conflict, "Exact admission blocked a required package.")));
    }
    Ok(plan)
}
