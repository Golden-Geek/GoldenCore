use std::{
    any::Any,
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    marker::PhantomData,
    sync::{Arc, Mutex},
};

pub use golden_extensions::*;

/// Host-mediated structured generation for package-owned services.
pub mod ai;
pub use ai::{ReviewedServiceCancellation, ReviewedServiceMethods, ReviewedServiceSession};

use crate::{app::ProjectLifecycle, engine::Engine, node::Node};
use serde::{Serialize, de::DeserializeOwned};

mod native_schema;
pub use native_schema::NativeSchema;
mod live;
pub use live::ExtensionLease;
mod authored;
mod commands;
pub(crate) mod device_broker;
pub use device_broker::{DeviceAccess, DeviceConnection, DeviceEndpoint, DeviceWrite, DeviceWriteGuard};
pub(crate) mod file_broker;
pub use file_broker::FileRootAccess;
pub(crate) mod network_broker;
pub use network_broker::{HttpEndpoint, HttpMethod};
pub(crate) mod guest;
mod modifiers;
mod prepared;
mod project_choices;
mod published;
mod service;
mod view;
pub use authored::structural;
pub use authored::{AUTHORED_ITEM_KIND, AuthoredFieldValue, AuthoredRowValues, PreparedAuthoredType};
pub(crate) use authored::{AUTHORED_ROW_KIND, AUTHORED_ROW_TYPE, AuthoredRows, collection_row_item};
pub(crate) use commands::{PreparedPackageCommand, command_diagnostic, prepare_package_commands};
pub(crate) use modifiers::{
    DecisionModifiers, modifier_selection_changed, modifier_selections, validate_modifier_candidate,
};
pub(crate) use prepared::prepare_module_contributions;
pub use prepared::{ContributionInput, PreparedContribution, PreparedDecision};
pub(crate) use published::prepare_published_decisions;
pub use published::{PublishedDecision, PublishedDecisionDescription};
pub use service::{DecisionRecord, PublishedServiceCall, PublishedServiceMethod};
pub(crate) use service::{GuestFaultHandler, prepare_services};
pub(crate) use view::{PreparedView, prepare_views};

/// A terminal guest error can itself cause a generation change before the
/// caller receives the error. Successful replies still require a live lease.
pub(crate) fn is_guest_fault(issue: &Diagnostic) -> bool {
    matches!(issue.code, DiagnosticCode::GuestFault | DiagnosticCode::Timeout)
}

type Opaque = Box<dyn Any + Send + Sync>;
type Signature<I, O> = (NativeSchema<I>, NativeSchema<O>);
type NativeHandler<I, O> = Box<dyn Fn(I) -> Result<O, String> + Send + Sync>;
type GuestWire = (CompiledSchema, CompiledSchema);

fn annotate_guest_error(binding: &ResolvedContribution, mut error: Box<Diagnostic>) -> Box<Diagnostic> {
    error.package = Some(binding.package.package.clone());
    error.declaration = Some(binding.key.implementation.to_string());
    error
}

fn prepare_guest_input(
    binding: &ResolvedContribution,
    schema: &CompiledSchema,
    input: Cow<'_, [u8]>,
    decode: impl Fn(&CompiledSchema, &[u8]) -> ContractResult<serde_json::Value>,
    budget: FeatureBudget,
) -> ContractResult<Vec<u8>> {
    if input.len() > budget.max_input_bytes as usize {
        return Err(diagnostic(
            DiagnosticPhase::Invoke,
            DiagnosticCode::InvalidPayload,
            &binding.key.contract,
            "extension input exceeds the feature budget",
        ));
    }
    let annotate = |error| annotate_guest_error(binding, error);
    if schema.is_packed() {
        schema
            .check_packed_bytes(&input, budget.max_input_bytes)
            .map_err(annotate)?;
    } else {
        let value = decode(schema, &input).map_err(annotate)?;
        if binding.declaration.execution_class() == Some(ExecutionClass::Wasm) {
            return canonical_bytes(&value).map_err(annotate);
        }
    }
    Ok(input.into_owned())
}

fn decode_guest_output(
    binding: &ResolvedContribution,
    schema: &CompiledSchema,
    output: &[u8],
    decode: impl Fn(&CompiledSchema, &[u8]) -> ContractResult<serde_json::Value>,
    budget: FeatureBudget,
    deadline: std::time::Instant,
) -> ContractResult<serde_json::Value> {
    let annotate = |error| annotate_guest_error(binding, error);
    let wasm = binding.declaration.execution_class() == Some(ExecutionClass::Wasm);
    let value = if schema.is_packed() {
        schema
            .decode_packed(output, budget.max_output_bytes)
            .map_err(annotate)?
    } else {
        let value = decode(schema, output).map_err(annotate)?;
        if wasm && canonical_bytes(&value).map_err(annotate)? != output {
            return Err(annotate(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidPayload,
                &binding.key.contract,
                "Wasm output is not canonical JSON",
            )));
        }
        value
    };
    if wasm && std::time::Instant::now() >= deadline {
        return Err(annotate(diagnostic(
            DiagnosticPhase::Invoke,
            DiagnosticCode::Timeout,
            &binding.key.contract,
            "Wasm output did not finish validation before the deadline",
        )));
    }
    Ok(value)
}

