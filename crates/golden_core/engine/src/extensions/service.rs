use std::{
    sync::{
        Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use golden_script::{BehaviorServiceHandle, BehaviorServiceHost, BehaviorServiceReply, PendingBehaviorService};

use super::device_broker::DeviceTurn;
use super::file_broker::FileTurn;
use super::network_broker::HttpTurn;
use super::*;
use crate::application::{
    GuestCommandRequest, GuestObservation, NativeEventSubscription, NativeStreamSubscription, NativeWorker,
    PendingNativeCall, ProductionRuntime, ProjectCommandTurn, ProjectObservations,
};
use crate::extensions::native_helper::{NativeDirection, NativeRouteKey, NativeRouteKind, NativeStreamLayout};
use crate::node::NodeUuid;

mod decision;
pub(super) use decision::DecisionBudget;
pub use decision::DecisionRecord;

const MAX_NESTED_CALLS: usize = 8;
const SERVICE_REPLY_POLL: Duration = Duration::from_millis(2);

type RegistryRef = Weak<ArcSwap<RegistrySnapshot>>;

pub(crate) type GuestFaultHandler = Arc<dyn Fn(&ExtensionLease, Diagnostic) + Send + Sync>;

#[derive(Clone)]
pub(super) struct ServiceWatch {
    on_fault: GuestFaultHandler,
    registry: RegistryRef,
    consumer: ExtensionLease,
}

impl ServiceWatch {
    pub(super) fn snapshot(&self) -> Option<(Vec<ServiceAvailability>, Vec<CommandAvailability>)> {
        let registry = self.registry.upgrade()?.load_full();
        let id = &self.consumer.identity().selection.package;
        if !self.consumer.is_live()
            || !registry
                .leases
                .get(id)
                .is_some_and(|active| active.same(&self.consumer))
        {
            return None;
        }
        let caller = registry.plan()?.active.get(id)?;
        Some((
            caller
                .bindings
                .iter()
                .filter_map(|binding| match &binding.requirement {
                    BindingRequirement::Service { service } => Some(service),
                    _ => None,
                })
                .flat_map(|service| {
                    service.methods.iter().map(|method| {
                        let status = match registry.resolve_nested_service_method(&self.consumer, &service.key, method)
                        {
                            Ok(Some(handle)) => ServiceAvailabilityStatus::Available {
                                generation: handle.publisher.identity().generation,
                            },
                            Err(error) if error.code == DiagnosticCode::PermissionDenied => {
                                ServiceAvailabilityStatus::PermissionDenied
                            }
                            _ => ServiceAvailabilityStatus::Unavailable,
                        };
                        ServiceAvailability {
                            key: service.key.clone(),
                            method: method.clone(),
                            status,
                        }
                    })
                })
                .collect(),
            registry.command_availability(&self.consumer),
        ))
    }

    pub(super) fn worker_stopped(&self, issue: &Diagnostic) {
        if issue.code != DiagnosticCode::Cancelled {
            (self.on_fault)(&self.consumer, issue.clone());
        }
    }
}

pub(crate) type PublishedServices = BTreeMap<ContractKey, Arc<PreparedService>>;

pub(crate) struct PreparedService {
    publisher: PackageSelection,
    methods: BTreeMap<LocalId, GuestWire>,
}

/// A checked service method bound to the exact calling and publishing generations.
#[derive(Clone)]
pub struct PublishedServiceMethod {
    pub(super) generation: Option<Arc<ai::RouteScope>>,
    key: ContractKey,
    method: LocalId,
    consumer: ExtensionLease,
    publisher: ExtensionLease,
}

/// A pending read-only call. Dropping it cancels its request and any descendants.
pub struct PublishedServiceCall(PendingServiceCall);

impl PublishedServiceCall {
    /// Decisions dispatched so far by this call and its descendants.
    pub fn decision_trace(&self) -> Vec<DecisionRecord> {
        self.0.frame.budget.trace()
    }

    pub(super) async fn receive(self) -> ContractResult<serde_json::Value> {
        loop {
            if let Some(reply) = self.0.receive_checked(Duration::ZERO) {
                return reply.map(|bytes| serde_json::from_slice(&bytes).expect("validated service reply"));
            }
            tokio::time::sleep(SERVICE_REPLY_POLL).await;
        }
    }

    /// Waits off the actor for the checked reply or a lifecycle error.
    pub fn wait(self) -> ContractResult<serde_json::Value> {
        loop {
            if let Some(reply) = self.0.receive_checked(SERVICE_REPLY_POLL) {
                return reply.map(|bytes| serde_json::from_slice(&bytes).expect("validated service reply"));
            }
        }
    }
}

pub(crate) fn prepare_services(base: &RegistrySnapshot, plan: &ResolutionPlan) -> ContractResult<PublishedServices> {
    let mut entries = BTreeMap::new();
    let mut registrations = 0;
    for service in &plan.services {
        let descriptor = &service.descriptor;
        let key = &descriptor.key;
        registrations += 1 + descriptor.methods.len() + descriptor.events.len();
        if registrations > MAX_REGISTRATIONS {
            return Err(service_error(
                service,
                DiagnosticPhase::Prepare,
                DiagnosticCode::Deferred,
                "published service capacity exhausted",
            ));
        }
        if let Some(previous) = base
            .published
            .services
            .get(key)
            .filter(|previous| previous.publisher == service.publisher)
        {
            entries.insert(key.clone(), previous.clone());
            continue;
        }
        let mut methods = BTreeMap::new();
        for method in &descriptor.methods {
            let compile = |schema: &SchemaDocument, field| {
                schema
                    .clone()
                    .compile_with_limits(base.description().limits)
                    .map_err(|mut error| {
                        error.phase = DiagnosticPhase::Prepare;
                        annotate_method(error, service, method, field)
                    })
            };
            methods.insert(
                method.id.clone(),
                (compile(&method.input, "input")?, compile(&method.output, "output")?),
            );
        }
        entries.insert(
            key.clone(),
            Arc::new(PreparedService {
                publisher: service.publisher.clone(),
                methods,
            }),
        );
    }
    Ok(entries)
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Opens a bounded native helper stream for one trusted local app consumer.
    /// The published package must have a live grant for the requested producer scope.
    pub fn subscribe_native_stream(
        &self,
        publisher: &ExtensionLease,
        scope: &LocalId,
        layout: NativeStreamLayout,
    ) -> ContractResult<NativeStreamSubscription> {
        self.native_stream_worker(publisher)?
            .subscribe_stream(publisher, scope, layout)
    }

    /// Open a bounded live BGRA8 sRGB stream with straight alpha on the application's
    /// negotiated D3D11 backend. Saturated slots drop the newest live frame.
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    pub fn subscribe_native_d3d11(
        &self,
        publisher: &ExtensionLease,
        scope: &LocalId,
        extent: golden_video::Extent2D,
        slots: u8,
    ) -> ContractResult<crate::application::NativeD3d11Subscription> {
        self.native_stream_worker(publisher)?
            .subscribe_d3d11(publisher, scope, extent, slots)
    }

    fn native_stream_worker(&self, publisher: &ExtensionLease) -> ContractResult<Arc<NativeWorker>> {
        publisher.check()?;
        let registry = self.extension_registry();
        let package = &publisher.identity().selection.package;
        if !registry
            .leases
            .get(package)
            .is_some_and(|active| active.same(publisher))
        {
            return Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Invoke,
                DiagnosticCode::StaleGeneration,
                "native stream publisher generation changed",
            )));
        }
        registry.native.get(package).cloned().ok_or_else(|| {
            Box::new(Diagnostic::new(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                "native stream publisher is unavailable",
            ))
        })
    }

    /// Subscribes one trusted app consumer to an approved native service event.
    pub fn subscribe_native_service_event(
        &self,
        publisher: &ExtensionLease,
        key: &ContractKey,
        event: &LocalId,
    ) -> ContractResult<NativeEventSubscription> {
        let registry = self.extension_registry();
        let authorized = registry.current_published_package(publisher, key)?;
        let declaration = registry
            .plan()
            .and_then(|plan| plan.service(key))
            .filter(|service| service.publisher == authorized.selection)
            .and_then(|service| service.descriptor.events.iter().find(|entry| &entry.id == event))
            .ok_or_else(|| unavailable(key))?;
        if !authorized
            .grants
            .iter()
            .any(|grant| grant.kind == PermissionKind::Event && grant.scope == declaration.scope)
        {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                key,
                "native event scope is not approved",
            ));
        }
        registry
            .native
            .get(&authorized.selection.package)
            .ok_or_else(|| unavailable(key))?
            .subscribe(NativeRouteKey {
                contract: key.clone(),
                member: event.clone(),
                kind: NativeRouteKind::Event,
                direction: NativeDirection::HelperToHost,
            })
    }

    /// Resolves an explicitly declared and granted method. A missing optional publisher returns `None`.
    pub fn resolve_published_service_method(
        &self,
        consumer: &ExtensionLease,
        key: &ContractKey,
        method: &LocalId,
    ) -> ContractResult<Option<PublishedServiceMethod>> {
        self.extension_registry().resolve_service_method(consumer, key, method)
    }

    /// Calls an admitted method off the control actor and validates its response against the published schema.
    pub fn invoke_published_service_method(
        &self,
        handle: &PublishedServiceMethod,
        input: &[u8],
    ) -> ContractResult<serde_json::Value> {
        self.start_published_service_method(handle, input)?.wait()
    }

    /// Submits a read-only call through bounded admission and returns its cancellation handle.
    pub fn start_published_service_method(
        &self,
        handle: &PublishedServiceMethod,
        input: &[u8],
    ) -> ContractResult<PublishedServiceCall> {
        start_service(
            self.extension_registry_ref(),
            handle,
            Cow::Borrowed(input),
            None,
            None,
            self.project_observations(),
        )
        .map(PublishedServiceCall)
    }

    /// Gives one effectful service call permission to dispatch an exact project command on an exact target.
    /// The service package still needs a declared command use and its approved Command grant.
    pub fn start_published_service_with_project_command(
        &self,
        handle: &PublishedServiceMethod,
        input: &[u8],
        id: &QualifiedId,
        target: NodeUuid,
    ) -> ContractResult<PublishedServiceCall> {
        let registry = self.extension_registry();
        let (service, _, _, _) = registry.service_method(handle)?;
        if service.descriptor.effect != ServiceEffect::ProjectCommand {
            return Err(command_diagnostic(
                id,
                DiagnosticCode::PermissionDenied,
                "this service does not declare project command effects",
            ));
        }
        registry.guest_command(&handle.publisher, id)?;
        start_service(
            self.extension_registry_ref(),
            handle,
            Cow::Borrowed(input),
            None,
            Some(ResourceTurns {
                command: Some(self.project_command_turn(id.clone(), target)),
                ..Default::default()
            }),
            self.project_observations(),
        )
        .map(PublishedServiceCall)
    }

    /// Allow a trusted local action to expose specific approved file scopes to one
    /// published QuickJS service call. Nested calls do not inherit this authority.
    pub fn start_published_service_with_file_scopes(
        &self,
        handle: &PublishedServiceMethod,
        input: &[u8],
        scopes: &BTreeSet<LocalId>,
    ) -> ContractResult<PublishedServiceCall> {
        let scopes = scopes
            .iter()
            .map(|scope| PermissionScope {
                kind: PermissionKind::File,
                scope: scope.clone(),
            })
            .collect();
        self.start_published_service_with_resources(handle, input, &scopes)
    }

    /// Give one QuickJS service call the file, network and device scopes selected for a trusted
    /// local action. The scope's binding, exact publisher and grant must still be live.
    pub fn start_published_service_with_resources(
        &self,
        handle: &PublishedServiceMethod,
        input: &[u8],
        scopes: &BTreeSet<PermissionScope>,
    ) -> ContractResult<PublishedServiceCall> {
        let registry = self.extension_registry();
        let (service, _, _, worker) = registry.service_method(handle)?;
        if !matches!(worker, ServiceWorker::Guest(_)) {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unsupported,
                &handle.key,
                "local resource scopes require a QuickJS service",
            ));
        }
        let publisher = registry.current_published_package(&handle.publisher, &handle.key)?;
        if scopes.iter().any(|scope| {
            !matches!(
                scope.kind,
                PermissionKind::File | PermissionKind::Network | PermissionKind::Device
            ) || !publisher
                .grants
                .iter()
                .any(|grant| grant.kind == scope.kind && grant.scope == scope.scope)
        }) {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                &handle.key,
                "the publisher lacks an approved resource scope",
            ));
        }
        let manager = self.extensions();
        let writable = service.descriptor.effect == ServiceEffect::LocalResource;
        let select = |kind| {
            scopes
                .iter()
                .filter(|scope| scope.kind == kind)
                .map(|scope| scope.scope.clone())
                .collect::<BTreeSet<_>>()
        };
        let files = select(PermissionKind::File);
        let network = select(PermissionKind::Network);
        let devices = select(PermissionKind::Device);
        let turns = ResourceTurns {
            command: None,
            files: (!files.is_empty())
                .then(|| manager.file_broker().turn(handle.publisher.clone(), &files, writable))
                .transpose()?,
            network: (!network.is_empty())
                .then(|| {
                    manager
                        .network_broker()
                        .turn(handle.publisher.clone(), &network, writable)
                })
                .transpose()?,
            devices: (!devices.is_empty())
                .then(|| {
                    manager
                        .device_broker()
                        .turn(handle.publisher.clone(), &devices, writable)
                })
                .transpose()?,
        };
        start_service(
            self.extension_registry_ref(),
            handle,
            Cow::Borrowed(input),
            None,
            Some(turns),
            self.project_observations(),
        )
        .map(PublishedServiceCall)
    }
}

