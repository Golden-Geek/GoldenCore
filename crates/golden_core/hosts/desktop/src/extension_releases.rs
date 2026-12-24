//! Read-only release discovery and prebuilt archive inspection for desktop hosts.
//! A session belongs to one plan. It never writes to the installed package store.
use std::collections::BTreeMap;

use golden_engine::extensions::{
    ArchiveLimits, ContentDigest, ContractResult, Diagnostic, DiagnosticCode, GitRepository, HostDescription,
    PackageArtifact, PackageDependency, PackageId, PackageManifest, PackageProvenance, PackageRevision, PackageVersion,
};
use reqwest::Url;
use tokio::sync::watch;

use crate::extension_manager::command_error;

mod git;
mod index;
mod planning;
mod transport;

pub use index::OfficialIndex;
pub use transport::{DownloadLimits, DownloadProgress};

#[cfg(test)]
#[path = "tests/extension_repository.rs"]
mod repository_tests;

const MAX_METADATA: usize = 2 * 1024 * 1024;

fn invalid(message: impl Into<String>) -> Box<Diagnostic> {
    command_error(DiagnosticCode::InvalidPayload, message)
}

/// A release advertised by a repository or a verified product index.
/// Fields are immutable so the caller cannot change an approved origin or checksum.
#[derive(Clone, Debug)]
pub struct Candidate {
    provenance: PackageProvenance,
    version: PackageVersion,
    prerelease: bool,
    url: Url,
    size: usize,
    digest: Option<ContentDigest>,
    id: Option<PackageId>,
    dependencies: Option<Vec<PackageDependency>>,
    manifest: Option<Box<PackageManifest>>,
}

impl Candidate {
    /// Advertised release version, including any prerelease suffix.
    pub fn version(&self) -> &PackageVersion {
        &self.version
    }

    /// The publishing source, distinct from the artifact's CDN.
    pub fn provenance(&self) -> &PackageProvenance {
        &self.provenance
    }

    /// Some repository hosts supply only a tag and asset until download.
    pub fn digest(&self) -> Option<ContentDigest> {
        self.digest
    }

    /// Advertised package ID. A GitHub tag alone does not establish one.
    pub fn package(&self) -> Option<&PackageId> {
        self.id.as_ref()
    }

    /// Declared edges, if available before inspection.
    pub fn dependencies(&self) -> Option<&[PackageDependency]> {
        self.dependencies
            .as_deref()
            .or_else(|| self.manifest().map(|manifest| manifest.dependencies.as_slice()))
    }

    /// Whether this release needs explicit opt-in.
    pub fn is_prerelease(&self) -> bool {
        self.prerelease || !self.version.version().pre.is_empty()
    }

    /// Advertised manifest, when the publisher has supplied a signed catalog.
    pub fn manifest(&self) -> Option<&PackageManifest> {
        self.manifest.as_deref()
    }

    fn verify(&self, artifact: &PackageArtifact, expected: Option<&PackageId>) -> ContractResult<()> {
        let manifest = artifact.manifest();
        if self.size != artifact.archive_bytes().len() {
            return Err(invalid("Release archive size changed."));
        }
        if self.digest.is_some_and(|digest| digest != artifact.digest()) {
            return Err(invalid("Release archive SHA-256 digest mismatch."));
        }
        if self.id.iter().chain(expected).any(|id| id != &manifest.id) {
            return Err(invalid("Release archive package ID mismatch."));
        }
        if self.version != manifest.version {
            return Err(invalid("Release archive version mismatch."));
        }
        if self
            .dependencies
            .as_ref()
            .is_some_and(|deps| *deps != manifest.dependencies)
        {
            return Err(invalid("Release archive dependencies differ from the index."));
        }
        if self.manifest().is_some_and(|value| value != manifest) {
            return Err(invalid("Release archive manifest differs from the signed index."));
        }
        Ok(())
    }
}

fn order(candidates: &mut [Candidate]) -> ContractResult<()> {
    for candidate in candidates.iter() {
        transport::endpoint(&candidate.url)?;
        if candidate.size == 0 || candidate.size > ArchiveLimits::MAXIMUM.max_archive_bytes as usize {
            return Err(invalid("Invalid release archive size."));
        }
    }
    candidates.sort_by(|a, b| b.version.cmp(&a.version));
    if candidates.windows(2).any(|pair| pair[0].version == pair[1].version) {
        return Err(command_error(
            DiagnosticCode::Conflict,
            "Multiple archives claim the same release version.",
        ));
    }
    Ok(())
}