/// Checked declarations and bindings available to one package's catalog contribution.
pub struct ExtensionCatalogContext<'a> {
    pub(crate) package: &'a PackageId,
    pub(crate) artifact: &'a PackageArtifact,
    pub(crate) authored: &'a BTreeMap<QualifiedId, Arc<PreparedAuthoredType>>,
    pub(crate) plan: &'a ResolutionPlan,
    pub(crate) views: &'a view::PublishedViews,
    pub(crate) embedded_types: &'a Mutex<BTreeSet<QualifiedId>>,
}

impl ExtensionCatalogContext<'_> {
    /// The exact package archive contributing this catalog item.
    pub fn artifact(&self) -> &PackageArtifact {
        self.artifact
    }

    /// Resolves a settings declaration owned by the contributing package.
    pub fn authored_type(&self, id: &QualifiedId) -> Option<Arc<PreparedAuthoredType>> {
        if id.owner().as_str() != self.package.as_str() {
            return None;
        }
        self.authored.get(id).cloned()
    }

    /// Resolves a package schema that the contribution embeds in its own objects.
    /// The schema stays available for typed instantiation and editing, and gets
    /// no standalone catalog entry.
    pub fn embedded_authored_type(&self, id: &QualifiedId) -> Option<Arc<PreparedAuthoredType>> {
        let authored = self.authored_type(id)?;
        self.embedded_types
            .lock()
            .expect("embedded authored type selection poisoned")
            .insert(id.clone());
        Some(authored)
    }

    /// Looks up a binding admitted from the contributing package.
    pub fn contribution(&self, contract: &ContractKey, id: &QualifiedId) -> Option<&ResolvedContribution> {
        self.plan.contributions.iter().find(|entry| {
            entry.key.contract == *contract && entry.key.implementation == *id && entry.package.package == *self.package
        })
    }

    /// Looks up an editor declared by the contributing package. Runtime access
    /// still depends on the view's active permission grants.
    pub fn view(&self, id: &QualifiedId) -> Option<&ExtensionViewDeclaration> {
        self.views
            .get(id)
            .filter(|view| view.package == *self.package)
            .map(|view| view.declaration.as_ref())
    }
}

#[derive(Default)]
pub(crate) struct PublishedRoutes {
    pub(crate) decisions: published::PublishedDecisions,
    pub(crate) services: service::PublishedServices,
    pub(crate) views: view::PublishedViews,
    pub(crate) modules: prepared::PreparedModules,
    pub(crate) commands: commands::PreparedPackageCommands,
}

struct ContractEntry {
    advertised: HostContract,
    signature: Option<Opaque>,
    implementations: BTreeMap<QualifiedId, Opaque>,
    catalog: bool,
    module_prepare: Option<prepared::Prepare>,
    guest_wire: Option<GuestWire>,
    modifier_adapter: Option<Opaque>,
    project_choice_path: Option<Vec<LocalId>>,
}

/// The immutable host export and typed native dispatch table.
pub struct RegistrySnapshot {
    description: Arc<HostDescription>,
    contracts: Arc<BTreeMap<ContractKey, ContractEntry>>,
    item_commands: Arc<BTreeMap<QualifiedId, commands::RegisteredItemCommand>>,
    published: PublishedRoutes,
    pub(crate) epoch: WireCounter,
    pub(crate) plan: Option<ResolutionPlan>,
    pub(crate) leases: BTreeMap<PackageId, ExtensionLease>,
    pub(crate) blueprints: Vec<crate::blueprints::BlueprintId>,
    pub(crate) authored: BTreeMap<QualifiedId, Arc<PreparedAuthoredType>>,
    pub(crate) guests: BTreeMap<PackageId, Arc<guest::GuestWorker>>,
    pub(crate) native: BTreeMap<PackageId, Arc<crate::application::NativeWorker>>,
}

impl RegistrySnapshot {
    /// Serializable offline description of this host configuration.
    pub fn description(&self) -> &HostDescription {
        &self.description
    }

    /// Stamp of the committed catalog and dispatch snapshot.
    pub fn epoch(&self) -> WireCounter {
        self.epoch
    }

    /// Admitted dependency graph of the published package generations.
    pub fn plan(&self) -> Option<&ResolutionPlan> {
        self.plan.as_ref()
    }

    /// Captures a generation lease from this exact snapshot.
    pub fn lease(&self, package: &PackageId) -> Option<ExtensionLease> {
        self.leases.get(package).cloned()
    }

    pub(crate) fn is_catalog(&self, key: &ContractKey) -> bool {
        self.contracts.get(key).is_some_and(|entry| entry.catalog)
    }

    pub(crate) fn accepts_guest_decision(&self, key: &ContractKey) -> bool {
        self.contracts.get(key).is_some_and(|entry| entry.guest_wire.is_some())
    }