struct ServiceFrame {
    budget: Arc<DecisionBudget>,
    failure: Mutex<Option<Box<Diagnostic>>>,
    registry: RegistryRef,
    handle: PublishedServiceMethod,
    parent: Option<Arc<ServiceFrame>>,
    depth: usize,
    deadline: Instant,
    cancelled: AtomicBool,
    observations: ProjectObservations,
}

impl ServiceFrame {
    fn check(&self) -> ContractResult<()> {
        if let Some(scope) = &self.handle.generation {
            scope
                .check(live_registry(&self.registry, &self.handle.key)?.as_ref())
                .map_err(|error| {
                    if error.code == DiagnosticCode::StaleRoute {
                        self.failure.lock().expect("decision failure").clone().unwrap_or(error)
                    } else {
                        error
                    }
                })?;
        }
        self.handle.consumer.check()?;
        self.handle.publisher.check()?;
        if let Some(parent) = &self.parent {
            parent.check()?;
        }
        if self.cancelled.load(Ordering::Acquire) {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Cancelled,
                &self.handle.key,
                "service caller stopped waiting",
            ));
        }
        if Instant::now() >= self.deadline {
            return Err(self.budget.timeout(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Timeout,
                &self.handle.key,
                "service deadline elapsed",
            )));
        }
        Ok(())
    }

    fn check_nested_route(&self, key: &ContractKey, publisher: &ExtensionLease) -> ContractResult<()> {
        let mut current = Some(self);
        let mut path = Vec::new();
        let mut repeated = false;
        while let Some(frame) = current {
            repeated |= frame.handle.publisher.same(publisher);
            path.push(frame.handle.publisher.identity().selection.package.clone());
            current = frame.parent.as_deref();
        }
        if repeated || self.depth >= MAX_NESTED_CALLS {
            path.reverse();
            path.push(publisher.identity().selection.package.clone());
            let mut error = diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Cycle,
                key,
                if repeated {
                    "nested call would reenter an active generation"
                } else {
                    "nested call limit reached"
                },
            );
            error.details.dependency_chain = path;
            return Err(error);
        }
        Ok(())
    }
}

