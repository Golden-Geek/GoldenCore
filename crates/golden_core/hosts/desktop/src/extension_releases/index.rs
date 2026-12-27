use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_engine::extensions::{
    ContentDigest, ContractResult, DiagnosticCode, GitRepository, HostDescription, Namespace, PackageId,
    PackageManifest, PackageProvenance,
};
use reqwest::Url;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;

use super::{Candidate, MAX_METADATA, ReleaseSession, command_error, invalid, order};

mod catalog;
pub use catalog::OfficialCatalog;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Index {
    format: String,
    sequence: u64,
    published_at: u64,
    expires_at: u64,
    packages: Vec<Registration>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    id: PackageId,
    publisher: String,
    repository: GitRepository,
    #[serde(default)]
    apps: Vec<Namespace>,
    releases: Vec<Release>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    manifest: PackageManifest,
    url: String,
    size: usize,
    sha256: ContentDigest,
    withdrawn: bool,
}

/// A product-signed snapshot. Keep the last accepted envelope in product storage
/// and reverify it against the current product trust policy before reuse.
pub struct OfficialIndex {
    envelope: Vec<u8>,
    digest: ContentDigest,
    sequence: u64,
    published_at: u64,
    expires_at: u64,
    packages: BTreeMap<PackageId, (PackageProvenance, Vec<Candidate>)>,
}

impl OfficialIndex {
    pub(crate) fn listings(&self, host: Option<&HostDescription>) -> Vec<golden_engine::extensions::OfficialRelease> {
        let mut releases = Vec::new();
        for (origin, candidates) in self.packages.values() {
            let PackageProvenance::Official { publisher, .. } = origin else {
                continue;
            };
            for candidate in candidates {
                if host.is_some_and(|host| !candidate.matches_host(host)) {
                    continue;
                }
                let Some(manifest) = candidate.manifest() else { continue };
                releases.push(golden_engine::extensions::OfficialRelease {
                    package: manifest.id.clone(),
                    name: manifest.name.clone(),
                    description: manifest.description.clone(),
                    tags: manifest
                        .presentation
                        .as_ref()
                        .map(|details| details.tags.clone())
                        .unwrap_or_default(),
                    publisher: publisher.clone(),
                    version: manifest.version.clone(),
                    prerelease: candidate.is_prerelease(),
                });
            }
        }
        releases
    }

    /// Verify a seed or cached snapshot with product-provided Ed25519 public keys.
    /// Callers can inspect freshness separately for offline operation.
    pub fn verify(bytes: &[u8], trusted_keys: &[[u8; 32]]) -> ContractResult<Self> {
        if bytes.len() > MAX_METADATA {
            return Err(invalid("Official index exceeds its size limit."));
        }
        let envelope: Envelope =
            serde_json::from_slice(bytes).map_err(|_| invalid("Invalid official index envelope."))?;
        let payload = STANDARD
            .decode(envelope.payload)
            .map_err(|_| invalid("Invalid index encoding."))?;
        let signature = STANDARD
            .decode(envelope.signature)
            .map_err(|_| invalid("Invalid index signature encoding."))?;
        if !trusted_keys.iter().any(|key| {
            UnparsedPublicKey::new(&ED25519, key)
                .verify(&payload, &signature)
                .is_ok()
        }) {
            return Err(command_error(
                DiagnosticCode::Rejected,
                "Official index signature is not trusted.",
            ));
        }
        let index: Index = serde_json::from_slice(&payload).map_err(|_| invalid("Invalid signed release index."))?;
        if index.format != "golden.catalog/1" || index.published_at >= index.expires_at {
            return Err(invalid("Invalid official index format or lifetime."));
        }
        let digest = ContentDigest::hash(&payload);
        let mut packages = BTreeMap::new();
        for package in index.packages {
            if package.publisher.trim().is_empty() || packages.contains_key(&package.id) {
                return Err(invalid("Missing or ambiguous official package ownership."));
            }
            let provenance = PackageProvenance::Official {
                publisher: package.publisher,
                repository: package.repository,
                index: digest,
            };
            let mut candidates = Vec::new();
            let mut versions = BTreeSet::new();
            for release in package.releases {
                if release.manifest.id != package.id || !versions.insert(release.manifest.version.clone()) {
                    return Err(invalid("Conflicting package ID or version in official index."));
                }
                if release.withdrawn {
                    continue;
                }
                candidates.push(Candidate {
                    provenance: provenance.clone(),
                    version: release.manifest.version.clone(),
                    prerelease: !release.manifest.version.version().pre.is_empty(),
                    url: Url::parse(&release.url).map_err(|_| invalid("Invalid official archive URL."))?,
                    size: release.size,
                    digest: Some(release.sha256),
                    id: Some(package.id.clone()),
                    dependencies: None,
                    manifest: Some(Box::new(release.manifest)),
                    apps: package.apps.clone(),
                });
            }
            order(&mut candidates)?;
            packages.insert(package.id, (provenance, candidates));
        }
        Ok(Self {
            envelope: bytes.to_vec(),
            digest,
            sequence: index.sequence,
            published_at: index.published_at,
            expires_at: index.expires_at,
            packages,
        })
    }

    /// The original signed bytes for storing a verified snapshot.
    pub fn envelope(&self) -> &[u8] {
        &self.envelope
    }

    /// Monotonic revision used to compare signed snapshots from this publisher.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Check the sequence floor and reject conflicting contents at one revision.
    fn check_successor(&self, next: &Self) -> ContractResult<()> {
        if next.sequence < self.sequence || (next.sequence == self.sequence && next.digest != self.digest) {
            return Err(command_error(
                DiagnosticCode::Rejected,
                "Official index conflicts with the last verified snapshot.",
            ));
        }
        Ok(())
    }

    /// Check freshness at a UTC Unix timestamp in seconds.
    pub fn is_fresh(&self, now: u64) -> bool {
        (self.published_at..self.expires_at).contains(&now)
    }

    /// Registered origin and all non-withdrawn candidates, newest first. An
    /// empty list still reserves the package ID for its publisher.
    pub fn lookup(&self, id: &PackageId) -> Option<(&PackageProvenance, &[Candidate])> {
        self.packages.get(id).map(|(origin, rows)| (origin, rows.as_slice()))
    }
}

impl ReleaseSession {
    /// Fetch a fresh signed snapshot. Preserve the caller's last good index on any
    /// failure, including rollback or a different payload under the same sequence.
    pub async fn update_index(
        &mut self,
        endpoint: &Url,
        trusted_keys: &[[u8; 32]],
        previous: Option<&OfficialIndex>,
        now: u64,
    ) -> ContractResult<OfficialIndex> {
        let bytes = self
            .transport
            .get(endpoint, MAX_METADATA, "Official release index not found.")
            .await?;
        let next = OfficialIndex::verify(&bytes, trusted_keys)?;
        if !next.is_fresh(now) {
            return Err(command_error(
                DiagnosticCode::Rejected,
                "Official index is outside its publication period.",
            ));
        }
        if let Some(last) = previous {
            last.check_successor(&next)?;
        }
        Ok(next)
    }
}