    pub(crate) fn accepts_guest_modifier(&self, key: &ContractKey) -> bool {
        self.contracts
            .get(key)
            .is_some_and(|entry| entry.modifier_adapter.is_some())
    }

    fn guest_binding(
        &self,
        key: &ContractKey,
        implementation: &QualifiedId,
    ) -> Option<(&ResolvedContribution, &guest::GuestWorker)> {
        let binding = self.plan()?.contributions.iter().find(|binding| {
            &binding.key.contract == key
                && &binding.key.implementation == implementation
                && matches!(
                    binding.declaration.kind,
                    Participation::Provide | Participation::Replace
                )
        })?;
        let worker = self.guests.get(&binding.package.package)?;
        worker.is_live().then_some((binding, worker))
    }

    fn choose(&self, entry: &ContractEntry, request: ChoiceRequest<'_>) -> DecisionChoice {
        let descriptor = &entry.advertised.descriptor;
        resolve_implementation(descriptor, request, |implementation| {
            if entry.implementations.contains_key(implementation) {
                return Some(true);
            }
            if entry.is_prepared_decision() {
                return self
                    .live_prepared_binding(&descriptor.key, implementation)
                    .then_some(false);
            }
            self.guest_binding(&descriptor.key, implementation).map(|_| false)
        })
    }

