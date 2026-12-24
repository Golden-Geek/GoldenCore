//! Acquisition belongs to the local manager. These records are separate from
//! the active runtime registry and from project requirements.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::{
    ContentDigest, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, GitRepository, PackageDependency,
    PackageId, PackageSelection, PackageSource, PackageVersion, PermissionNeed, PermissionScope, VersionRange,
    WireCounter,
};

/// The origin approved for an exact artifact. A local file never grants a
/// package access to the user's path. Official provenance identifies the index
/// that vouched for the publisher when the selection was made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PackageProvenance {
    LocalFile {},
    Official {
        publisher: String,
        repository: GitRepository,
        index: ContentDigest,
    },
    Git {
        url: GitRepository,
    },
}

impl PackageProvenance {
    pub fn repository(&self) -> Option<&GitRepository> {
        match self {
            Self::Git { url } => Some(url),
            Self::Official { repository, .. } => Some(repository),
            Self::LocalFile {} => None,
        }
    }
}

/// One version per ID, including manually disabled roots. The map key supplies
/// the ID. Each incoming edge retains its own requested range and source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LockedPackage {
    pub version: PackageVersion,
    pub digest: ContentDigest,
    pub provenance: PackageProvenance,
    /// Present only on direct installations, including promoted dependencies.
    pub root: Option<VersionRange>,
    pub pinned: bool,
    /// Required edges plus any optional edges the user selected.
    pub dependencies: Vec<PackageDependency>,
}

/// Confirmed local graph. Grants remain keyed by exact revision in the profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallationLock {
    pub packages: BTreeMap<PackageId, LockedPackage>,
    /// Explicit local mappings can outlive an installed revision.
    pub source_pins: BTreeMap<PackageId, GitRepository>,
}

impl InstallationLock {
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty() && self.source_pins.is_empty()
    }

    /// Check the recorded constraints without opening an archive or fetching a
    /// missing artifact. The manager must still verify artifacts before use.
    pub fn check(&self) -> ContractResult<()> {
        for (id, package) in &self.packages {
            let conflict = |reason: &str| {
                let mut issue = Diagnostic::new(DiagnosticPhase::Resolve, DiagnosticCode::Conflict, reason);
                issue.package = Some(id.clone());
                Box::new(issue)
            };
            if package
                .root
                .as_ref()
                .is_some_and(|range| !range.matches(&package.version))
            {
                return Err(conflict("locked version does not satisfy the root request"));
            }
            if let Some(pin) = self.source_pins.get(id)
                && package.provenance.repository() != Some(pin)
            {
                return Err(conflict("locked origin differs from the approved repository"));
            }
            let mut seen = BTreeSet::new();
            for edge in &package.dependencies {
                if !seen.insert(&edge.id) {
                    return Err(conflict("duplicate locked dependency"));
                }
                let target = self.packages.get(&edge.id);
                if !target.is_some_and(|target| edge.range.matches(&target.version)) {
                    let mut issue = conflict("missing or incompatible locked dependency");
                    issue.details.dependency_chain = vec![id.clone(), edge.id.clone()];
                    issue.details.expected = Some(edge.range.to_string());
                    issue.details.actual = target.map(|p| p.version.to_string());
                    return Err(issue);
                }
                if let PackageSource::Git { url } = &edge.source
                    && target.and_then(|p| p.provenance.repository()) != Some(url)
                {
                    let mut issue = conflict("declared Git source differs from the locked repository");
                    issue.details.dependency_chain = vec![id.clone(), edge.id.clone()];
                    issue.details.expected = Some(url.to_string());
                    return Err(issue);
                }
            }
        }
        Ok(())
    }
}

/// The desktop chooses any local file itself. A missing version requests the
/// latest compatible stable version. A selected archive or version is exact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum InstallTarget {
    LocalFile {},
    Installed {
        selection: PackageSelection,
        promote: bool,
    },
    Official {
        package: PackageId,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        version: Option<PackageVersion>,
    },
    Git {
        url: GitRepository,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        version: Option<PackageVersion>,
    },
    Update {
        package: PackageId,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        version: Option<PackageVersion>,
    },
    Repair {
        package: PackageId,
    },
}

/// The host retains all verified bytes and the immutable proposed graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallPlanRef {
    pub id: Uuid,
    pub epoch: WireCounter,
}

/// Consent for just one reviewed revision, including an explicit re-enable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageApproval {
    pub selection: PackageSelection,
    pub grants: BTreeSet<PermissionScope>,
    pub reenable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum InstallPlanPhase {
    Resolving,
    Fetching,
    Verifying,
    AwaitingReview,
    Preparing,
    Activating,
    Confirming,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum InstallAction {
    Reuse,
    Enable,
    Install,
    ChangeVersion,
    Disable,
    Remove,
}

/// A review lists each package once, even when multiple roots need it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InstallPlanItem {
    pub name: String,
    /// Optional edges that the user can add to this review.
    pub optional: Vec<PackageDependency>,
    pub selection: PackageSelection,
    pub version: PackageVersion,
    pub previous_version: Option<PackageVersion>,
    pub provenance: PackageProvenance,
    pub action: InstallAction,
    pub direct: bool,
    pub manually_disabled: bool,
    pub required_by: BTreeMap<PackageId, VersionRange>,
    pub archive_bytes: u32,
    pub permissions: Vec<PermissionNeed>,
    pub approved: BTreeSet<PermissionScope>,
}

/// Amend one local acquisition without sending archives or grants through the UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum InstallRevision {
    Optional {
        consumer: PackageId,
        package: PackageId,
        selected: bool,
    },
    Source {
        package: PackageId,
        url: GitRepository,
    },
    RequiredOnly,
}

/// Read-only projection. A commit accepts only the reference and scoped approvals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InstallPlanReview {
    pub plan: InstallPlanRef,
    pub target: PackageId,
    pub removal: Option<RemovalImpact>,
    pub helpers: Vec<crate::native_helper::NativeHelperTrust>,
    pub expires_at_ms: WireCounter,
    pub phase: InstallPlanPhase,
    pub items: Vec<InstallPlanItem>,
    pub diagnostics: Vec<Diagnostic>,
}

/// One consumer-first preview. Cascade and cleanup each require explicit consent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RemovalImpact {
    pub package: PackageId,
    pub disable_only: bool,
    pub cascade: bool,
    pub remove_orphans: bool,
    pub entries: Vec<RemovalEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RemovalEntry {
    pub package: PackageId,
    pub version: Option<PackageVersion>,
    pub required_by: BTreeSet<PackageId>,
    pub enabled: bool,
    pub direct: bool,
    pub pinned: bool,
    pub project: bool,
    pub orphan: bool,
}

impl RemovalImpact {
    pub fn needs_cascade(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| !entry.orphan && entry.package != self.package)
    }

    pub fn changes(&self) -> impl Iterator<Item = &PackageId> {
        self.entries
            .iter()
            .filter(|entry| !entry.orphan || self.remove_orphans)
            .map(|entry| &entry.package)
    }
}

/// Sent only to the local window that requested the operation.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub plan: InstallPlanRef,
    pub phase: InstallPlanPhase,
    pub requests: u32,
    pub bytes: WireCounter,
}

/// Signed listing metadata for one non-withdrawn release. The desktop retains
/// the actual download URL and the authoritative release record.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OfficialRelease {
    pub package: PackageId,
    pub name: String,
    pub description: Option<String>,
    pub publisher: String,
    pub tags: Vec<String>,
    pub version: PackageVersion,
    pub prerelease: bool,
}