#[derive(Default)]
struct ResourceTurns {
    files: Option<Arc<FileTurn>>,
    network: Option<Arc<HttpTurn>>,
    devices: Option<DeviceTurn>,
    command: Option<ProjectCommandTurn>,
}

struct GuestServiceHost(Arc<ServiceFrame>, ResourceTurns);

impl Drop for GuestServiceHost {
    fn drop(&mut self) {
        if let Some(files) = &self.1.files {
            files.end();
        }
        if let Some(network) = &self.1.network {
            network.end();
        }
        if let Some(devices) = &self.1.devices {
            devices.end();
        }
    }
}

impl BehaviorServiceHost for GuestServiceHost {
    fn start_command(&self, input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Invocation {
            id: QualifiedId,
            target: NodeUuid,
        }
        let frame = &self.0;
        frame.check().map_err(wire_error)?;
        let input: Invocation = serde_json::from_slice(&input).map_err(|_| {
            wire_error(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidPayload,
                &frame.handle.key,
                "invalid project command invocation",
            ))
        })?;
        let turn = self.1.command.as_ref().ok_or_else(|| {
            wire_error(command_diagnostic(
                &input.id,
                DiagnosticCode::PermissionDenied,
                "this service call has no project command selection",
            ))
        })?;
        if turn.id != input.id || turn.target != input.target {
            return Err(wire_error(command_diagnostic(
                &input.id,
                DiagnosticCode::PermissionDenied,
                "this turn grants a different command or target",
            )));
        }
        let registry = live_registry(&frame.registry, &frame.handle.key).map_err(wire_error)?;
        let (command, owner) = registry
            .guest_command(&frame.handle.publisher, &input.id)
            .map_err(wire_error)?;
        frame
            .check_nested_route(command.contract(), &owner)
            .map_err(wire_error)?;
        let check = frame.clone();
        turn.start(GuestCommandRequest {
            id: input.id,
            target: input.target,
            caller: frame.handle.publisher.clone(),
            owner,
            command: command.clone(),
            deadline: frame.deadline,
            check: Arc::new(move || check.check()),
        })
        .map_err(wire_error)
    }

    fn create_observation(
        &self,
        scope: String,
        target: String,
        fields: Vec<String>,
    ) -> Result<BehaviorServiceHandle, Vec<u8>> {
        self.0.check().map_err(wire_error)?;
        if self.0.handle.generation.is_some() {
            return Err(wire_error(ai::restricted()));
        }
        GuestObservation::new(
            &self.0.observations,
            self.0.handle.publisher.clone(),
            scope,
            target,
            fields,
        )
        .map(|subscription| Box::new(subscription) as BehaviorServiceHandle)
        .map_err(wire_error)
    }

    fn start_observation(
        &self,
        subscription: &BehaviorServiceHandle,
        snapshot: bool,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        let frame = &self.0;
        let subscription = subscription.downcast_ref::<GuestObservation>().ok_or_else(|| {
            wire_error(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidPayload,
                &frame.handle.key,
                "invalid project observation handle",
            ))
        })?;
        let check = frame.clone();
        subscription
            .start(&frame.observations, &frame.handle.publisher, snapshot, move || {
                check.check()
            })
            .map_err(wire_error)
    }

    fn start_decision(
        &self,
        key: &str,
        implementation: Option<&str>,
        input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        if self.0.handle.generation.is_some() {
            return Err(wire_error(ai::restricted()));
        }
        decision::start(&self.0, key, implementation, input, &[])
            .map(|call| Box::new(call) as Box<dyn PendingBehaviorService>)
            .map_err(wire_error)
    }

    fn child_error(&self) -> Option<Vec<u8>> {
        self.0.failure.lock().expect("decision failure").clone().map(wire_error)
    }

    fn child_options(&self, key: &str, implementation: &str, input: &str, path: &[u8]) -> BehaviorServiceReply {
        if self.0.handle.generation.as_ref().is_some_and(|s| !s.preflight()) {
            return Err(wire_error(ai::restricted()));
        }
        decision::options(&self.0, key, implementation, input, path).map_err(wire_error)
    }

    fn start_composite(
        &self,
        key: &str,
        implementation: &str,
        choices: &[u8],
        input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        if self.0.handle.generation.is_some() {
            return Err(wire_error(ai::restricted()));
        }
        let choices: Vec<ChildChoice> = serde_json::from_slice(choices).map_err(|_| bad_selector())?;
        decision::start(&self.0, key, Some(implementation), input, &choices)
            .map(|call| Box::new(call) as Box<dyn PendingBehaviorService>)
            .map_err(wire_error)
    }

    fn start_approved_decision(
        &self,
        key: &str,
        alias: &str,
        input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        let scope = self
            .0
            .handle
            .generation
            .as_ref()
            .ok_or_else(|| wire_error(ai::restricted()))?;
        let route = scope.approved(key, alias).map_err(wire_error)?;
        let call = decision::start(
            &self.0,
            key,
            Some(&route.implementation.to_string()),
            input,
            &route.children,
        )
        .map_err(wire_error)?;
        scope.record(route);
        Ok(Box::new(call))
    }

    fn feature_candidates(&self, key: &str) -> BehaviorServiceReply {
        let frame = &self.0;
        frame.check().map_err(wire_error)?;
        if frame.handle.generation.as_ref().is_some_and(|s| !s.preflight()) {
            return Err(wire_error(ai::restricted()));
        }
        let key = key.parse().map_err(|_| bad_selector())?;
        let registry = live_registry(&frame.registry, &key).map_err(wire_error)?;
        let keys = registry
            .resolve_decision_for(&frame.handle.publisher, &key)
            .map_err(wire_error)?
            .map(|handle| registry.published_candidates(&handle))
            .unwrap_or_default();
        frame.check().map_err(wire_error)?;
        Ok(serde_json::to_vec(&keys).expect("serializable candidate keys"))
    }

    fn feature_catalog(&self, key: &str) -> BehaviorServiceReply {
        let frame = &self.0;
        frame.check().map_err(wire_error)?;
        if frame.handle.generation.as_ref().is_some_and(|s| !s.preflight()) {
            return Err(wire_error(ai::restricted()));
        }
        let key = key.parse().map_err(|_| bad_selector())?;
        let registry = live_registry(&frame.registry, &key).map_err(wire_error)?;
        let entries = registry
            .provider_catalog(&frame.handle.publisher, &key)
            .map_err(wire_error)?;
        let result = serde_json::to_vec(&entries).expect("serializable provider catalog");
        frame.check().map_err(wire_error)?;
        Ok(result)
    }

    fn resolve(&self, key: &str, method: &str) -> Result<Option<BehaviorServiceHandle>, Vec<u8>> {
        let frame = &self.0;
        if frame.handle.generation.is_some() {
            return Err(wire_error(ai::restricted()));
        }
        frame.check().map_err(wire_error)?;
        let key = key.parse().map_err(|_| bad_selector())?;
        let method = method.parse().map_err(|_| bad_selector())?;
        let registry = live_registry(&frame.registry, &key).map_err(wire_error)?;
        registry
            .resolve_nested_service_method(&frame.handle.publisher, &key, &method)
            .map(|handle| handle.map(|handle| Box::new(handle) as BehaviorServiceHandle))
            .map_err(wire_error)
    }

    fn start(
        &self,
        handle: &BehaviorServiceHandle,
        input: Vec<u8>,
    ) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        if self.0.handle.generation.is_some() {
            return Err(wire_error(ai::restricted()));
        }
        let handle = handle
            .downcast_ref::<PublishedServiceMethod>()
            .ok_or_else(bad_selector)?;
        let frame = &self.0;
        if !handle.consumer.same(&frame.handle.publisher) {
            return Err(wire_error(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                &handle.key,
                "service handle belongs to another calling generation",
            )));
        }
        start_service(
            frame.registry.clone(),
            handle,
            Cow::Owned(input),
            Some(frame.clone()),
            None,
            frame.observations.clone(),
        )
        .map(|call| Box::new(call) as Box<dyn PendingBehaviorService>)
        .map_err(wire_error)
    }

    fn start_resource(&self, input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        let files = self.1.files.as_ref().ok_or_else(|| {
            wire_error(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                &self.0.handle.key,
                "this call has no local file authority",
            ))
        })?;
        let frame = self.0.clone();
        files.start(input, Arc::new(move || frame.check())).map_err(wire_error)
    }

    fn start_http(&self, input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        let network = self.1.network.as_ref().ok_or_else(|| {
            wire_error(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                &self.0.handle.key,
                "this call has no local network authority",
            ))
        })?;
        let frame = self.0.clone();
        let deadline = frame.deadline;
        network
            .start(input, Arc::new(move || frame.check()), deadline)
            .map_err(wire_error)
    }

    fn start_device(&self, input: Vec<u8>) -> Result<Box<dyn PendingBehaviorService>, Vec<u8>> {
        let devices = self.1.devices.as_ref().ok_or_else(|| {
            wire_error(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                &self.0.handle.key,
                "this call has no local device authority",
            ))
        })?;
        let frame = self.0.clone();
        let deadline = frame.deadline;
        devices
            .start(input, Arc::new(move || frame.check()), deadline)
            .map_err(wire_error)
    }

    fn is_cancelled(&self) -> bool {
        let mut current = Some(self.0.as_ref());
        while let Some(frame) = current {
            if frame.cancelled.load(Ordering::Acquire)
                || !frame.handle.consumer.is_live()
                || !frame.handle.publisher.is_live()
            {
                return true;
            }
            current = frame.parent.as_deref();
        }
        false
    }
}

