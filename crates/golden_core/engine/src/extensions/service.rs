use super::*;
use crate::application::ProductionRuntime;

pub(crate) type PublishedServices = BTreeMap<ContractKey, Arc<PreparedService>>;

pub(crate) struct PreparedService {
    publisher: PackageSelection,
    methods: BTreeMap<LocalId, GuestWire>,
}

/// A checked service method bound to the exact calling and publishing generations.
pub struct PublishedServiceMethod {
    key: ContractKey,
    method: LocalId,
    consumer: ExtensionLease,
    publisher: ExtensionLease,
}

pub(crate) fn prepare_services(base: &RegistrySnapshot, plan: &ResolutionPlan) -> ContractResult<PublishedServices> {
    let mut entries = BTreeMap::new();
    let mut registrations = 0;
    for service in &plan.services {
        let descriptor = &service.descriptor;
        let key = &descriptor.key;
        registrations += 1 + descriptor.methods.len();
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
        let registry = self.extension_registry();
        let (service, method, wire, worker) = registry.service_method(handle)?;
        if input.len() > method.budget.max_input_bytes as usize {
            return Err(service_error(
                service,
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidPayload,
                "service input exceeds the method budget",
            ));
        }
        wire.0
            .decode(input)
            .map_err(|error| annotate_method(error, service, method, "input"))?;
        // The worker accounts for the provider and host. Account for the distinct caller as well.
        let _caller = if handle.consumer.same(&handle.publisher) {
            None
        } else {
            Some(
                handle
                    .consumer
                    .reserve_request(input.len() + method.budget.max_output_bytes as usize)?,
            )
        };
        handle.consumer.check()?;
        handle.publisher.check()?;
        let output = worker.invoke_service(method.handler.as_str(), input.to_vec(), method.budget);
        handle.consumer.check()?;
        handle.publisher.check()?;
        let output = output.map_err(|error| annotate_method(error, service, method, "output"))?;
        let value = wire
            .1
            .decode(&output)
            .map_err(|error| annotate_method(error, service, method, "output"))?;
        self.extension_registry().service_method(handle)?;
        Ok(value)
    }
}

impl RegistrySnapshot {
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
            key: key.clone(),
            method: method.clone(),
            consumer: consumer.clone(),
            publisher,
        };
        self.service_method(&handle)?;
        Ok(Some(handle))
    }

    fn service_method(
        &self,
        handle: &PublishedServiceMethod,
    ) -> ContractResult<(&ResolvedService, &ServiceMethod, &GuestWire, &guest::GuestWorker)> {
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
        let worker = self
            .guests
            .get(&publisher.selection.package)
            .filter(|worker| worker.is_live())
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