    pub(crate) fn select_decision<I: 'static, O: 'static>(
        &self,
        key: &ContractKey,
        request: ChoiceRequest<'_>,
    ) -> ContractResult<DecisionChoice> {
        let feature = self.decision::<I, O>(key)?;
        let choice = self.choose(feature.entry, request);
        if choice.effective.is_none() {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                key,
                "requested implementation or default is unavailable",
            ));
        }
        Ok(choice)
    }

    pub(crate) fn invoke_resolved<I: Serialize + 'static, O: DeserializeOwned + 'static>(
        &self,
        key: &ContractKey,
        choice: DecisionChoice,
        input: I,
        modifiers: &DecisionModifiers,
    ) -> ContractResult<DecisionResult<O>> {
        let feature = self.decision::<I, O>(key)?;
        let descriptor = &feature.entry.advertised.descriptor;
        let deadline = self::guest::request_deadline(descriptor.budget);
        if modifiers.is_empty() {
            return self.invoke_provider(feature, choice, input, deadline);
        }
        self.invoke_composed(feature, choice, input, modifiers, deadline)
    }

    fn invoke_provider<I: Serialize + 'static, O: DeserializeOwned + 'static>(
        &self,
        feature: FeatureHandle<'_, I, O>,
        choice: DecisionChoice,
        input: I,
        deadline: std::time::Instant,
    ) -> ContractResult<DecisionResult<O>> {
        let descriptor = &feature.entry.advertised.descriptor;
        let key = &descriptor.key;
        let implementation = choice.effective.ok_or_else(|| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                key,
                "requested implementation or default is unavailable",
            )
        })?;
        if feature.entry.implementations.contains_key(&implementation) {
            let mut result = feature.invoke_keyed(&implementation, input)?;
            result.requested = choice.requested;
            result.status = choice.status;
            return Ok(result);
        }
        feature
            .signature
            .0
            .validate(&input)
            .map_err(|error| annotate(error, descriptor, "input"))?;
        let wire = feature
            .entry
            .guest_wire
            .as_ref()
            .expect("prepared guest has wire schemas");
        let encoding_error = |_| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidPayload,
                key,
                "extension input could not be encoded",
            )
        };
        let input = if wire.0.is_packed() {
            let value = serde_json::to_value(input).map_err(encoding_error)?;
            wire.0.encode_packed(&value, descriptor.budget.max_input_bytes)?
        } else {
            serde_json::to_vec(&input).map_err(encoding_error)?
        };
        let output = self.invoke_guest_wire(
            descriptor,
            wire,
            &implementation,
            Cow::Owned(input),
            CompiledSchema::decode,
            deadline,
        )?;
        let output: O = serde_json::from_value(output).map_err(|_| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidPayload,
                key,
                "extension result differs from the native result type",
            )
        })?;
        feature
            .signature
            .1
            .validate(&output)
            .map_err(|error| annotate(error, descriptor, "output"))?;
        Ok(DecisionResult {
            implementation,
            requested: choice.requested,
            status: choice.status,
            output,
        })
    }

    fn invoke_guest_wire(
        &self,
        descriptor: &ContractDescriptor,
        (input_schema, output_schema): &GuestWire,
        implementation: &QualifiedId,
        input: Cow<'_, [u8]>,
        decode: impl Fn(&CompiledSchema, &[u8]) -> ContractResult<serde_json::Value>,
        deadline: std::time::Instant,
    ) -> ContractResult<serde_json::Value> {
        let key = &descriptor.key;
        let (binding, worker) = self.guest_binding(key, implementation).ok_or_else(|| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                key,
                "selected extension behavior is unavailable",
            )
        })?;
        self.invoke_checked_guest(
            binding,
            worker,
            (input_schema, output_schema),
            input,
            decode,
            descriptor.budget,
            deadline,
        )
    }

    fn invoke_checked_guest(
        &self,
        binding: &ResolvedContribution,
        worker: &guest::GuestWorker,
        (input_schema, output_schema): (&CompiledSchema, &CompiledSchema),
        input: Cow<'_, [u8]>,
        decode: impl Fn(&CompiledSchema, &[u8]) -> ContractResult<serde_json::Value>,
        budget: FeatureBudget,
        deadline: std::time::Instant,
    ) -> ContractResult<serde_json::Value> {
        let annotate = |error| annotate_guest_error(binding, error);
        let lease = self
            .lease(&binding.package.package)
            .expect("prepared guest has a lease");
        lease.check().map_err(annotate)?;
        let payload = prepare_guest_input(binding, input_schema, input, &decode, budget)?;
        let output = worker.invoke_before(&binding.declaration, payload, budget, deadline);
        if !output.as_ref().is_err_and(|issue| is_guest_fault(issue)) {
            lease.check().map_err(annotate)?;
        }
        let value = decode_guest_output(
            binding,
            output_schema,
            &output.map_err(annotate)?,
            decode,
            budget,
            deadline,
        )?;
        lease.check().map_err(annotate)?;
        Ok(value)
    }

    pub(crate) fn with_publication(
        &self,
        epoch: WireCounter,
        plan: ResolutionPlan,
        leases: BTreeMap<PackageId, ExtensionLease>,
        blueprints: Vec<crate::blueprints::BlueprintId>,
        authored: BTreeMap<QualifiedId, Arc<PreparedAuthoredType>>,
        guests: BTreeMap<PackageId, Arc<guest::GuestWorker>>,
        native: BTreeMap<PackageId, Arc<crate::application::NativeWorker>>,
        published: PublishedRoutes,
    ) -> Self {
        Self {
            description: self.description.clone(),
            contracts: self.contracts.clone(),
            item_commands: self.item_commands.clone(),
            published,
            epoch,
            plan: Some(plan),
            leases,
            blueprints,
            authored,
            guests,
            native,
        }
    }

    pub(crate) fn without_revoked_generations(&self, epoch: WireCounter, plan: ResolutionPlan) -> Self {
        let kept = |id: &PackageId| plan.active.contains_key(id);
        let contributions: BTreeSet<_> = plan.contributions.iter().map(|entry| &entry.key).collect();
        let blueprints: std::collections::HashSet<_> = plan
            .contributions
            .iter()
            .map(|entry| extension_blueprint_id(&entry.key.implementation))
            .collect();
        Self {
            description: self.description.clone(),
            contracts: self.contracts.clone(),
            item_commands: self.item_commands.clone(),
            published: PublishedRoutes {
                commands: self.published.commands.keeping(kept),
                decisions: self
                    .published
                    .decisions
                    .iter()
                    .filter(|(key, _)| plan.features.iter().any(|entry| &entry.descriptor.key == *key))
                    .map(|(key, decision)| (key.clone(), decision.clone()))
                    .collect(),
                services: self
                    .published
                    .services
                    .iter()
                    .filter(|(key, _)| plan.services.iter().any(|entry| &entry.descriptor.key == *key))
                    .map(|(key, service)| (key.clone(), service.clone()))
                    .collect(),
                views: self
                    .published
                    .views
                    .iter()
                    .filter(|(_, view)| kept(&view.package))
                    .map(|(id, view)| (id.clone(), view.clone()))
                    .collect(),
                modules: self
                    .published
                    .modules
                    .iter()
                    .filter(|(key, _)| contributions.contains(*key))
                    .map(|(key, module)| (key.clone(), module.clone()))
                    .collect(),
            },
            epoch,
            leases: self
                .leases
                .iter()
                .filter(|(id, _)| kept(id))
                .map(|(id, lease)| (id.clone(), lease.clone()))
                .collect(),
            blueprints: self
                .blueprints
                .iter()
                .filter(|id| {
                    if id.as_str().starts_with("extensions::authored::") {
                        extension_blueprint_package(id).is_some_and(|id| kept(&id))
                    } else {
                        blueprints.contains(*id)
                    }
                })
                .cloned()
                .collect(),
            authored: self
                .authored
                .iter()
                .filter(|(id, _)| id.owner().as_str().parse::<PackageId>().is_ok_and(|id| kept(&id)))
                .map(|(id, definition)| (id.clone(), definition.clone()))
                .collect(),
            guests: self
                .guests
                .iter()
                .filter(|(id, _)| kept(id))
                .map(|(id, worker)| (id.clone(), worker.clone()))
                .collect(),
            native: self
                .native
                .iter()
                .filter(|(id, _)| kept(id))
                .map(|(id, worker)| (id.clone(), worker.clone()))
                .collect(),
            plan: Some(plan),
        }
    }

    /// Captures the exact native implementation keys for a resolution snapshot.
    pub fn builtin_implementations(&self) -> impl Iterator<Item = ImplementationKey> + '_ {
        self.contracts.iter().flat_map(|(contract, entry)| {
            entry
                .implementations
                .keys()
                .map(move |implementation| ImplementationKey {
                    contract: contract.clone(),
                    implementation: implementation.clone(),
                })
        })
    }

    /// Looks up a decision and checks the caller's Rust input and output types
    /// against its registered signature. The handle borrows this exact snapshot.
    pub fn decision<I: 'static, O: 'static>(&self, key: &ContractKey) -> ContractResult<FeatureHandle<'_, I, O>> {
        let entry = self.contracts.get(key).ok_or_else(|| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                key,
                "decision is unavailable",
            )
        })?;
        if let ContractAvailability::Unavailable { reason } = &entry.advertised.availability {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                key,
                reason,
            ));
        }
        let signature = signature::<I, O>(entry, DiagnosticPhase::Invoke)?;
        Ok(FeatureHandle {
            registry: self,
            entry,
            signature,
        })
    }
}

