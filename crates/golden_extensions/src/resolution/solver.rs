//! Version search is separate from exact admission. Nothing here opens a
//! repository, invokes package code or mutates a profile.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::graph;
use crate::{
    ContentDigest, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, GitRepository, GrantSet,
    HostDescription, ImplementationKey, InstallTarget, InstallationLock, LockedPackage, PackageArtifact,
    PackageDependency, PackageId, PackageProfile, PackageProvenance, PackageSelection, PackageSource, PackageVersion,
    PermissionKind, PermissionScope, ResolutionInput, ResolutionPlan, VersionRange, native_helper::NativeHelperTrust,
    resolve_extensions,
};

mod admission;
mod choices;
mod constraints;

use choices::Frame;
use constraints::Constraints;

/// Metadata used to order and prune candidates before inspecting archives.
/// The provider retains the download location and verification policy in `entry`.
pub struct InstallOffer<T> {
    pub version: PackageVersion,
    pub prerelease: bool,
    pub digest: Option<ContentDigest>,
    pub entry: T,
}

/// A trusted host supplies a verified catalog and a private, bounded artifact cache.
/// Empty lists indicate exhausted alternatives. Transport and integrity errors are
/// terminal and must never be treated as an invitation to switch sources.
pub trait InstallCatalog {
    type Entry: Send;
    fn official(&self, id: &PackageId) -> Option<&PackageProvenance>;
    /// A temporary mapping for an otherwise unresolved dependency. The
    /// installed profile changes only after review of the verified package.
    fn supplied_source(&self, _id: &PackageId) -> Option<&GitRepository> {
        None
    }
    /// Verify a local archive against the complete signed entry before
    /// attributing its bytes to a registered publisher.
    fn attests(&self, _artifact: &PackageArtifact) -> bool {
        false
    }
    fn check_cancelled(&self) -> ContractResult<()>;
    fn identify(
        &mut self,
        url: &GitRepository,
        exact: Option<&PackageVersion>,
    ) -> impl Future<Output = ContractResult<PackageId>> + Send;
    fn list(
        &mut self,
        id: &PackageId,
        source: &PackageProvenance,
    ) -> impl Future<Output = ContractResult<Vec<InstallOffer<Self::Entry>>>> + Send;
    fn inspect(
        &mut self,
        id: &PackageId,
        entry: Self::Entry,
    ) -> impl Future<Output = ContractResult<PackageArtifact>> + Send;
}

/// Limits apply to one request, including candidates abandoned by backtracking.
#[derive(Clone, Copy, Debug)]
pub struct SearchLimits {
    pub depth: usize,
    pub packages: usize,
    pub evaluations: usize,
}

impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            depth: 32,
            packages: 256,
            evaluations: 2048,
        }
    }
}

/// A stable snapshot of the installed profile and host. Missing archives may
/// be reacquired by digest. Local files must be inspected by the caller.
pub struct InstallInput<'a> {
    pub host: &'a HostDescription,
    pub builtins: &'a [ImplementationKey],
    pub profile: &'a PackageProfile,
    pub installed: &'a [PackageArtifact],
    pub target: &'a InstallTarget,
    pub local: Option<&'a PackageArtifact>,
    /// Explicit opt-ins as (consumer, provider) pairs.
    pub optional: &'a BTreeSet<(PackageId, PackageId)>,
    pub limits: SearchLimits,
}

/// A complete immutable proposal. This carries no authority to activate it.
pub struct InstallSolution {
    pub(crate) baseline: PackageProfile,
    target: PackageId,
    artifacts: Vec<PackageArtifact>,
    lock: InstallationLock,
    pending: BTreeMap<PackageId, BTreeSet<PermissionScope>>,
    incoming: BTreeMap<PackageId, Vec<InstallRequirement>>,
    evaluations: usize,
}

/// One incoming edge and a deterministic path to its consumer.
#[derive(Clone, Debug)]
pub struct InstallRequirement {
    pub path: Vec<PackageId>,
    pub dependency: PackageDependency,
}