fn start_service(
    registry: RegistryRef,
    handle: &PublishedServiceMethod,
    input: Cow<'_, [u8]>,
    parent: Option<Arc<ServiceFrame>>,
    resources: Option<ResourceTurns>,
    observations: ProjectObservations,
) -> ContractResult<PendingServiceCall> {
    let started = Instant::now();
    if let Some(parent) = &parent {
        parent.check()?;
        parent.check_nested_route(&handle.key, &handle.publisher)?;
    }
    let live = live_registry(&registry, &handle.key)?;
    let (service, method, wire, worker) = live.service_method(handle)?;
    if service.descriptor.effect == ServiceEffect::LocalResource && resources.is_none() {
        return Err(service_error(
            service,
            DiagnosticPhase::Invoke,
            DiagnosticCode::PermissionDenied,
            "this service requires explicit local resource authority",
        ));
    }
    if service.descriptor.effect == ServiceEffect::ProjectCommand
        && resources.as_ref().is_none_or(|authority| authority.command.is_none())
    {
        return Err(service_error(
            service,
            DiagnosticPhase::Invoke,
            DiagnosticCode::PermissionDenied,
            "this service requires an explicitly selected project command and target",
        ));
    }
    if input.len() > method.budget.max_input_bytes as usize {
        return Err(service_error(
            service,
            DiagnosticPhase::Invoke,
            DiagnosticCode::InvalidPayload,
            "service input exceeds the method budget",
        ));
    }
    wire.0
        .decode(&input)
        .map_err(|error| annotate_method(error, service, method, "input"))?;
    let proposed = started + Duration::from_millis(u64::from(method.budget.timeout_ms));
    let deadline = parent.as_ref().map_or(proposed, |parent| parent.deadline.min(proposed));
    let frame = Arc::new(ServiceFrame {
        budget: parent
            .as_ref()
            .map(|p| p.budget.clone())
            .or_else(|| handle.generation.as_ref().map(|s| s.budget.clone()))
            .unwrap_or_default(),
        failure: Mutex::default(),
        registry,
        handle: handle.clone(),
        depth: parent.as_ref().map_or(0, |parent| parent.depth + 1),
        parent,
        deadline,
        cancelled: AtomicBool::new(false),
        observations,
    });
    // The worker accounts for the provider and host. Charge the distinct caller too.
    let caller = if handle.consumer.same(&handle.publisher) {
        None
    } else {
        Some(
            handle
                .consumer
                .reserve_request(input.len() + method.budget.max_output_bytes as usize)?,
        )
    };
    frame.check()?;
    let pending = match worker {
        ServiceWorker::Guest(worker) => ServicePending::Guest(
            worker.start_service(
                method
                    .handler
                    .as_ref()
                    .expect("checked QuickJS service handler")
                    .as_str(),
                input.into_owned(),
                method.budget,
                deadline,
                Arc::new(GuestServiceHost(frame.clone(), resources.unwrap_or_default())),
            )?,
        ),
        ServiceWorker::Native(worker) => ServicePending::Native(worker.start_service(
            handle.consumer.clone(),
            NativeRouteKey {
                contract: handle.key.clone(),
                member: handle.method.clone(),
                kind: NativeRouteKind::Service,
                direction: NativeDirection::HostToHelper,
            },
            serde_json::from_slice(&input).expect("validated service request"),
            input.len(),
            method.budget,
            deadline,
        )?),
    };
    Ok(PendingServiceCall {
        pending,
        frame,
        _caller: caller,
    })
}

