use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

use uuid::Uuid;

use super::{ExtensionManager, ManagerState, PreparedExtensionChange, ProjectLifecycle, extension_error};
use crate::extensions::{
    ContractResult, DevelopmentAttachment, DiagnosticCode, ExtensionStatus, GrantSet, MAX_REGISTRATIONS,
    PackageArtifact, PackageId, PackageOrigin, PermissionScope,
};

/// Authorization held by the local host for one exact development attachment.
/// The author process never supplies this identity or chooses its grants.
pub struct ExtensionDevelopmentSession {
    host: Weak<ManagerState>,
    key: DevelopmentKey,
}

/// One private preparation allowed by a development session's latest source revision.
pub struct ExtensionDevelopmentCandidate {
    host: Weak<ManagerState>,
    key: DevelopmentKey,
    sequence: u64,
}

impl ExtensionDevelopmentSession {
    /// Package selected by the local host for this session.
    pub fn package(&self) -> &PackageId {
        &self.key.package
    }

    /// Identity of this attachment, including before its first successful publication.
    pub fn attachment(&self) -> Uuid {
        self.key.attachment
    }

    fn check_host(&self, host: &Arc<ManagerState>) -> ContractResult<()> {
        if self.host.ptr_eq(&Arc::downgrade(host)) {
            Ok(())
        } else {
            Err(extension_error(
                DiagnosticCode::PermissionDenied,
                "development session belongs to a different host",
            ))
        }
    }
}

#[derive(Clone)]
pub(super) struct DevelopmentKey {
    pub package: PackageId,
    attachment: Uuid,
}

impl DevelopmentKey {
    fn origin(&self) -> PackageOrigin {
        PackageOrigin::Development {
            attachment: self.attachment,
        }
    }
}

struct Session {
    attachment: Uuid,
    approvals: BTreeSet<PermissionScope>,
    revision: Option<DevelopmentRevision>,
    closing: bool,
    sequence: u64,
}

#[derive(Clone)]
pub(super) struct DevelopmentRevision {
    attachment: Uuid,
    pub artifact: PackageArtifact,
    grants: GrantSet,
}

pub(super) type DevelopmentRevisions = BTreeMap<PackageId, DevelopmentRevision>;

pub(super) fn attachments(revisions: &DevelopmentRevisions) -> Vec<DevelopmentAttachment<'_>> {
    revisions
        .values()
        .map(|revision| DevelopmentAttachment {
            attachment: revision.attachment,
            artifact: &revision.artifact,
            grants: &revision.grants,
        })
        .collect()
}

#[derive(Default)]
pub(super) struct DevelopmentSessions(BTreeMap<PackageId, Session>);

impl DevelopmentSessions {
    fn open(&mut self, package: PackageId, approvals: BTreeSet<PermissionScope>) -> ContractResult<DevelopmentKey> {
        if self.0.contains_key(&package) {
            return Err(extension_error(
                DiagnosticCode::Conflict,
                "the package already has a development session",
            ));
        }
        if self.0.len() >= MAX_REGISTRATIONS || approvals.len() > MAX_REGISTRATIONS {
            return Err(extension_error(
                DiagnosticCode::Deferred,
                "development registration capacity exhausted",
            ));
        }
        let attachment = Uuid::new_v4();
        self.0.insert(
            package.clone(),
            Session {
                attachment,
                approvals,
                revision: None,
                closing: false,
                sequence: 0,
            },
        );
        Ok(DevelopmentKey { package, attachment })
    }

    fn session(&self, key: &DevelopmentKey) -> ContractResult<&Session> {
        self.0
            .get(&key.package)
            .filter(|session| session.attachment == key.attachment)
            .ok_or_else(|| extension_error(DiagnosticCode::Cancelled, "development session is no longer authorized"))
    }

    pub fn check(&self, key: &DevelopmentKey, closing: bool) -> ContractResult<()> {
        if self.session(key)?.closing != closing {
            return Err(extension_error(
                DiagnosticCode::Cancelled,
                "development session is closing",
            ));
        }
        Ok(())
    }

    fn advance(&mut self, key: &DevelopmentKey) -> ContractResult<u64> {
        self.check(key, false)?;
        let session = self.0.get_mut(&key.package).expect("checked development session");
        session.sequence = session
            .sequence
            .checked_add(1)
            .ok_or_else(|| extension_error(DiagnosticCode::Deferred, "development source counter exhausted"))?;
        Ok(session.sequence)
    }

