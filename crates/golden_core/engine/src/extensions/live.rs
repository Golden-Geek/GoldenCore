use std::sync::Arc;

use golden_io::{RevisionGuard, RevisionSource};

use super::guest::{QuotaPermit, RequestQuota};
use super::{ActiveExtension, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase};

struct LiveLease {
    identity: ActiveExtension,
    lifetime: RevisionSource,
    guard: RevisionGuard,
    requests: Arc<RequestQuota>,
    observations: Arc<RequestQuota>,
}

/// An owned generation token. Keeping it alive does not keep admission open.
#[derive(Clone)]
pub struct ExtensionLease(Arc<LiveLease>);

impl ExtensionLease {
    pub(crate) fn new(identity: ActiveExtension, requests: Arc<RequestQuota>) -> Self {
        let lifetime = RevisionSource::default();
        let guard = lifetime.reader().guard_at(0);
        Self(Arc::new(LiveLease {
            identity,
            lifetime,
            guard,
            requests,
            observations: Arc::new(RequestQuota::new(16, 0)),
        }))
    }

    pub(crate) fn reserve_request(&self, bytes: usize) -> ContractResult<QuotaPermit> {
        self.0.requests.reserve(bytes)
    }

    pub(crate) fn reserve_observation(&self) -> ContractResult<QuotaPermit> {
        self.0.observations.reserve(0)
    }

    /// Returns the identity of the generation that issued this lease.
    pub fn identity(&self) -> &ActiveExtension {
        &self.0.identity
    }

    /// Bounds work on another module's worker to this same package generation.
    pub fn guard(&self) -> RevisionGuard {
        self.0.guard.clone()
    }

    /// Checks liveness. An effect still needs admission on its authoritative owner.
    pub fn check(&self) -> ContractResult<()> {
        if self.is_live() {
            return Ok(());
        }
        let mut diagnostic = Diagnostic::new(
            DiagnosticPhase::Invoke,
            DiagnosticCode::StaleGeneration,
            "extension generation has retired",
        );
        diagnostic.package = Some(self.identity().selection.package.clone());
        Err(Box::new(diagnostic))
    }

    pub(crate) fn is_live(&self) -> bool {
        self.0.guard.is_current()
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn revoke(&self) {
        self.0.lifetime.advance();
    }
}