struct PendingServiceCall {
    pending: ServicePending,
    frame: Arc<ServiceFrame>,
    _caller: Option<guest::QuotaPermit>,
}

enum ServicePending {
    Guest(guest::PendingGuestCall),
    Native(PendingNativeCall),
}

enum ServiceWorker<'a> {
    Guest(&'a guest::GuestWorker),
    Native(&'a NativeWorker),
}

impl PendingBehaviorService for PendingServiceCall {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        self.receive_checked(timeout).map(|result| result.map_err(wire_error))
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        self.frame.check().map_err(wire_error)
    }
}

impl PendingServiceCall {
    fn receive_checked(&self, timeout: Duration) -> Option<ContractResult<Vec<u8>>> {
        // Quarantine revokes the publisher before returning the causal error.
        // Only that invocation may wait for its error across the lease fence.
        if let Err(error) = self.frame.check()
            && !matches!(&self.pending, ServicePending::Guest(call) if call.caused_fault())
        {
            return Some(Err(error));
        }
        let result = match &self.pending {
            ServicePending::Guest(pending) => pending.receive(timeout),
            ServicePending::Native(pending) => pending.receive(timeout),
        };
        result.map(|result| self.finish(result))
    }

    fn finish(&self, result: ContractResult<Vec<u8>>) -> ContractResult<Vec<u8>> {
        if result.is_ok() || !matches!(&self.pending, ServicePending::Guest(call) if call.caused_fault()) {
            self.frame.check()?;
        }
        let handle = &self.frame.handle;
        let bytes = result.map_err(|mut error| {
            if error.details.dependency_chain.is_empty() {
                error.package = Some(handle.publisher.identity().selection.package.clone());
                error.declaration = Some(handle.key.to_string());
            }
            error
        })?;
        let live = live_registry(&self.frame.registry, &handle.key)?;
        let (service, method, wire, _) = live.service_method(handle)?;
        if bytes.len() > method.budget.max_output_bytes as usize {
            return Err(service_error(
                service,
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidPayload,
                "service output exceeds the method budget",
            ));
        }
        wire.1
            .decode(&bytes)
            .map_err(|error| annotate_method(error, service, method, "output"))?;
        self.frame.check()?;
        Ok(bytes)
    }
}

