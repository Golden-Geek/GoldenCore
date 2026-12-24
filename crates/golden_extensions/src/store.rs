use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    ArchiveLimits, ContentDigest, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, GrantSet,
    HostDescription, HostPlatform, InstallationLock, PackageArtifact, PackageId, PackageSelection, PackageVersion,
    PermissionScope,
    canonical::canonical_serialized,
    compatibility::issue,
    native_helper::{NativeHelperLaunch, NativeHelperTrust},
    package::decode_document,
};

const PROFILE_BYTES: usize = 4 * 1024 * 1024;
const PROFILE_VERSION: u32 = 1;

mod installation;
pub use installation::{ApprovedInstallation, InstallationSnapshot};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Profile {
    format: u32,
    #[serde(default)]
    installed: BTreeMap<PackageId, BTreeSet<ContentDigest>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    repositories: BTreeMap<PackageId, String>,
    #[serde(default, skip_serializing_if = "InstallationLock::is_empty")]
    installation_lock: InstallationLock,
    confirmed: BTreeMap<PackageId, ContentDigest>,
    grants: GrantSet,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<SelectionJournal>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    garbage: BTreeSet<ContentDigest>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SelectionJournal {
    enabled: BTreeMap<PackageId, ContentDigest>,
    disable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installation: Option<Box<PackageProfile>>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            format: PROFILE_VERSION,
            installed: BTreeMap::new(),
            repositories: BTreeMap::new(),
            installation_lock: InstallationLock::default(),
            confirmed: BTreeMap::new(),
            grants: GrantSet::default(),
            pending: None,
            garbage: BTreeSet::new(),
        }
    }
}

impl Profile {
    fn recover(&mut self) {
        if let Some(journal) = self.pending.take()
            && journal.disable
        {
            // Only confirmed revisions can survive a disable. Never promote
            // an unconfirmed revision during crash recovery.
            self.confirmed
                .retain(|id, digest| journal.enabled.get(id) == Some(digest));
        }
    }
}

/// One profile read taken under the store's writer lock.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageProfile {
    pub installed: BTreeMap<PackageId, BTreeSet<ContentDigest>>,
    pub repositories: BTreeMap<PackageId, String>,
    pub installation_lock: InstallationLock,
    pub enabled: BTreeMap<PackageId, ContentDigest>,
    pub grants: GrantSet,
}

/// The immutable archive cache and last confirmed selection for a local profile.
/// Store operations never activate a package or extract an archive.
pub struct PackageStore {
    root: PathBuf,
    content: PathBuf,
    limits: ArchiveLimits,
}

/// A serialized profile writer reserved across an extension publication fence.
/// Only the owning host advances the journal after the actor confirms cutover.
pub struct PackagePublication<'a> {
    store: &'a PackageStore,
    _lock: File,
    profile: Profile,
    stamp: ContentDigest,
    created: Vec<PathBuf>,
}

impl PackageStore {
    pub fn open(root: impl AsRef<Path>, limits: ArchiveLimits) -> ContractResult<Self> {
        limits.check()?;
        fs::create_dir_all(root.as_ref()).map_err(store_io)?;
        let root = root.as_ref().canonicalize().map_err(store_io)?;
        let content = root.join("content");
        fs::create_dir_all(&content).map_err(store_io)?;
        let resolved = content.canonicalize().map_err(store_io)?;
        if resolved != content {
            return Err(store_error(
                DiagnosticCode::Rejected,
                "package content directory must stay in the local profile",
            ));
        }
        Ok(Self { root, content, limits })
    }

    /// Validates a private snapshot and records its immutable content as installed.
    pub fn stage(&self, bytes: Vec<u8>) -> ContractResult<PackageArtifact> {
        let artifact = PackageArtifact::open(bytes, self.limits)?;
        self.stage_artifact(artifact, None)
    }

    /// Records a checked repository archive and its source in one profile write.
    pub fn stage_repository(
        &self,
        bytes: Vec<u8>,
        repository: &str,
        version: &PackageVersion,
        update: Option<&PackageId>,
    ) -> ContractResult<PackageArtifact> {
        let artifact = PackageArtifact::open(bytes, self.limits)?;
        let manifest = artifact.manifest();
        if &manifest.version != version || update.is_some_and(|package| &manifest.id != package) {
            return Err(store_error(
                DiagnosticCode::Rejected,
                "the release does not match the archive's package or version",
            ));
        }
        self.stage_artifact(artifact, Some((repository, update.is_some())))
    }