/// One bounded acquisition operation. Exclusive access serializes downloads and
/// shares inspected archives across all incoming edges, including backtracking.
pub struct ReleaseSession {
    transport: transport::Transport,
    catalogs: BTreeMap<GitRepository, Vec<Candidate>>,
    artifacts: BTreeMap<ContentDigest, PackageArtifact>,
    observed: BTreeMap<Url, ContentDigest>,
}

impl ReleaseSession {
    pub(crate) fn observe(
        &mut self,
        observer: impl Fn(golden_engine::extensions::InstallPlanPhase, DownloadProgress) + Send + Sync + 'static,
    ) {
        self.transport.observer = Some(Box::new(observer));
    }

    /// Create an isolated cache with its own cancellation and progress channels.
    pub fn new(limits: DownloadLimits) -> ContractResult<Self> {
        Ok(Self {
            transport: transport::Transport::new(limits)?,
            catalogs: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            observed: BTreeMap::new(),
        })
    }

    /// Obtain the latest aggregate counts, including interrupted requests.
    pub fn progress(&self) -> watch::Receiver<DownloadProgress> {
        self.transport.progress.subscribe()
    }

    /// Send true with send_replace to interrupt an outstanding request or prevent the next one.
    pub fn cancellation(&self) -> watch::Sender<bool> {
        self.transport.cancel.clone()
    }

    /// Reuse an already inspected local artifact by digest. This grants no permissions.
    pub fn remember(&mut self, artifact: PackageArtifact) {
        self.artifacts.insert(artifact.digest(), artifact);
    }

    /// Inspect a selected archive and verify all supplied claims, even on cache hits.
    /// No guest runtime or install transaction is started here.
    pub async fn fetch(
        &mut self,
        candidate: &Candidate,
        expected: Option<&PackageId>,
    ) -> ContractResult<PackageArtifact> {
        self.transport.check()?;
        let known = candidate.digest.or_else(|| self.observed.get(&candidate.url).copied());
        if let Some(artifact) = known.and_then(|digest| self.artifacts.get(&digest)) {
            self.transport
                .report(golden_engine::extensions::InstallPlanPhase::Verifying);
            candidate.verify(artifact, expected)?;
            return Ok(artifact.clone());
        }
        let bytes = self
            .transport
            .get(
                &candidate.url,
                candidate.size,
                "Missing prebuilt .golden-extension archive.",
            )
            .await?;
        self.transport
            .report(golden_engine::extensions::InstallPlanPhase::Verifying);
        if bytes.len() != candidate.size {
            return Err(invalid("Release archive size changed."));
        }
        if candidate
            .digest
            .is_some_and(|digest| digest != ContentDigest::hash(&bytes))
        {
            return Err(invalid("Release archive SHA-256 digest mismatch."));
        }
        let artifact = PackageArtifact::open(bytes, ArchiveLimits::MAXIMUM)?;
        candidate.verify(&artifact, expected)?;
        self.transport.check()?;
        self.observed.insert(candidate.url.clone(), artifact.digest());
        self.remember(artifact.clone());
        Ok(artifact)
    }

    // Single-root manager entry point. Global planning consumes the same list and fetch operations.
    pub(crate) async fn compatible(
        &mut self,
        repository: &GitRepository,
        requested: Option<&PackageVersion>,
        expected: Option<&PackageId>,
        host: &HostDescription,
        active: &BTreeMap<PackageId, PackageRevision>,
    ) -> ContractResult<PackageArtifact> {
        let mut identity = expected.cloned();
        let mut blocked = None;
        for release in self.enumerate(repository).await? {
            if requested.map_or_else(|| release.is_prerelease(), |version| version != release.version()) {
                continue;
            }
            let artifact = self.fetch(&release, identity.as_ref()).await?;
            identity.get_or_insert_with(|| artifact.manifest().id.clone());
            let report = artifact.offline_compatibility(host, active)?;
            if report.compatible {
                return Ok(artifact);
            }
            if blocked.is_none() {
                blocked = report
                    .diagnostics
                    .into_iter()
                    .find(|row| row.blocking)
                    .map(|row| Box::new(row.diagnostic));
            }
        }
        Err(blocked.unwrap_or_else(|| {
            command_error(
                DiagnosticCode::Unavailable,
                "No matching release with a prebuilt .golden-extension archive was found.",
            )
        }))
    }
}