/// A Rust signature bound to a contract key during host composition.
pub struct DecisionKey<I, O> {
    key: ContractKey,
    signature: PhantomData<fn(I) -> O>,
}

/// A typed decision in an immutable registry snapshot.
pub struct FeatureHandle<'a, I, O> {
    registry: &'a RegistrySnapshot,
    entry: &'a ContractEntry,
    signature: &'a Signature<I, O>,
}

/// One pure decision result and the exact implementation that produced it.
pub struct DecisionResult<O> {
    /// Effective implementation key within this decision.
    pub implementation: QualifiedId,
    /// Stored choice, or the key supplied by a keyed caller.
    pub requested: Option<QualifiedId>,
    /// Route resolution before the handler ran.
    pub status: ChoiceStatus,
    /// Validated proposal for the caller's own domain checks and commit.
    pub output: O,
}

impl<I: 'static, O: 'static> FeatureHandle<'_, I, O> {
    /// Available native implementations in stable key order.
    pub fn candidates(&self) -> impl Iterator<Item = &QualifiedId> {
        self.entry.implementations.keys()
    }

    /// Currently available routes, including guest routes requiring deferred invocation.
    pub fn available_candidates(&self) -> BTreeSet<&QualifiedId> {
        let key = &self.entry.advertised.descriptor.key;
        self.candidates()
            .chain(self.registry.plan().into_iter().flat_map(|plan| {
                plan.contributions
                    .iter()
                    .filter(|binding| {
                        &binding.key.contract == key
                            && self.registry.guest_binding(key, &binding.key.implementation).is_some()
                    })
                    .map(|binding| &binding.key.implementation)
            }))
            .collect()
    }

    /// Evaluates the requested implementation or the declared default.
    /// The caller still owns domain validation and any subsequent edit.
    pub fn invoke(&self, requested: Option<&QualifiedId>, input: I) -> ContractResult<DecisionResult<O>> {
        self.invoke_choice(ChoiceRequest::Selected(requested), input)
    }

    /// Evaluates an explicit key, returning unavailable if that key is absent.
    pub fn invoke_keyed(&self, implementation: &QualifiedId, input: I) -> ContractResult<DecisionResult<O>> {
        self.invoke_choice(ChoiceRequest::Keyed(implementation), input)
    }

    fn invoke_choice(&self, request: ChoiceRequest<'_>, input: I) -> ContractResult<DecisionResult<O>> {
        let descriptor = &self.entry.advertised.descriptor;
        let choice = self.registry.choose(self.entry, request);
        let implementation = choice.effective.ok_or_else(|| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                &descriptor.key,
                "requested implementation or default is unavailable",
            )
        })?;
        let handler = self.entry.implementations.get(&implementation).ok_or_else(|| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unsupported,
                &descriptor.key,
                "selected extension behavior requires deferred production invocation",
            )
        })?;
        let Some(handler) = handler.downcast_ref::<NativeHandler<I, O>>() else {
            return Err(wrong_signature(DiagnosticPhase::Invoke, &descriptor.key));
        };
        let (input_schema, output_schema) = self.signature;
        input_schema
            .validate(&input)
            .map_err(|error| annotate(error, descriptor, "input"))?;
        let output = handler(input).map_err(|message| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Rejected,
                &descriptor.key,
                message,
            )
        })?;
        output_schema
            .validate(&output)
            .map_err(|error| annotate(error, descriptor, "output"))?;
        Ok(DecisionResult {
            implementation,
            requested: choice.requested,
            status: choice.status,
            output,
        })
    }
}

struct DraftRegistry {
    limits: SchemaLimits,
    classes: BTreeSet<ExecutionClass>,
    contracts: BTreeMap<ContractKey, ContractEntry>,
    item_commands: BTreeMap<QualifiedId, commands::RegisteredItemCommand>,
    registrations: usize,
}

/// Registration scope for one trusted Golden module or application.
pub struct ExtensionBuilder<'a> {
    owner: &'a Namespace,
    registry: &'a mut DraftRegistry,
}