    fn stage_artifact(
        &self,
        artifact: PackageArtifact,
        repository: Option<(&str, bool)>,
    ) -> ContractResult<PackageArtifact> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        let package = &artifact.manifest().id;
        let mut source_changed = false;
        if let Some((source, update)) = repository {
            let previous = profile.repositories.get(package);
            if previous.is_some_and(|previous| previous != source) || (update && previous.is_none()) {
                return Err(store_error(
                    DiagnosticCode::Conflict,
                    "the package has a different repository source",
                ));
            }
            if let Some(revisions) = profile.installed.get(package) {
                for digest in revisions {
                    let installed = self.open_content(package, *digest)?;
                    let precedence = artifact
                        .manifest()
                        .version
                        .version()
                        .cmp_precedence(installed.manifest().version.version());
                    if precedence.is_lt() || (update && precedence.is_eq()) {
                        return Err(store_error(
                            DiagnosticCode::Conflict,
                            "this release is no longer newer than the installed package",
                        ));
                    }
                }
            }
            source_changed = previous.is_none();
            if source_changed {
                profile.repositories.insert(package.clone(), source.to_owned());
            }
        }
        self.store_archive(&artifact)?;
        let installed = profile
            .installed
            .entry(package.clone())
            .or_default()
            .insert(artifact.digest());
        if profile.garbage.remove(&artifact.digest()) || installed || source_changed {
            self.write_profile(&profile)?;
        }
        Ok(artifact)
    }

    fn store_archive(&self, artifact: &PackageArtifact) -> ContractResult<bool> {
        let path = self.content_path(artifact.digest());
        match read_regular(&path) {
            Ok(file) => {
                let existing = PackageArtifact::read(file, self.limits)?;
                if existing.archive_bytes() != artifact.archive_bytes() {
                    return Err(store_error(
                        DiagnosticCode::Conflict,
                        "stored content differs from its address",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                write_atomic(&path, artifact.archive_bytes(), false).map_err(store_io)?;
                return Ok(true);
            }
            Err(error) => return Err(store_io(error)),
        }
        Ok(false)
    }

    /// Removes a durably disabled package after the host verifies worker retirement.
    /// Failed file collection leaves a durable digest reservation for the next retry.
    pub fn remove_disabled(&self, package: &PackageId) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        if profile.confirmed.contains_key(package)
            || profile
                .pending
                .as_ref()
                .is_some_and(|journal| journal.enabled.contains_key(package))
        {
            return Err(store_error(
                DiagnosticCode::Conflict,
                "confirm the package is disabled before removing it",
            ));
        }
        if let Some(revisions) = profile.installed.remove(package) {
            if profile
                .installation_lock
                .packages
                .values()
                .any(|p| p.dependencies.iter().any(|edge| edge.id == *package && !edge.optional))
            {
                return Err(store_error(
                    DiagnosticCode::Conflict,
                    "Review the dependent packages before removal.",
                ));
            }
            profile.installation_lock.packages.remove(package);
            for entry in profile.installation_lock.packages.values_mut() {
                entry.dependencies.retain(|edge| edge.id != *package);
            }
            profile.repositories.remove(package);
            profile.grants.remove_package(package);
            profile.garbage.extend(revisions);
            self.write_profile(&profile)?;
        }
        self.collect_locked(&mut profile)
    }

    /// Collect unreferenced archives only after the runtime has retired their workers.
    pub fn collect_retired_archives(&self) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        self.collect_locked(&mut profile)
    }

    fn collect_locked(&self, profile: &mut Profile) -> ContractResult<()> {
        if profile.garbage.is_empty() || profile.pending.is_some() {
            return Ok(());
        }
        if self.content.canonicalize().map_err(store_io)? != self.content {
            return Err(store_error(
                DiagnosticCode::Rejected,
                "package content directory must stay in the local profile",
            ));
        }
        for digest in &profile.garbage {
            let referenced = profile.installed.values().any(|revisions| revisions.contains(digest))
                || profile.confirmed.values().any(|confirmed| confirmed == digest)
                || profile
                    .pending
                    .as_ref()
                    .is_some_and(|journal| journal.enabled.values().any(|selected| selected == digest));
            if !referenced {
                match fs::remove_file(self.content_path(*digest)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(store_io(error)),
                }
            }
        }
        profile.garbage.clear();
        self.write_profile(profile)
    }

    pub fn profile(&self) -> ContractResult<PackageProfile> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        profile.recover();
        Ok(PackageProfile {
            installed: profile.installed,
            repositories: profile.repositories,
            installation_lock: profile.installation_lock,
            enabled: profile.confirmed,
            grants: profile.grants,
        })
    }

    /// Validates the actor candidate's baseline and fences concurrent profile writers.
    pub fn publication(&self, expected: &PackageProfile) -> ContractResult<PackagePublication<'_>> {
        let lock = self.lock()?;
        let mut profile = self.read_profile()?;
        let stamp = profile.stamp()?;
        profile.recover();
        check_publication_base(&profile, expected)?;
        Ok(PackagePublication {
            store: self,
            _lock: lock,
            profile,
            stamp,
            created: Vec::new(),
        })
    }

    /// Retries confirmation of the journal left by an already-published candidate.
    pub fn retry_publication(
        &self,
        expected: &PackageProfile,
        enabled: &BTreeMap<PackageId, ContentDigest>,
    ) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        if profile.pending.is_none()
            && &profile.confirmed == enabled
            && profile.grants == expected.grants
            && profile.installation_lock == expected.installation_lock
        {
            return Ok(());
        }
        check_publication_base(&profile, expected)?;
        let journal = profile
            .pending
            .take()
            .filter(|journal| journal.installation.is_none() && &journal.enabled == enabled)
            .ok_or_else(|| store_error(DiagnosticCode::Conflict, "the pending extension selection changed"))?;
        self.check_selections(&profile, &journal.enabled)?;
        profile.confirmed = journal.enabled;
        self.write_profile(&profile)
    }

    /// Confirms a graph that the host has published, using the enablement and
    /// approvals observed before preparation as its compare-and-swap boundary.
    pub fn confirm_enabled(
        &self,
        expected: &PackageProfile,
        enabled: BTreeMap<PackageId, ContentDigest>,
    ) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        profile.recover();
        check_publication_base(&profile, expected)?;
        self.check_selections(&profile, &enabled)?;
        profile.confirmed = enabled;
        self.write_profile(&profile)
    }

    fn check_selections(&self, profile: &Profile, enabled: &BTreeMap<PackageId, ContentDigest>) -> ContractResult<()> {
        for (package, digest) in enabled {
            if profile.confirmed.get(package) != Some(digest) {
                check_installed(profile, package, *digest)?;
                self.open_content(package, *digest)?;
            }
        }
        Ok(())
    }

    /// Reopens only the profile's last confirmed immutable revision.
    pub fn confirmed(&self, package: &PackageId) -> ContractResult<Option<PackageArtifact>> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        profile.recover();
        profile
            .confirmed
            .get(package)
            .map(|digest| self.open_content(package, *digest))
            .transpose()
    }

    /// Reopens one exact staged revision without changing the confirmed selection.
    pub fn staged(&self, package: &PackageId, digest: ContentDigest) -> ContractResult<PackageArtifact> {
        let _lock = self.lock()?;
        check_installed(&self.read_profile()?, package, digest)?;
        self.open_content(package, digest)
    }

    pub fn grants(&self) -> ContractResult<GrantSet> {
        let _lock = self.lock()?;
        Ok(self.read_profile()?.grants)
    }

    /// Durably removes approval for the exact revision without opening its archive.
    pub fn revoke_grant(&self, selection: &PackageSelection, permission: &PermissionScope) -> ContractResult<GrantSet> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        let pending = profile
            .pending
            .as_mut()
            .and_then(|journal| journal.installation.as_mut())
            .is_some_and(|next| next.grants.revoke(selection, permission));
        if profile.grants.revoke(selection, permission) || pending {
            self.write_profile(&profile)?;
        }
        Ok(profile.grants)
    }

    /// Records explicit approval or revocation for an already staged archive.
    pub fn set_grant(
        &self,
        artifact: &PackageArtifact,
        permission: &PermissionScope,
        approved: bool,
    ) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        if approved {
            check_installed(&profile, &artifact.manifest().id, artifact.digest())?;
            self.open_content(&artifact.manifest().id, artifact.digest())?;
        }
        profile.grants.set(artifact, permission, approved)?;
        self.write_profile(&profile)
    }

    /// Persists an explicit batch of approvals for a staged, inactive revision.
    pub fn approve_staged(
        &self,
        selection: &PackageSelection,
        permissions: &BTreeSet<PermissionScope>,
    ) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        if profile.confirmed.get(&selection.package) == Some(&selection.digest) {
            return Err(store_error(
                DiagnosticCode::Conflict,
                "disable this revision before granting additional access",
            ));
        }
        check_installed(&profile, &selection.package, selection.digest)?;
        let artifact = self.open_content(&selection.package, selection.digest)?;
        for permission in permissions {
            profile.grants.set(&artifact, permission, true)?;
        }
        self.write_profile(&profile)
    }

    /// Reviews the executable and private files from a verified installed archive.
    pub fn review_native_helper(
        &self,
        selection: &PackageSelection,
        platform: &HostPlatform,
    ) -> ContractResult<NativeHelperTrust> {
        let artifact = self.staged(&selection.package, selection.digest)?;
        NativeHelperTrust::review(&artifact, platform)
    }

    /// Persists separate OS-level trust after reopening the exact reviewed archive.
    pub fn approve_native_helper(&self, reviewed: &NativeHelperTrust, platform: &HostPlatform) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        let selection = &reviewed.selection;
        if profile.confirmed.get(&selection.package) == Some(&selection.digest) {
            return Err(store_error(
                DiagnosticCode::Conflict,
                "disable this revision before granting native helper trust",
            ));
        }
        check_installed(&profile, &selection.package, selection.digest)?;
        let artifact = self.open_content(&selection.package, selection.digest)?;
        let current = NativeHelperTrust::review(&artifact, platform)?;
        if current != *reviewed {
            return Err(store_error(
                DiagnosticCode::StaleGeneration,
                "native executable, dependencies or privileges changed. Review the revision again",
            ));
        }
        profile.grants.set_native(current);
        self.write_profile(&profile)
    }

    /// Confirms a staged revision with compare-and-swap semantics. A host should
    /// call this only after live preparation and publication have succeeded.
    pub fn confirm(
        &self,
        artifact: &PackageArtifact,
        expected: Option<ContentDigest>,
        host: &HostDescription,
    ) -> ContractResult<()> {
        let _lock = self.lock()?;
        let mut profile = self.read_profile()?;
        let manifest = artifact.manifest();
        profile.recover();
        let current = profile.confirmed.get(&manifest.id).copied();
        if current != expected {
            let mut diagnostic = issue(
                manifest,
                DiagnosticCode::Conflict,
                "/confirmed",
                "confirmed revision changed while the candidate was staged",
            );
            diagnostic.phase = DiagnosticPhase::Publish;
            diagnostic.details.expected = expected.map(|digest| digest.to_string());
            diagnostic.details.actual = current.map(|digest| digest.to_string());
            return Err(Box::new(diagnostic));
        }
        check_installed(&profile, &manifest.id, artifact.digest())?;
        let staged = self.open_content(&manifest.id, artifact.digest())?;
        let mut dependencies = BTreeMap::new();
        for requirement in &manifest.dependencies {
            if let Some(digest) = profile.confirmed.get(&requirement.id) {
                let confirmed = self.open_content(&requirement.id, *digest)?;
                dependencies.insert(requirement.id.clone(), confirmed.revision());
            }
        }
        let report = staged.compatibility(host, &dependencies, &profile.grants)?;
        if let Some(failure) = report.diagnostics.into_iter().find(|issue| issue.blocking) {
            return Err(Box::new(failure.diagnostic));
        }
        profile.confirmed.insert(manifest.id.clone(), staged.digest());
        self.write_profile(&profile)
    }

    fn content_path(&self, digest: ContentDigest) -> PathBuf {
        self.content.join(format!("{digest}.golden-extension"))
    }

    fn open_content(&self, package: &PackageId, digest: ContentDigest) -> ContractResult<PackageArtifact> {
        let file = read_regular(&self.content_path(digest)).map_err(store_io)?;
        let artifact = PackageArtifact::read(file, self.limits)?;
        if artifact.digest() != digest || &artifact.manifest().id != package {
            return Err(store_error(
                DiagnosticCode::Conflict,
                "stored archive does not match the recorded package and digest",
            ));
        }
        Ok(artifact)
    }

    fn lock(&self) -> ContractResult<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("profile.lock"))
            .map_err(store_io)?;
        file.lock().map_err(store_io)?;
        Ok(file)
    }

    fn read_profile(&self) -> ContractResult<Profile> {
        let file = match read_regular(&self.root.join("profile.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Profile::default()),
            Err(error) => return Err(store_io(error)),
        };
        let mut bytes = Vec::new();
        file.take(PROFILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(store_io)?;
        self.check_profile_size(bytes.len())?;
        let mut profile: Profile = decode_document(&bytes, "/profile")?;
        if profile.format != PROFILE_VERSION {
            return Err(store_error(
                DiagnosticCode::Unsupported,
                "unsupported local profile state version",
            ));
        }
        profile.installation_lock.check()?;
        for (package, digest) in &profile.confirmed {
            profile.installed.entry(package.clone()).or_default().insert(*digest);
        }
        Ok(profile)
    }

    fn write_profile(&self, profile: &Profile) -> ContractResult<()> {
        profile.installation_lock.check()?;
        let bytes = canonical_serialized(profile)?;
        self.check_profile_size(bytes.len())?;
        // Keep the written profile within the same depth and value limits as reopen.
        let _: Profile = decode_document(&bytes, "/profile")?;
        write_atomic(&self.root.join("profile.json"), &bytes, true).map_err(store_io)
    }

    fn check_profile_size(&self, length: usize) -> ContractResult<()> {
        if length > PROFILE_BYTES {
            return Err(store_error(
                DiagnosticCode::Rejected,
                "local profile state exceeds its byte limit",
            ));
        }
        Ok(())
    }
}

impl PackagePublication<'_> {
    /// Admits only the exact approved variant. Keep the publication lock through
    /// preparation of the owned child so revocation cannot race the launch.
    pub fn admit_native_helper(
        &self,
        selection: &PackageSelection,
        platform: &HostPlatform,
    ) -> ContractResult<NativeHelperLaunch<'_>> {
        check_installed(&self.profile, &selection.package, selection.digest)?;
        let artifact = self.store.open_content(&selection.package, selection.digest)?;
        let trust = NativeHelperTrust::review(&artifact, platform)?;
        let target = self.profile.grants.native_target(&trust).ok_or_else(|| {
            store_error(
                DiagnosticCode::PermissionDenied,
                "this native helper requires separate local trust",
            )
        })?;
        Ok(NativeHelperLaunch {
            target,
            artifact,
            profile_root: &self.store.root,
        })
    }

    /// Journals the proposed selection before cutover. A disable record is
    /// recovered fail-closed if the host exits before it can abort or confirm.
    pub fn record(&mut self, enabled: BTreeMap<PackageId, ContentDigest>, disable: bool) -> ContractResult<()> {
        if enabled == self.profile.confirmed {
            return Ok(());
        }
        if disable
            && enabled
                .iter()
                .any(|(id, digest)| self.profile.confirmed.get(id) != Some(digest))
        {
            return Err(store_error(
                DiagnosticCode::InvalidPackage,
                "a disable journal may only remove a confirmed selection",
            ));
        }
        self.store.check_selections(&self.profile, &enabled)?;
        self.profile.pending = Some(SelectionJournal {
            enabled,
            disable,
            installation: None,
        });
        if let Err(mut error) = self.store.write_profile(&self.profile) {
            self.profile.pending = None;
            if self.store.write_profile(&self.profile).is_err() {
                error.details.recovery =
                    Some("Repair the profile storage before attempting another publication.".into());
            }
            return Err(error);
        }
        Ok(())
    }

    /// Confirms a journal after the new selection is authoritative in memory.
    pub fn confirm(mut self) -> ContractResult<()> {
        if let Some(journal) = self.profile.pending.take() {
            if let Some(next) = journal.installation {
                self.profile.apply_installation(*next);
            } else {
                self.profile.confirmed = journal.enabled;
            }
            self.store.write_profile(&self.profile)?;
        }
        Ok(())
    }

    /// Rolls back the journal after a pre-cutover rejection.
    pub fn abort(mut self) -> ContractResult<()> {
        if self.profile.pending.take().is_some() {
            self.store.write_profile(&self.profile)?;
        }
        self.discard_created()?;
        Ok(())
    }
}