impl Drop for PendingServiceCall {
    fn drop(&mut self) {
        self.frame.cancelled.store(true, Ordering::Release);
    }
}

fn live_registry(registry: &RegistryRef, key: &ContractKey) -> ContractResult<Arc<RegistrySnapshot>> {
    registry
        .upgrade()
        .map(|registry| registry.load_full())
        .ok_or_else(|| unavailable(key))
}

fn bad_selector() -> Vec<u8> {
    wire_error(Box::new(Diagnostic::new(
        DiagnosticPhase::Invoke,
        DiagnosticCode::InvalidPayload,
        "invalid service method selector",
    )))
}

fn wire_error(error: Box<Diagnostic>) -> Vec<u8> {
    serde_json::to_vec(error.as_ref()).expect("serializable service diagnostic")
}

impl RegistrySnapshot {
    pub(crate) fn announce_service_availability(&self, registry: &Arc<ArcSwap<Self>>, on_fault: GuestFaultHandler) {
        for worker in self.native.values() {
            worker.watch_availability(registry);
        }
        for (id, worker) in &self.guests {
            worker.watch_services(ServiceWatch {
                on_fault: on_fault.clone(),
                registry: Arc::downgrade(registry),
                consumer: self.lease(id).expect("published worker has a generation lease"),
            });
        }
    }