impl ExtensionBuilder<'_> {
    /// Exposes a declarative contribution schema prepared into ordinary catalog
    /// blueprints by the owning app.
    pub fn catalog(&mut self, descriptor: ContractDescriptor) -> ContractResult<()> {
        let key = descriptor.key.clone();
        if descriptor.cardinality != Cardinality::Multiple
            || descriptor.participation != [Participation::Contribute].into()
            || descriptor.classes != [ExecutionClass::Rust].into()
            || descriptor.contribution.is_none()
            || descriptor.default_implementation.is_some()
            || descriptor.selection != SelectionScope::None
        {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                &key,
                "declarative catalog requires a native contribution schema and no selected implementation",
            ));
        }
        self.insert(descriptor, ContractAvailability::Available, None)?;
        self.registry
            .contracts
            .get_mut(&key)
            .expect("catalog was registered")
            .catalog = true;
        Ok(())
    }

    /// Declares a pure, typed Rust decision and validates its exported shape.
    pub fn decision<I: 'static, O: 'static>(
        &mut self,
        descriptor: ContractDescriptor,
        input: NativeSchema<I>,
        output: NativeSchema<O>,
    ) -> ContractResult<DecisionKey<I, O>> {
        let key = descriptor.key.clone();
        if !descriptor.classes.is_subset(&self.registry.classes) {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::Unsupported,
                &key,
                "decision requires an execution class unavailable in this host",
            ));
        }
        if descriptor.cardinality != Cardinality::Single
            || descriptor
                .participation
                .is_disjoint(&[Participation::Provide, Participation::Replace].into())
            || !descriptor.classes.contains(&ExecutionClass::Rust)
            || &descriptor.input != input.document()
            || &descriptor.output != output.document()
        {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                &key,
                "decision requires a single Rust proposal route with matching input and output schemas",
            ));
        }
        self.insert(
            descriptor,
            ContractAvailability::Available,
            Some(Box::new((input, output))),
        )?;
        Ok(DecisionKey {
            key,
            signature: PhantomData,
        })
    }

    /// Includes a known contract in the host export with its availability reason.
    pub fn unavailable(&mut self, descriptor: ContractDescriptor, reason: impl Into<String>) -> ContractResult<()> {
        self.insert(
            descriptor,
            ContractAvailability::Unavailable { reason: reason.into() },
            None,
        )
    }

    /// Registers one pure bounded native implementation. Handlers receive data
    /// only and must finish without waiting or performing external effects.
    pub fn builtin<I: 'static, O: 'static>(
        &mut self,
        decision: &DecisionKey<I, O>,
        id: QualifiedId,
        run: impl Fn(I) -> Result<O, String> + Send + Sync + 'static,
    ) -> ContractResult<()> {
        let key = &decision.key;
        require_registration_capacity(self.registry.registrations, key)?;
        let contract = self.registry.contracts.get_mut(key).ok_or_else(|| {
            diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                key,
                "unknown decision registration",
            )
        })?;
        if &contract.advertised.descriptor.owner != self.owner || !self.owner.contains(id.owner()) {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                key,
                "built-in implementation is outside the registration owner's namespace",
            ));
        }
        signature::<I, O>(contract, DiagnosticPhase::Prepare)?;
        match contract.implementations.entry(id) {
            Entry::Occupied(occupied) => {
                return Err(diagnostic(
                    DiagnosticPhase::Prepare,
                    DiagnosticCode::Conflict,
                    key,
                    format!("duplicate implementation {}", occupied.key()),
                ));
            }
            Entry::Vacant(slot) => {
                let handler: NativeHandler<I, O> = Box::new(run);
                slot.insert(Box::new(handler));
            }
        }
        self.registry.registrations += 1;
        Ok(())
    }

    fn insert(
        &mut self,
        descriptor: ContractDescriptor,
        availability: ContractAvailability,
        signature: Option<Opaque>,
    ) -> ContractResult<()> {
        let key = &descriptor.key;
        require_registration_capacity(self.registry.registrations, key)?;
        if &descriptor.owner != self.owner {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                key,
                format!("contract owner does not match registration scope {}", self.owner),
            ));
        }
        descriptor.check(self.registry.limits).map_err(|mut error| {
            error.phase = DiagnosticPhase::Prepare;
            error
        })?;
        let guest_wire = if signature.is_some() && descriptor.classes.iter().any(|class| class.uses_guest_wire()) {
            Some((
                descriptor.input.clone().compile_with_limits(self.registry.limits)?,
                descriptor.output.clone().compile_with_limits(self.registry.limits)?,
            ))
        } else {
            None
        };
        let Entry::Vacant(slot) = self.registry.contracts.entry(key.clone()) else {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::Conflict,
                key,
                "duplicate contract key",
            ));
        };
        slot.insert(ContractEntry {
            advertised: HostContract {
                descriptor,
                availability,
            },
            signature,
            implementations: BTreeMap::new(),
            catalog: false,
            module_prepare: None,
            guest_wire,
            modifier_adapter: None,
            project_choice_path: None,
        });
        self.registry.registrations += 1;
        Ok(())
    }
}