    fn check_candidate(&self, candidate: &ExtensionDevelopmentCandidate) -> ContractResult<()> {
        self.check(&candidate.key, false)?;
        if self.session(&candidate.key)?.sequence != candidate.sequence {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "a newer development source revision arrived",
            ));
        }
        Ok(())
    }

    pub fn revisions(&self) -> DevelopmentRevisions {
        self.0
            .iter()
            .filter(|(_, session)| !session.closing)
            .filter_map(|(id, session)| session.revision.clone().map(|revision| (id.clone(), revision)))
            .collect()
    }

    pub fn snapshot(
        &self,
        request: Option<&DevelopmentRequest>,
    ) -> ContractResult<(DevelopmentRevisions, BTreeSet<PermissionScope>)> {
        let approvals = if let Some(request) = request {
            request.check(self)?;
            self.session(request.key())?.approvals.clone()
        } else {
            BTreeSet::new()
        };
        Ok((self.revisions(), approvals))
    }

    pub fn check_publication(
        &self,
        revisions: &DevelopmentRevisions,
        edit: Option<&DevelopmentEdit>,
    ) -> ContractResult<()> {
        for (package, revision) in revisions {
            let current = self.0.get(package);
            if !current.is_some_and(|session| session.attachment == revision.attachment && !session.closing) {
                return Err(extension_error(
                    DiagnosticCode::StaleGeneration,
                    "development authorization changed before publication",
                ));
            }
        }
        if let Some(edit) = edit {
            match edit {
                DevelopmentEdit::Replace(candidate) => self.check_candidate(candidate)?,
                DevelopmentEdit::Disconnect(key) => self.check(key, true)?,
            }
        }
        Ok(())
    }

    pub fn publish(&mut self, edit: Option<DevelopmentEdit>, mut revisions: DevelopmentRevisions) {
        match edit {
            Some(DevelopmentEdit::Replace(ExtensionDevelopmentCandidate { key, .. })) => {
                self.0
                    .get_mut(&key.package)
                    .expect("checked development session")
                    .revision = revisions.remove(&key.package);
            }
            Some(DevelopmentEdit::Disconnect(key)) => {
                self.0.remove(&key.package);
            }
            None => {}
        }
    }
}

pub(super) enum DevelopmentRequest {
    Replace(ExtensionDevelopmentCandidate, Vec<u8>),
    Disconnect(DevelopmentKey),
}

impl DevelopmentRequest {
    pub fn key(&self) -> &DevelopmentKey {
        match self {
            Self::Replace(candidate, _) => &candidate.key,
            Self::Disconnect(key) => key,
        }
    }

    pub fn check(&self, sessions: &DevelopmentSessions) -> ContractResult<()> {
        match self {
            Self::Replace(candidate, _) => sessions.check_candidate(candidate),
            Self::Disconnect(key) => sessions.check(key, true),
        }
    }

    pub fn prepare(
        self,
        limits: crate::extensions::ArchiveLimits,
        approved: &BTreeSet<PermissionScope>,
        revisions: &mut DevelopmentRevisions,
    ) -> ContractResult<DevelopmentEdit> {
        match self {
            Self::Replace(candidate, bytes) => {
                let key = &candidate.key;
                let artifact = PackageArtifact::open(bytes, limits)?;
                if artifact.manifest().id != key.package {
                    return Err(extension_error(
                        DiagnosticCode::PermissionDenied,
                        "development archive does not belong to the authorized package",
                    ));
                }
                let mut grants = GrantSet::default();
                for permission in artifact.manifest().permissions.iter().map(PermissionScope::from) {
                    if approved.contains(&permission) {
                        grants.set(&artifact, &permission, true)?;
                    }
                }
                revisions.insert(
                    key.package.clone(),
                    DevelopmentRevision {
                        attachment: key.attachment,
                        artifact,
                        grants,
                    },
                );
                Ok(DevelopmentEdit::Replace(candidate))
            }
            Self::Disconnect(key) => Ok(DevelopmentEdit::Disconnect(key)),
        }
    }
}

pub(super) enum DevelopmentEdit {
    Replace(ExtensionDevelopmentCandidate),
    Disconnect(DevelopmentKey),
}

impl DevelopmentEdit {
    pub fn package(&self) -> &PackageId {
        match self {
            Self::Replace(candidate) => &candidate.key.package,
            Self::Disconnect(key) => &key.package,
        }
    }

