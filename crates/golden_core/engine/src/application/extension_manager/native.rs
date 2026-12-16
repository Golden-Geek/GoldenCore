use arc_swap::ArcSwap;
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::extensions::{
    ActiveExtension, ContractResult, Diagnostic, DiagnosticCode, ExtensionLease, FeatureBudget, LocalId, PackageId,
    RegistrySnapshot,
    guest::RequestQuota,
    native_helper::{NativeHelperLaunch, NativeRouteKey, NativeStreamLayout},
};

use super::extension_error;
mod stream;
mod traffic;
use stream::StreamTraffic;
#[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
pub use stream::gpu::NativeD3d11Subscription;
pub use stream::{NativeStreamSample, NativeStreamSubscription};
pub use traffic::NativeEventSubscription;
pub(super) use traffic::NativeRoutes;
use traffic::NativeTraffic;
pub(crate) use traffic::PendingNativeCall;

#[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
mod worker;

#[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
const MAX_OWNERS: usize = 8;

pub(crate) fn supports_native_helpers() -> bool {
    #[cfg(target_os = "linux")]
    return cfg!(target_arch = "x86_64") && golden_io::owned_process::has_delegated_native_scope();
    #[cfg(target_os = "macos")]
    return golden_io::owned_process::has_macos_native_owner();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return cfg!(all(windows, target_arch = "x86_64"));
}

pub(super) struct NativeOwners {
    slots: Mutex<Slots>,
    #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
    stream_budget: Arc<RequestQuota>,
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    d3d11: Arc<stream::gpu::Backends>,
}

impl Default for NativeOwners {
    fn default() -> Self {
        Self {
            slots: Mutex::default(),
            #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
            stream_budget: Arc::new(RequestQuota::new(16, 128 * 1024 * 1024)),
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            d3d11: Arc::default(),
        }
    }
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
    traffic: NativeTraffic,
    streams: StreamTraffic,
    registry: Mutex<Option<Weak<ArcSwap<RegistrySnapshot>>>>,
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

    pub(crate) fn start_service(
        &self,
        caller: ExtensionLease,
        route: NativeRouteKey,
        input: serde_json::Value,
        bytes: usize,
        budget: FeatureBudget,
        deadline: Instant,
    ) -> ContractResult<PendingNativeCall> {
        self.0
            .traffic
            .start_call(&self.0.lease, caller, route, input, bytes, budget, deadline)
    }

    pub(crate) fn subscribe(&self, route: NativeRouteKey) -> ContractResult<NativeEventSubscription> {
        self.0.traffic.subscribe(&self.0.lease, route)
    }

    pub(crate) fn subscribe_stream(
        &self,
        publisher: &ExtensionLease,
        scope: &LocalId,
        layout: NativeStreamLayout,
    ) -> ContractResult<NativeStreamSubscription> {
        if !publisher.same(&self.0.lease) {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "native stream generation changed",
            ));
        }
        self.0.streams.subscribe(publisher, scope, layout)
    }

    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    pub(crate) fn subscribe_d3d11(
        &self,
        publisher: &ExtensionLease,
        scope: &LocalId,
        extent: golden_video::Extent2D,
        slots: u8,
    ) -> ContractResult<NativeD3d11Subscription> {
        if !publisher.same(&self.0.lease) {
            return Err(extension_error(
                DiagnosticCode::StaleGeneration,
                "native D3D11 publisher generation changed",
            ));
        }
        self.0.streams.subscribe_d3d11(publisher, scope, extent, slots)
    }

    pub(crate) fn watch_availability(&self, registry: &Arc<ArcSwap<RegistrySnapshot>>) {
        *self.0.registry.lock().expect("native availability watch poisoned") = Some(Arc::downgrade(registry));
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
        self.traffic.discard_events();
    }

    fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
    fn fail(&self, issue: Diagnostic) {
        *self.fault.lock().expect("native fault poisoned") = Some(issue);
        self.cancel();
        let registry = self
            .registry
            .lock()
            .expect("native availability watch poisoned")
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(registry) = registry {
            registry
                .load()
                .guests
                .values()
                .for_each(|worker| worker.refresh_service_availability());
        }
    }
}

impl NativeOwners {
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    pub(super) fn set_d3d11_backend(
        &self,
        backend: Option<(golden_video::native::D3d11Control, golden_video::native::GpuFrameBudget)>,
    ) {
        let slots = self.slots.lock().expect("native owners poisoned");
        if !slots.closed {
            self.d3d11.set(backend);
        }
    }
    pub(super) fn start(
        &self,
        lease: ExtensionLease,
        launch: &NativeHelperLaunch<'_>,
        incumbent: Option<&NativeWorker>,
        routes: NativeRoutes,
        host_budget: Arc<RequestQuota>,
    ) -> ContractResult<Arc<NativeWorker>> {
        #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
        {
            let (traffic, owner) = NativeTraffic::new(&routes, host_budget);
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            let gpu = stream::gpu::GpuTraffic::new(routes.d3d11_scopes.clone(), self.d3d11.clone());
            let (streams, mapping_owner) = StreamTraffic::new(
                routes.stream_scopes.clone(),
                self.stream_budget.clone(),
                #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
                gpu,
            );
            let control = self.reserve(lease, incumbent, traffic, streams)?;
            match worker::start(&control, launch, routes, owner, mapping_owner) {
                Ok(()) => Ok(Arc::new(NativeWorker(control))),
                Err(error) => {
                    control.cancel();
                    Err(error)
                }
            }
        }
        #[cfg(not(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64"))))]
        {
            let _ = (lease, launch, incumbent, routes, host_budget);
            Err(extension_error(
                DiagnosticCode::Unsupported,
                "native helper ownership is unavailable on this host",
            ))
        }
    }

    #[cfg(any(target_os = "macos", all(any(windows, target_os = "linux"), target_arch = "x86_64")))]
    fn reserve(
        &self,
        lease: ExtensionLease,
        incumbent: Option<&NativeWorker>,
        traffic: NativeTraffic,
        streams: StreamTraffic,
    ) -> ContractResult<Arc<NativeControl>> {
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
            traffic,
            streams,
            registry: Mutex::new(None),
        });
        slots.owners.push(control.clone());
        Ok(control)
    }

    pub(super) fn close(&self) {
        let mut slots = self.slots.lock().expect("native owners poisoned");
        slots.closed = true;
        #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
        self.d3d11.set(None);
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