/// Scopes explicitly enabled module registrations before app registrations.
pub struct ModuleExtensions<'a> {
    app: &'a Namespace,
    registry: &'a mut DraftRegistry,
}

impl ModuleExtensions<'_> {
    /// Registers a module-owned prepared contribution and advertises its execution class.
    /// Call only from the host configuration that provides the matching runtime backend.
    pub fn prepared_contribution<T: Send + Sync + 'static>(
        &mut self,
        descriptor: ContractDescriptor,
        prepare: impl Fn(ContributionInput<'_>) -> ContractResult<T> + Send + Sync + 'static,
    ) -> ContractResult<()> {
        let key = descriptor.key.clone();
        let class = descriptor.classes.first().copied();
        if descriptor.classes.len() != 1
            || !matches!(class, Some(ExecutionClass::Video | ExecutionClass::Audio))
            || descriptor.cardinality != Cardinality::Multiple
            || descriptor.participation != [Participation::Contribute].into()
            || descriptor.contribution.is_none()
            || descriptor.default_implementation.is_some()
            || descriptor.selection != SelectionScope::None
            || descriptor.preparation != PreparationPolicy::Prepare
        {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                &key,
                "module preparation requires one media execution class and a contribution schema",
            ));
        }
        self.register_preparation(descriptor, None, prepare)
    }

    /// Registers a module decision whose selected value is prepared before sampling.
    /// The registered default is a native fallback value.
    pub fn prepared_decision<T: Send + Sync + 'static>(
        &mut self,
        descriptor: ContractDescriptor,
        builtin: T,
        prepare: impl Fn(ContributionInput<'_>) -> ContractResult<T> + Send + Sync + 'static,
    ) -> ContractResult<()> {
        if descriptor.classes.len() != 1
            || !descriptor
                .classes
                .first()
                .is_some_and(|class| class.uses_prepared_decision())
            || descriptor.cardinality != Cardinality::Single
            || descriptor.participation.is_empty()
            || !descriptor
                .participation
                .iter()
                .all(|mode| matches!(mode, Participation::Provide | Participation::Replace))
            || descriptor.contribution.is_none()
            || descriptor.default_implementation.is_none()
            || descriptor.selection == SelectionScope::None
            || descriptor.preparation != PreparationPolicy::Prepare
        {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                &descriptor.key,
                "prepared module decisions require a compatible class, a default, a selection scope and a contribution schema",
            ));
        }
        self.register_preparation(descriptor, Some(builtin), prepare)
    }

    fn register_preparation<T: Send + Sync + 'static>(
        &mut self,
        descriptor: ContractDescriptor,
        builtin: Option<T>,
        prepare: impl Fn(ContributionInput<'_>) -> ContractResult<T> + Send + Sync + 'static,
    ) -> ContractResult<()> {
        let owner = descriptor.owner.clone();
        let key = descriptor.key.clone();
        let class = *descriptor.classes.first().expect("checked module class");
        let default = descriptor.default_implementation.clone();
        self.register(&owner, |builder| {
            builder.insert(descriptor, ContractAvailability::Available, None)?;
            builder.registry.classes.insert(class);
            let entry = builder
                .registry
                .contracts
                .get_mut(&key)
                .expect("registered module contract");
            entry.module_prepare = Some(Box::new(move |input| prepare(input).map(|value| Arc::new(value) as _)));
            if let Some(builtin) = builtin {
                entry.implementations.insert(
                    default.expect("checked prepared default"),
                    Box::new(Arc::new(builtin) as Arc<prepared::Value>),
                );
            }
            Ok(())
        })
    }

    /// Adds the given module's contracts with an explicit namespace owner.
    pub fn register(
        &mut self,
        owner: &Namespace,
        register: impl FnOnce(&mut ExtensionBuilder<'_>) -> ContractResult<()>,
    ) -> ContractResult<()> {
        if owner == self.app {
            return Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Prepare,
                DiagnosticCode::Conflict,
                "module registration claims the application namespace",
            )));
        }
        register(&mut ExtensionBuilder {
            owner,
            registry: self.registry,
        })
    }
}

/// Builds the same host export used by the live runtime without creating
/// a project, loading preferences or executing implementations.
pub fn describe_host<T: ProjectLifecycle>() -> ContractResult<HostDescription> {
    Ok(compose::<T>()?.description.as_ref().clone())
}

