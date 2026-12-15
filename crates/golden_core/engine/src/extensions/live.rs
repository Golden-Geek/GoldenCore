use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::guest::{QuotaPermit, RequestQuota};
use super::{ActiveExtension, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase};

struct LiveLease {
    identity: ActiveExtension,
    live: AtomicBool,
    requests: Arc<RequestQuota>,
}

/// An owned generation token. Keeping it alive does not keep admission open.
#[derive(Clone)]
pub struct ExtensionLease(Arc<LiveLease>);

impl ExtensionLease {
    pub(crate) fn new(identity: ActiveExtension, requests: Arc<RequestQuota>) -> Self {
        Self(Arc::new(LiveLease {
            identity,
            live: AtomicBool::new(true),
            requests,
        }))
    }

    pub(crate) fn reserve_request(&self, bytes: usize) -> ContractResult<QuotaPermit> {
        self.0.requests.reserve(bytes)
    }

    /// Returns the identity of the generation that issued this lease.
    pub fn identity(&self) -> &ActiveExtension {
        &self.0.identity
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
        self.0.live.load(Ordering::Acquire)
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn revoke(&self) {
        self.0.live.store(false, Ordering::Release);
    }
}