    fn resolve_service_method(
        &self,
        consumer: &ExtensionLease,
        key: &ContractKey,
        method: &LocalId,
    ) -> ContractResult<Option<PublishedServiceMethod>> {
        let package = self.current_published_package(consumer, key)?;
        let binding = service_binding(package, key, method)?;
        let publisher = match &binding.target {
            Some(BindingTarget::Package { selection }) => selection,
            None if !binding.required => return Ok(None),
            _ => return Err(unavailable(key)),
        };
        let publisher = self.lease(&publisher.package).ok_or_else(|| unavailable(key))?;
        let handle = PublishedServiceMethod {
            generation: None,
            key: key.clone(),
            method: method.clone(),
            consumer: consumer.clone(),
            publisher,
        };
        match self.service_method(&handle) {
            Ok(_) => Ok(Some(handle)),
            Err(error) if !binding.required && error.code == DiagnosticCode::Unavailable => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn resolve_nested_service_method(
        &self,
        consumer: &ExtensionLease,
        key: &ContractKey,
        method: &LocalId,
    ) -> ContractResult<Option<PublishedServiceMethod>> {
        let handle = self.resolve_service_method(consumer, key, method)?;
        if handle.is_some()
            && self
                .plan()
                .and_then(|plan| plan.service(key))
                .is_some_and(|service| service.descriptor.effect != ServiceEffect::ReadOnly)
        {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                key,
                "this service requires explicit local authority",
            ));
        }
        Ok(handle)
    }