impl InstallSolution {
    pub fn target(&self) -> &PackageId {
        &self.target
    }
    /// Exact selected archives, in provider-first order.
    pub fn artifacts(&self) -> &[PackageArtifact] {
        &self.artifacts
    }
    /// Includes retained disabled roots and their original locks.
    pub fn installation_lock(&self) -> &InstallationLock {
        &self.lock
    }
    pub fn pending(&self) -> &BTreeMap<PackageId, BTreeSet<PermissionScope>> {
        &self.pending
    }
    pub fn requirements(&self, id: &PackageId) -> &[InstallRequirement] {
        self.incoming.get(id).map_or(&[], Vec::as_slice)
    }
    pub fn evaluations(&self) -> usize {
        self.evaluations
    }

    /// Repeat admission with the actual grants. Missing required approvals
    /// and newly incompatible host capabilities block the entire proposal.
    pub fn admit(
        &self,
        host: &HostDescription,
        builtins: &[ImplementationKey],
        grants: &GrantSet,
    ) -> ContractResult<ResolutionPlan> {
        admission::exact(&self.artifacts, host, builtins, grants)
    }
}

struct Selection {
    artifact: PackageArtifact,
    source: PackageProvenance,
}

type Selected = BTreeMap<PackageId, Selection>;

struct Problem<'a> {
    input: InstallInput<'a>,
    target: PackageId,
    // Preserve all enabled selections, including active dependents from older profiles.
    roots: BTreeSet<PackageId>,
    installed: BTreeMap<PackageId, Vec<&'a PackageArtifact>>,
}

impl<'a> Problem<'a> {
    async fn new(input: InstallInput<'a>, catalog: &mut impl InstallCatalog) -> ContractResult<Self> {
        input.host.check()?;
        input.profile.installation_lock.check()?;
        let target = match input.target {
            InstallTarget::Installed { selection, .. } => {
                if !input.installed.iter().any(|a| PackageSelection::from(a) == *selection)
                    || !input
                        .profile
                        .installed
                        .get(&selection.package)
                        .is_some_and(|ids| ids.contains(&selection.digest))
                {
                    return Err(missing(&selection.package, "repair the missing archive first"));
                }
                selection.package.clone()
            }
            InstallTarget::LocalFile {} => input
                .local
                .ok_or_else(|| error(DiagnosticCode::InvalidPayload, "Missing selected local archive."))?
                .manifest()
                .id
                .clone(),
            InstallTarget::Git { url, version } => catalog.identify(url, version.as_ref()).await?,
            InstallTarget::Official { package, .. } => package.clone(),
            InstallTarget::Update { package, .. } | InstallTarget::Repair { package } => {
                if !input.profile.installation_lock.packages.contains_key(package)
                    && !input.profile.enabled.contains_key(package)
                    && !input.profile.installed.contains_key(package)
                {
                    return Err(missing(package, "no installed package or lock"));
                }
                package.clone()
            }
        };
        let mut installed = BTreeMap::<_, Vec<_>>::new();
        for artifact in input.installed {
            let id = &artifact.manifest().id;
            if input
                .profile
                .installed
                .get(id)
                .is_some_and(|digests| digests.contains(&artifact.digest()))
            {
                installed.entry(id.clone()).or_default().push(artifact);
            }
        }
        let mut roots: BTreeSet<_> = input.profile.enabled.keys().cloned().collect();
        roots.insert(target.clone());
        Ok(Self {
            input,
            target,
            roots,
            installed,
        })
    }

    fn edges<'b>(&'b self, selection: &'b Selection) -> impl Iterator<Item = &'b PackageDependency> {
        let manifest = selection.artifact.manifest();
        let previous = self.input.profile.installation_lock.packages.get(&manifest.id);
        manifest.dependencies.iter().filter(move |edge| {
            !edge.optional
                || self.input.optional.contains(&(manifest.id.clone(), edge.id.clone()))
                || previous.is_some_and(|old| old.dependencies.iter().any(|e| e.optional && e.id == edge.id))
        })
    }
}