    pub fn closing(&self) -> bool {
        matches!(self, Self::Disconnect(_))
    }
}

impl<T: ProjectLifecycle> ExtensionManager<T> {
    /// Opens a local development attachment with approvals supplied by the owning host.
    pub fn start_development(
        &self,
        package: PackageId,
        approvals: BTreeSet<PermissionScope>,
    ) -> ContractResult<ExtensionDevelopmentSession> {
        let state = self.state();
        state.ensure_open()?;
        state.store()?;
        let registry = self.runtime.extension_registry();
        for namespace in [
            &registry.description().id,
            &"golden".parse().expect("valid reserved namespace"),
        ] {
            package
                .check_external(namespace)
                .map_err(|error| extension_error(DiagnosticCode::Conflict, error.to_string()))?;
        }
        let mut progress = state.progress.lock().expect("extension progress poisoned");
        state.ensure_open()?;
        let key = progress.development.open(package, approvals)?;
        Ok(ExtensionDevelopmentSession {
            host: Arc::downgrade(state),
            key,
        })
    }

    /// Prepares checked development bytes privately. The installed archive and grants remain intact.
    pub fn prepare_development(
        &self,
        session: &ExtensionDevelopmentSession,
        bytes: Vec<u8>,
    ) -> ContractResult<PreparedExtensionChange<T>> {
        self.prepare_development_candidate(self.advance_development(session)?, bytes)
    }

    /// Marks all earlier preparations for this session obsolete, without changing its live revision.
    pub fn advance_development(
        &self,
        session: &ExtensionDevelopmentSession,
    ) -> ContractResult<ExtensionDevelopmentCandidate> {
        let state = self.state();
        state.ensure_open()?;
        session.check_host(state)?;
        let sequence = state
            .progress
            .lock()
            .expect("extension progress poisoned")
            .development
            .advance(&session.key)?;
        Ok(ExtensionDevelopmentCandidate {
            host: session.host.clone(),
            key: session.key.clone(),
            sequence,
        })
    }

    /// Prepares a built archive if its source revision still owns the session's preparation.
    pub fn prepare_development_candidate(
        &self,
        candidate: ExtensionDevelopmentCandidate,
        bytes: Vec<u8>,
    ) -> ContractResult<PreparedExtensionChange<T>> {
        if !candidate.host.ptr_eq(&Arc::downgrade(self.state())) {
            return Err(extension_error(
                DiagnosticCode::PermissionDenied,
                "development candidate belongs to a different host",
            ));
        }
        self.prepare_candidate(None, Some(DevelopmentRequest::Replace(candidate, bytes)), None)
    }

    /// Publishes a replacement through the normal registry and catalog fence.
    pub fn apply_development(
        &self,
        session: &ExtensionDevelopmentSession,
        bytes: Vec<u8>,
    ) -> ContractResult<ExtensionStatus> {
        self.commit(self.prepare_development(session, bytes)?)
    }

    /// Closes authorization and restores the current installed selection through preparation.
    /// If preparation fails, the disconnected generation and its bound consumers are fenced.
    pub fn stop_development(&self, session: &ExtensionDevelopmentSession) -> ContractResult<ExtensionStatus> {
        let state = self.state();
        state.ensure_open()?;
        session.check_host(state)?;
        {
            let mut progress = state.progress.lock().expect("extension progress poisoned");
            progress.development.session(&session.key)?;
            let entry = progress
                .development
                .0
                .get_mut(&session.key.package)
                .expect("checked development session");
            entry.closing = true;
        }
        let stopped = self
            .prepare_candidate(None, Some(DevelopmentRequest::Disconnect(session.key.clone())), None)
            .and_then(|prepared| self.commit(prepared));
        if stopped.is_err() {
            self.fence_development(&session.key);
        }
        stopped
    }

    fn fence_development(&self, key: &DevelopmentKey) {
        let _progress = self.state().progress.lock().expect("extension progress poisoned");
        let registry = self.runtime.extension_registry();
        if !registry
            .lease(&key.package)
            .is_some_and(|lease| lease.identity().origin == key.origin())
        {
            return;
        }
        let plan = registry.plan().expect("active development lease has a plan");
        let fenced = plan.quarantine(&BTreeSet::from([key.package.clone()]));
        for (package, lease) in &registry.leases {
            if !fenced.active.contains_key(package) {
                lease.revoke();
                if let Some(worker) = registry.guests.get(package) {
                    worker.cancel();
                }
            }
        }
    }
}