pub(crate) fn compose<T: ProjectLifecycle>() -> ContractResult<RegistrySnapshot> {
    let id = T::application_id().parse::<Namespace>().map_err(|error| {
        Box::new(Diagnostic::new(
            DiagnosticPhase::Prepare,
            DiagnosticCode::InvalidContract,
            error.to_string(),
        ))
    })?;
    let mut registry = DraftRegistry {
        limits: SchemaLimits::default(),
        classes: [ExecutionClass::Rust, ExecutionClass::QuickJs].into(),
        contracts: BTreeMap::new(),
        item_commands: BTreeMap::new(),
        registrations: 0,
    };
    #[cfg(feature = "wasm-extensions")]
    registry.classes.insert(ExecutionClass::Wasm);
    if crate::application::supports_native_helpers() {
        registry.classes.insert(ExecutionClass::NativeHelper);
    }
    T::register_extension_modules(&mut ModuleExtensions {
        app: &id,
        registry: &mut registry,
    })?;
    T::register_extensions(&mut ExtensionBuilder {
        owner: &id,
        registry: &mut registry,
    })?;
    for command in registry.item_commands.values() {
        command.check_app::<T>()?;
    }
    let description = HostDescription {
        sdk_abi: SDK_ABI,
        id,
        build: T::application_version().into(),
        classes: registry.classes,
        platform: Some(HostPlatform {
            os: std::env::consts::OS
                .parse()
                .expect("Rust target OS names are valid extension identifiers"),
            arch: std::env::consts::ARCH
                .parse()
                .expect("Rust target architecture names are valid extension identifiers"),
        }),
        limits: registry.limits,
        archive_limits: ArchiveLimits::default(),
        contracts: registry
            .contracts
            .values()
            .map(|entry| entry.advertised.clone())
            .collect(),
    };
    description.check()?;
    for (key, entry) in &registry.contracts {
        if entry.signature.is_some()
            && (entry.implementations.is_empty()
                || entry
                    .advertised
                    .descriptor
                    .default_implementation
                    .as_ref()
                    .is_some_and(|id| !entry.implementations.contains_key(id)))
        {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                key,
                "available decision requires a registered implementation and any declared default",
            ));
        }
    }
    Ok(RegistrySnapshot {
        description: Arc::new(description),
        contracts: Arc::new(registry.contracts),
        item_commands: Arc::new(registry.item_commands),
        epoch: WireCounter::new(0),
        plan: None,
        leases: BTreeMap::new(),
        blueprints: Vec::new(),
        authored: BTreeMap::new(),
        guests: BTreeMap::new(),
        native: BTreeMap::new(),
        published: PublishedRoutes::default(),
    })
}

/// Namespace reserved in the standard blueprint catalog for package contributions.
pub fn extension_blueprint_id(implementation: &QualifiedId) -> crate::blueprints::BlueprintId {
    crate::blueprints::BlueprintId::new(format!("extensions::{implementation}"))
}

pub(crate) fn extension_blueprint_package(id: &crate::blueprints::BlueprintId) -> Option<PackageId> {
    let extension = id.as_str().strip_prefix("extensions::")?;
    let implementation = extension
        .strip_prefix("authored::")
        .unwrap_or(extension)
        .parse::<QualifiedId>()
        .ok()?;
    implementation.owner().as_str().parse().ok()
}

impl<T: Node> Engine<T> {
    /// Returns the host-owned snapshot available at app operation boundaries.
    pub fn extension_registry(&self) -> Option<&RegistrySnapshot> {
        self.extension_registry.as_deref()
    }
}

impl<T: ProjectLifecycle> Engine<T> {
    /// Validates and attaches host extension registrations before live startup.
    /// Running this again retains the same immutable host configuration.
    pub fn prepare_extension_registry(&mut self) -> ContractResult<Arc<RegistrySnapshot>> {
        if let Some(registry) = &self.extension_registry {
            return Ok(registry.clone());
        }
        let registry = Arc::new(compose::<T>()?);
        self.extension_registry = Some(registry.clone());
        Ok(registry)
    }
}

fn signature<I: 'static, O: 'static>(
    contract: &ContractEntry,
    phase: DiagnosticPhase,
) -> ContractResult<&Signature<I, O>> {
    contract
        .signature
        .as_ref()
        .and_then(|typed| typed.downcast_ref())
        .ok_or_else(|| wrong_signature(phase, &contract.advertised.descriptor.key))
}

fn wrong_signature(phase: DiagnosticPhase, key: &ContractKey) -> Box<Diagnostic> {
    diagnostic(
        phase,
        DiagnosticCode::InvalidContract,
        key,
        "Rust types do not match the registered decision signature",
    )
}

fn require_registration_capacity(registrations: usize, key: &ContractKey) -> ContractResult<()> {
    if registrations >= MAX_REGISTRATIONS {
        return Err(diagnostic(
            DiagnosticPhase::Prepare,
            DiagnosticCode::InvalidContract,
            key,
            "too many host extension registrations",
        ));
    }
    Ok(())
}

fn annotate(mut error: Box<Diagnostic>, descriptor: &ContractDescriptor, payload: &str) -> Box<Diagnostic> {
    error.phase = DiagnosticPhase::Invoke;
    error.owner = Some(descriptor.owner.clone());
    error.declaration = Some(descriptor.key.to_string());
    error.details.path.insert_str(0, &format!("/{payload}"));
    error
}

fn diagnostic(
    phase: DiagnosticPhase,
    code: DiagnosticCode,
    key: &ContractKey,
    message: impl Into<String>,
) -> Box<Diagnostic> {
    let mut diagnostic = Diagnostic::new(phase, code, message);
    diagnostic.declaration = Some(key.to_string());
    Box::new(diagnostic)
}