fn check_publication_base(profile: &Profile, expected: &PackageProfile) -> ContractResult<()> {
    if profile.confirmed != expected.enabled
        || profile.grants != expected.grants
        || profile.installation_lock != expected.installation_lock
    {
        return Err(store_error(
            DiagnosticCode::Conflict,
            "local enablement, source lock or approvals changed during preparation",
        ));
    }
    Ok(())
}

fn check_installed(profile: &Profile, package: &PackageId, digest: ContentDigest) -> ContractResult<()> {
    if !profile
        .installed
        .get(package)
        .is_some_and(|releases| releases.contains(&digest))
    {
        return Err(store_error(
            DiagnosticCode::Unavailable,
            "requested package revision is not installed",
        ));
    }
    Ok(())
}

fn read_regular(path: &Path) -> io::Result<File> {
    if !path.symlink_metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular managed file",
        ));
    }
    File::open(path)
}

fn write_atomic(path: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let parent = path.parent().expect("managed paths have a parent");
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    let published = if replace {
        temporary.persist(path).map_err(|error| error.error)?
    } else {
        temporary.persist_noclobber(path).map_err(|error| error.error)?
    };
    published.sync_all()?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn store_io(error: io::Error) -> Box<Diagnostic> {
    let code = if error.kind() == io::ErrorKind::NotFound {
        DiagnosticCode::Unavailable
    } else {
        DiagnosticCode::Rejected
    };
    store_error(code, format!("local package store I/O failed: {error}"))
}

fn store_error(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Publish, code, message).at("/store"))
}