    fn service_method(
        &self,
        handle: &PublishedServiceMethod,
    ) -> ContractResult<(&ResolvedService, &ServiceMethod, &GuestWire, ServiceWorker<'_>)> {
        let key = &handle.key;
        let consumer = self.current_published_package(&handle.consumer, key)?;
        let publisher = self.current_published_package(&handle.publisher, key)?;
        let binding = service_binding(consumer, key, &handle.method)?;
        let service = self
            .plan()
            .and_then(|plan| plan.service(key))
            .ok_or_else(|| unavailable(key))?;
        if service.publisher != publisher.selection
            || !matches!(&binding.target, Some(BindingTarget::Package { selection }) if selection == &publisher.selection)
        {
            return Err(unavailable(key));
        }
        let method = service
            .descriptor
            .method(&handle.method)
            .ok_or_else(|| unavailable(key))?;
        if !consumer
            .grants
            .iter()
            .any(|grant| grant.kind == PermissionKind::Service && grant.scope == method.scope)
        {
            return Err(service_error(
                service,
                DiagnosticPhase::Invoke,
                DiagnosticCode::PermissionDenied,
                "caller lacks the approved service method scope",
            ));
        }
        let prepared = self
            .published
            .services
            .get(key)
            .and_then(|service| service.methods.get(&handle.method))
            .ok_or_else(|| unavailable(key))?;
        let worker = match service.descriptor.execution {
            ServiceExecution::QuickJs => self
                .guests
                .get(&publisher.selection.package)
                .filter(|worker| worker.is_live())
                .map(|worker| ServiceWorker::Guest(worker)),
            ServiceExecution::NativeHelper => self
                .native
                .get(&publisher.selection.package)
                .map(|worker| ServiceWorker::Native(worker)),
        }
        .ok_or_else(|| unavailable(key))?;
        if self
            .guests
            .get(&consumer.selection.package)
            .is_some_and(|worker| !worker.is_live())
        {
            return Err(unavailable(key));
        }
        Ok((service, method, prepared, worker))
    }
}

fn service_binding<'a>(
    consumer: &'a ResolvedPackage,
    key: &ContractKey,
    method: &LocalId,
) -> ContractResult<&'a ResolvedBinding> {
    consumer.service_binding(key)
        .filter(|binding| matches!(&binding.requirement, BindingRequirement::Service { service } if service.methods.contains(method)))
        .ok_or_else(|| diagnostic(DiagnosticPhase::Invoke, DiagnosticCode::PermissionDenied, key, "caller did not declare this service method"))
}

fn annotate_method(
    mut error: Box<Diagnostic>,
    service: &ResolvedService,
    method: &ServiceMethod,
    field: &str,
) -> Box<Diagnostic> {
    error.package = Some(service.publisher.package.clone());
    error.declaration = Some(service.descriptor.key.to_string());
    error
        .details
        .path
        .insert_str(0, &format!("/methods/{}/{field}", method.id));
    error
}

fn service_error(
    service: &ResolvedService,
    phase: DiagnosticPhase,
    code: DiagnosticCode,
    message: &str,
) -> Box<Diagnostic> {
    let mut diagnostic = diagnostic(phase, code, &service.descriptor.key, message);
    diagnostic.package = Some(service.publisher.package.clone());
    diagnostic
}

fn unavailable(key: &ContractKey) -> Box<Diagnostic> {
    diagnostic(
        DiagnosticPhase::Invoke,
        DiagnosticCode::Unavailable,
        key,
        "published service method is unavailable",
    )
}
