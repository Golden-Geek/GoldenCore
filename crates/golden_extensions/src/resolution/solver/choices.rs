use super::*;

enum Bytes<T> {
    Installed(PackageArtifact),
    Release(T),
}

struct Choice<T> {
    version: PackageVersion,
    digest: Option<ContentDigest>,
    bytes: Bytes<T>,
}

pub(super) struct Frame<T> {
    pub id: PackageId,
    pub exhausted: Box<Diagnostic>,
    origin: Option<PackageProvenance>,
    ranges: Vec<VersionRange>,
    dependency_prerelease: bool,
    exact: Option<PackageVersion>,
    fixed: Option<ContentDigest>,
    preferred: Option<ContentDigest>,
    locked_version: Option<PackageVersion>,
    update_from: Option<PackageVersion>,
    remaining: VecDeque<Choice<T>>,
    tried: BTreeSet<ContentDigest>,
    remote: bool,
}

impl<T: Send> Frame<T> {
    pub async fn new(
        problem: &Problem<'_>,
        constraints: &Constraints,
        id: PackageId,
        catalog: &mut impl InstallCatalog<Entry = T>,
    ) -> ContractResult<Self> {
        let input = &problem.input;
        let profile = input.profile;
        let target = (id == problem.target).then_some(input.target);
        let lock = profile.installation_lock.packages.get(&id);
        let origin = constraints.sources[&id].clone();
        let preferred = lock.map(|l| l.digest).or_else(|| profile.enabled.get(&id).copied());
        let installed = problem.installed.get(&id).into_iter().flatten();
        let current = lock.map(|l| l.version.clone()).or_else(|| {
            installed
                .clone()
                .filter(|a| preferred.is_none_or(|digest| digest == a.digest()))
                .map(|a| a.manifest().version.clone())
                .max()
        });
        let repair = matches!(input.target, InstallTarget::Repair { .. });
        let installed_digest = match target {
            Some(InstallTarget::Installed { selection, .. }) => Some(selection.digest),
            _ => None,
        };
        let fixed = if lock.is_some_and(|l| l.pinned) || repair {
            preferred
        } else {
            None
        };
        let update = matches!(target, Some(InstallTarget::Update { .. }));
        let exact = match target {
            Some(
                InstallTarget::Official { version, .. }
                | InstallTarget::Git { version, .. }
                | InstallTarget::Update { version, .. },
            ) => version.clone(),
            Some(InstallTarget::LocalFile {}) => input.local.map(|a| a.manifest().version.clone()),
            Some(InstallTarget::Installed { selection, .. }) => input
                .installed
                .iter()
                .find(|a| a.digest() == selection.digest)
                .map(|a| a.manifest().version.clone()),
            _ => None,
        };
        let latest = matches!(
            target,
            Some(InstallTarget::Official { .. } | InstallTarget::Git { .. } | InstallTarget::Update { .. })
        );
        let mut ranges: Vec<_> = constraints
            .incoming
            .get(&id)
            .into_iter()
            .flatten()
            .map(|r| r.dependency.range.clone())
            .collect();
        let dependency_prerelease = target.is_none() && !ranges.is_empty();
        if let Some(range) = lock.and_then(|l| l.root.as_ref()) {
            ranges.push(range.clone());
        }
        let mut exhausted = if origin.is_none() {
            let mut issue = constraints.conflict(
                problem,
                &id,
                "no approved local mapping, official registration or Git source",
            );
            issue.code = DiagnosticCode::DependencyMissing;
            issue.details.recovery = Some(format!(
                "Supply an HTTPS Git repository for {id} and verify the package ID."
            ));
            issue
        } else {
            let reason = if let Some(digest) = fixed {
                format!("required locked archive {digest} is missing or incompatible")
            } else if let Some(exact) = &exact {
                format!("exact version {exact} is unavailable or incompatible")
            } else if update {
                "no compatible newer release".to_owned()
            } else {
                "no compatible release".to_owned()
            };
            constraints.conflict(problem, &id, &reason)
        };
        if let Some(first) = constraints.incoming.get(&id).and_then(|list| list.first()) {
            exhausted.details.dependency_chain = first.path.clone();
        }
        let mut frame = Self {
            id: id.clone(),
            origin,
            ranges,
            dependency_prerelease,
            exact,
            fixed,
            preferred,
            locked_version: fixed.and(current.clone()),
            update_from: if update { current } else { None },
            exhausted,
            remaining: VecDeque::new(),
            tried: BTreeSet::new(),
            remote: false,
        };
        if matches!(target, Some(InstallTarget::LocalFile {})) {
            let artifact = input.local.expect("checked local root");
            if frame.accepts(&artifact.manifest().version, false, Some(artifact.digest())) {
                frame.push_local(artifact);
            }
            return Ok(frame);
        }
        if frame.origin.is_none() {
            return Ok(frame);
        }
        for artifact in installed {
            let digest = artifact.digest();
            if installed_digest.is_some_and(|selected| selected != digest) {
                continue;
            }
            let version = &artifact.manifest().version;
            // Only reuse bytes that a signed index has actually attested to.
            if matches!(frame.origin, Some(PackageProvenance::Official { .. }))
                && !lock
                    .is_some_and(|l| l.digest == digest && matches!(l.provenance, PackageProvenance::Official { .. }))
                && !catalog.attests(artifact)
            {
                continue;
            }
            if matches!(frame.origin, Some(PackageProvenance::Git { .. }))
                && !profile.repositories.contains_key(&id)
                && !lock.is_some_and(|l| l.digest == digest && matches!(l.provenance, PackageProvenance::Git { .. }))
            {
                continue;
            }
            if frame.accepts(version, false, Some(digest)) {
                frame.push_local(artifact);
            }
        }
        frame.remote = installed_digest.is_none()
            && frame.origin.as_ref().and_then(PackageProvenance::repository).is_some()
            && !(fixed.is_some() && !frame.remaining.is_empty());
        // Ordinary dependencies need no network lookup when installed bytes work.
        // An explicitly requested latest release competes on version first.
        if latest && frame.remote {
            frame.expand(catalog).await?;
        }
        frame.sort(!latest);
        Ok(frame)
    }