/// Explore candidates in deterministic preference order. Rebuild constraints
/// from the retained decisions after each change, so no abandoned manifest
/// can leave an edge, source, permission or package in the solution.
pub async fn solve_install(
    input: InstallInput<'_>,
    catalog: &mut impl InstallCatalog,
) -> ContractResult<InstallSolution> {
    catalog.check_cancelled()?;
    let problem = Problem::new(input, catalog).await?;
    let mut selected = Selected::new();
    let mut stack = Vec::new();
    let mut evaluations = 0;
    let mut encountered = BTreeSet::new();
    let mut failure = None;
    loop {
        catalog.check_cancelled()?;
        let result = Constraints::collect(&problem, &selected, catalog);
        match result {
            Ok(constraints) => {
                encountered.extend(constraints.sources.keys().cloned());
                if encountered.len() > problem.input.limits.packages {
                    return Err(bound("package count", problem.input.limits.packages));
                }
                if let Some(id) = constraints.next(&problem, &selected) {
                    let frame = Frame::new(&problem, &constraints, id, catalog).await?;
                    stack.push(frame);
                } else {
                    match problem.finish(&selected, constraints, evaluations) {
                        Ok(solution) => {
                            catalog.check_cancelled()?;
                            return Ok(solution);
                        }
                        Err(diagnostic) => {
                            failure.get_or_insert(diagnostic);
                        }
                    }
                }
            }
            Err(issue) if issue.code == DiagnosticCode::Rejected => return Err(issue),
            Err(issue) => {
                failure.get_or_insert(issue);
            }
        }
        loop {
            let Some(frame) = stack.last_mut() else {
                let mut issue = failure.expect("exhausted search has a diagnostic");
                if matches!(problem.input.target, InstallTarget::Update { .. }) {
                    // The search also starts at active transitive packages. Trace
                    // their constraints back to named installations for the user.
                    let locked = &problem.input.profile.installation_lock.packages;
                    let graph: graph::Graph<_> = locked
                        .iter()
                        .map(|(id, record)| (id.clone(), record.dependencies.iter().map(|d| d.id.clone()).collect()))
                        .collect();
                    let affected = graph::affected(&graph, &[problem.target.clone()].into());
                    let roots: Vec<_> = locked
                        .iter()
                        .filter(|(id, record)| record.root.is_some() && affected.contains_key(*id))
                        .map(|(id, _)| id.to_string())
                        .collect();
                    if !roots.is_empty() {
                        issue.message.push_str(&format!(
                            " Update held back for {}. Affected installations include {}.",
                            problem.target,
                            roots.join(", ")
                        ));
                    }
                }
                return Err(issue);
            };
            selected.remove(&frame.id);
            if let Some(choice) = frame.next(&problem, catalog, &mut evaluations).await? {
                // Reject host-only failures before contacting any repository
                // named by an unusable release. Publisher requirements still
                // need the complete selection and are checked by admission.
                let report = choice
                    .artifact
                    .offline_compatibility(problem.input.host, &BTreeMap::new())?;
                if let Some(issue) = report
                    .diagnostics
                    .into_iter()
                    .find(|row| row.blocking && row.diagnostic.details.dependency_chain.is_empty())
                {
                    failure.get_or_insert(Box::new(issue.diagnostic));
                    continue;
                }
                selected.insert(frame.id.clone(), choice);
                break;
            }
            let frame = stack.pop().unwrap();
            failure.get_or_insert(frame.exhausted);
        }
    }
}

fn error(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Resolve, code, message))
}

fn missing(id: &PackageId, reason: &str) -> Box<Diagnostic> {
    let mut issue = error(DiagnosticCode::DependencyMissing, format!("Missing {id} ({reason})."));
    issue.package = Some(id.clone());
    issue
}

fn bound(name: &str, value: usize) -> Box<Diagnostic> {
    error(
        DiagnosticCode::Rejected,
        format!("Install search exceeded the {name} limit of {value}."),
    )
}

fn path_text(path: &[PackageId]) -> String {
    path.iter().map(ToString::to_string).collect::<Vec<_>>().join(" -> ")
}
