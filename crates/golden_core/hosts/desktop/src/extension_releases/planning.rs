use std::collections::BTreeSet;

use golden_engine::extensions::{
    ContractResult, DiagnosticCode, GitRepository, HostDescription, InstallCatalog, InstallInput, InstallOffer,
    InstallSolution, PackageArtifact, PackageId, PackageProfile, PackageProvenance, PackageVersion, solve_install,
};

use super::{Candidate, OfficialIndex, ReleaseSession, command_error};

impl ReleaseSession {
    /// Resolve a complete proposed installation without staging any archive.
    /// The caller retains the original profile for the publication fence.
    pub async fn solve(
        &mut self,
        input: InstallInput<'_>,
        index: Option<&OfficialIndex>,
    ) -> ContractResult<InstallSolution> {
        for artifact in input.installed {
            self.remember(artifact.clone());
        }
        let mut catalog = Catalog {
            session: self,
            index,
            profile: input.profile,
            host: input.host,
        };
        solve_install(input, &mut catalog).await
    }
}

struct Catalog<'a> {
    session: &'a mut ReleaseSession,
    index: Option<&'a OfficialIndex>,
    profile: &'a PackageProfile,
    host: &'a HostDescription,
}

impl InstallCatalog for Catalog<'_> {
    type Entry = Candidate;

    fn official(&self, id: &PackageId) -> Option<&PackageProvenance> {
        self.index?.lookup(id).map(|(origin, _)| origin)
    }

    fn supplied_source(&self, id: &PackageId) -> Option<&GitRepository> {
        self.session.sources.get(id)
    }

    fn attests(&self, artifact: &PackageArtifact) -> bool {
        self.index
            .and_then(|index| index.lookup(&artifact.manifest().id))
            .is_some_and(|(_, releases)| {
                releases
                    .iter()
                    .any(|entry| entry.matches_host(self.host) && entry.verify(artifact, None).is_ok())
            })
    }

    fn check_cancelled(&self) -> ContractResult<()> {
        self.session.transport.check()
    }

    async fn identify(&mut self, url: &GitRepository, exact: Option<&PackageVersion>) -> ContractResult<PackageId> {
        if self.session.transport.offline() && !self.session.catalogs.contains_key(url) {
            let lock = &self.profile.installation_lock;
            let ids: BTreeSet<_> = lock
                .packages
                .iter()
                .filter(|(_, package)| package.provenance.repository() == Some(url))
                .map(|(id, _)| id)
                .chain(lock.source_pins.iter().filter(|(_, pin)| *pin == url).map(|(id, _)| id))
                .chain(
                    self.profile
                        .repositories
                        .iter()
                        .filter(|(_, origin)| origin.as_str() == url.as_str())
                        .map(|(id, _)| id),
                )
                .collect();
            if ids.len() == 1 {
                return Ok((*ids.first().unwrap()).clone());
            }
            return Err(command_error(
                DiagnosticCode::DependencyMissing,
                format!("Offline, missing an unambiguous package mapping for {url}."),
            ));
        }
        let release = self
            .session
            .enumerate(url)
            .await?
            .into_iter()
            .find(|candidate| {
                exact.map_or_else(|| !candidate.is_prerelease(), |version| version == candidate.version())
            })
            .ok_or_else(|| {
                command_error(
                    DiagnosticCode::DependencyMissing,
                    format!("No matching release at {url}."),
                )
            })?;
        if let Some(id) = release.package() {
            return Ok(id.clone());
        }
        // GitHub tags carry no package ID. Inspect the first qualifying archive
        // once and require every alternative to identify the same package.
        Ok(self.session.fetch(&release, None).await?.manifest().id.clone())
    }

    async fn list(
        &mut self,
        id: &PackageId,
        source: &PackageProvenance,
    ) -> ContractResult<Vec<InstallOffer<Candidate>>> {
        let releases = match source {
            PackageProvenance::Official { .. } => self
                .index
                .and_then(|index| index.lookup(id))
                .map_or_else(Vec::new, |(_, rows)| {
                    rows.iter().filter(|row| row.matches_host(self.host)).cloned().collect()
                }),
            PackageProvenance::Git { url } => {
                if self.session.transport.offline() && !self.session.catalogs.contains_key(url) {
                    return Ok(Vec::new());
                }
                self.session.enumerate(url).await?
            }
            PackageProvenance::LocalFile {} => Vec::new(),
        };
        Ok(releases
            .into_iter()
            .map(|candidate| InstallOffer {
                version: candidate.version().clone(),
                prerelease: candidate.is_prerelease(),
                digest: candidate.digest(),
                entry: candidate,
            })
            .collect())
    }

    async fn inspect(&mut self, id: &PackageId, entry: Candidate) -> ContractResult<PackageArtifact> {
        self.session.fetch(&entry, Some(id)).await
    }
}