    fn accepts(&self, version: &PackageVersion, prerelease: bool, digest: Option<ContentDigest>) -> bool {
        if self.locked_version.as_ref().is_some_and(|locked| locked != version) {
            return false;
        }
        if self.fixed.zip(digest).is_some_and(|(a, b)| a != b) {
            return false;
        }
        if let Some(exact) = &self.exact {
            if exact != version {
                return false;
            }
        } else if (prerelease || !version.version().pre.is_empty()) && (digest.is_none() || digest != self.preferred) {
            // A dependency range matches a SemVer prerelease only when it
            // explicitly names that release series. A latest root request
            // or a stable version flagged as prerelease still needs an exact selection.
            if !self.dependency_prerelease || version.version().pre.is_empty() {
                return false;
            }
        }
        self.ranges.iter().all(|range| range.matches(version))
            && self
                .update_from
                .as_ref()
                .is_none_or(|old| version.version().cmp_precedence(old.version()).is_gt())
    }

    fn push_local(&mut self, artifact: &PackageArtifact) {
        self.remaining.push_back(Choice {
            version: artifact.manifest().version.clone(),
            digest: Some(artifact.digest()),
            bytes: Bytes::Installed(artifact.clone()),
        });
    }

    fn sort(&mut self, prefer_current: bool) {
        let current = |c: &Choice<T>| prefer_current && c.digest.is_some() && c.digest == self.preferred;
        // A newly published build of the requested version must be inspected
        // even when different bytes of that version were previously approved.
        let published = |c: &Choice<T>| !prefer_current && matches!(c.bytes, Bytes::Release(_));
        self.remaining.make_contiguous().sort_by(|a, b| {
            current(b)
                .cmp(&current(a))
                .then_with(|| b.version.cmp(&a.version))
                .then_with(|| published(b).cmp(&published(a)))
                .then_with(|| a.digest.cmp(&b.digest))
        });
    }

    async fn expand(&mut self, catalog: &mut impl InstallCatalog<Entry = T>) -> ContractResult<()> {
        self.remote = false;
        let origin = self.origin.as_ref().expect("remote origin");
        let releases = catalog.list(&self.id, origin).await?;
        for offer in releases {
            if self.accepts(&offer.version, offer.prerelease, offer.digest) {
                self.remaining.push_back(Choice {
                    version: offer.version,
                    digest: offer.digest,
                    bytes: Bytes::Release(offer.entry),
                });
            }
        }
        Ok(())
    }

    pub async fn next(
        &mut self,
        problem: &Problem<'_>,
        catalog: &mut impl InstallCatalog<Entry = T>,
        evaluations: &mut usize,
    ) -> ContractResult<Option<Selection>> {
        loop {
            catalog.check_cancelled()?;
            if self.remaining.is_empty() && self.remote {
                self.expand(catalog).await?;
                self.sort(true);
            }
            let Some(choice) = self.remaining.pop_front() else {
                return Ok(None);
            };
            if choice.digest.is_some_and(|d| self.tried.contains(&d)) {
                continue;
            }
            if *evaluations >= problem.input.limits.evaluations {
                return Err(bound("candidate evaluation", problem.input.limits.evaluations));
            }
            *evaluations += 1;
            let artifact = match choice.bytes {
                Bytes::Installed(artifact) => artifact,
                Bytes::Release(entry) => catalog.inspect(&self.id, entry).await?,
            };
            let digest = artifact.digest();
            if artifact.manifest().id != self.id
                || artifact.manifest().version != choice.version
                || choice.digest.is_some_and(|d| d != digest)
                || self.fixed.is_some_and(|d| d != digest)
            {
                return Err(error(
                    DiagnosticCode::InvalidPayload,
                    format!(
                        "Archive for {} differs from its advertised identity, version or locked digest.",
                        self.id
                    ),
                ));
            }
            if !self.tried.insert(digest) {
                continue;
            }
            let mut source = self.origin.clone().expect("selected source");
            if let Some(locked) = problem.input.profile.installation_lock.packages.get(&self.id)
                && locked.digest == digest
                && locked.provenance.repository() == source.repository()
            {
                source = locked.provenance.clone();
            }
            return Ok(Some(Selection { artifact, source }));
        }
    }
}
