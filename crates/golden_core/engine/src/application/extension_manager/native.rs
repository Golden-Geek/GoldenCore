use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::extensions::{
    ActiveExtension, ContractResult, Diagnostic, DiagnosticCode, ExtensionLease, PackageId,
    native_helper::NativeHelperLaunch,
};

use super::extension_error;

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;

#[cfg(all(windows, target_arch = "x86_64"))]
const MAX_OWNERS: usize = 8;

#[derive(Default)]
pub(super) struct NativeOwners {
    slots: Mutex<Slots>,
}

#[derive(Default)]
struct Slots {
    closed: bool,
    owners: Vec<Arc<NativeControl>>,
}

struct NativeControl {
    lease: ExtensionLease,
    stop: AtomicBool,
    retired: AtomicBool,
    fault: Mutex<Option<Diagnostic>>,
}

/// The registry's claim on a helper. The platform worker owns the tree and
/// retains its slot independently until the tree's retirement is verified.
pub(crate) struct NativeWorker(Arc<NativeControl>);

impl NativeWorker {
    pub(crate) fn cancel(&self) {
        self.0.cancel();
    }

    pub(super) fn fault(&self) -> Option<Diagnostic> {
        self.0.fault.lock().expect("native fault poisoned").clone()
    }
}

impl Drop for NativeWorker {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl NativeControl {
    fn identity(&self) -> &ActiveExtension {
        self.lease.identity()
    }

    fn cancel(&self) {
        self.lease.revoke();
        self.stop.store(true, Ordering::Release);
    }

    fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn fail(&self, issue: Diagnostic) {
        *self.fault.lock().expect("native fault poisoned") = Some(issue);
        self.cancel();
    }
}

impl NativeOwners {
    pub(super) fn start(
        &self,
        lease: ExtensionLease,
        launch: &NativeHelperLaunch<'_>,
        incumbent: Option<&NativeWorker>,
    ) -> ContractResult<Arc<NativeWorker>> {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let control = self.reserve(lease, incumbent)?;
            match windows::start(&control, launch) {
                Ok(()) => Ok(Arc::new(NativeWorker(control))),
                Err(error) => {
                    control.cancel();
                    Err(error)
                }
            }
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            let _ = (lease, launch, incumbent);
            Err(extension_error(
                DiagnosticCode::Unsupported,
                "native helper ownership is unavailable on this host",
            ))
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn reserve(&self, lease: ExtensionLease, incumbent: Option<&NativeWorker>) -> ContractResult<Arc<NativeControl>> {
        let package = &lease.identity().selection.package;
        let mut slots = self.slots.lock().expect("native owners poisoned");
        slots.owners.retain(|owner| !owner.is_retired());
        if slots.closed {
            return Err(extension_error(
                DiagnosticCode::Cancelled,
                "native helper owner is shutting down",
            ));
        }
        if slots.owners.len() >= MAX_OWNERS
            || slots.owners.iter().any(|owner| {
                &owner.identity().selection.package == package
                    && !incumbent.is_some_and(|incumbent| Arc::ptr_eq(&incumbent.0, owner) && owner.lease.is_live())
            })
        {
            return Err(extension_error(
                DiagnosticCode::Deferred,
                "native helper still occupies an ownership slot",
            ));
        }
        let control = Arc::new(NativeControl {
            lease,
            stop: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            fault: Mutex::new(None),
        });
        slots.owners.push(control.clone());
        Ok(control)
    }

    pub(super) fn close(&self) {
        let mut slots = self.slots.lock().expect("native owners poisoned");
        slots.closed = true;
        for owner in &slots.owners {
            owner.cancel();
        }
    }

    pub(super) fn retiring(&self) -> Vec<ActiveExtension> {
        let mut slots = self.slots.lock().expect("native owners poisoned");
        slots.owners.retain(|owner| !owner.is_retired());
        slots
            .owners
            .iter()
            .filter(|owner| owner.stop.load(Ordering::Acquire))
            .map(|owner| owner.identity().clone())
            .collect()
    }

    pub(super) fn wait_for_package(&self, package: &PackageId, deadline: Instant) -> bool {
        loop {
            if !self
                .slots
                .lock()
                .expect("native owners poisoned")
                .owners
                .iter()
                .any(|owner| &owner.identity().selection.package == package && !owner.is_retired())
            {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }
}
