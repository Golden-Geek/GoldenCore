use super::*;
use crate::application::ProductionRuntime;

pub(crate) type PublishedDecisions = BTreeMap<ContractKey, Arc<PublishedSchema>>;

pub(crate) struct PublishedSchema {
    publisher: PackageSelection,
    pub(super) wire: GuestWire,
}

/// An admitted lookup of a package-owned decision, bound to its consumer and publisher generations.
pub struct PublishedDecision {
    pub(super) key: ContractKey,
    consumer: ExtensionLease,
    publisher: ExtensionLease,
}

/// A live published descriptor and the available implementation keys at one registry epoch.
pub struct PublishedDecisionDescription {
    /// Validated descriptor authored by the publishing package.
    pub descriptor: ContractDescriptor,
    /// Currently available routes in qualified-ID order.
    pub candidates: BTreeSet<QualifiedId>,
}

pub(crate) fn prepare_published_decisions(
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
) -> ContractResult<PublishedDecisions> {
    let mut schemas = BTreeMap::new();
    for feature in &plan.features {
        let Some(publisher) = &feature.publisher else { continue };
        let descriptor = &feature.descriptor;
        if descriptor.cardinality != Cardinality::Single
            || descriptor
                .participation
                .is_disjoint(&[Participation::Provide, Participation::Replace].into())
            || !descriptor.classes.iter().any(|class| class.uses_guest_wire())
        {
            continue;
        }
        let key = &descriptor.key;
        if schemas.len() == MAX_REGISTRATIONS {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::Deferred,
                key,
                "published decision capacity exhausted",
            ));
        }
        if let Some(previous) = base
            .published
            .decisions
            .get(key)
            .filter(|previous| &previous.publisher == publisher)
        {
            schemas.insert(key.clone(), previous.clone());
            continue;
        }
        let limits = base.description().limits;
        let compile = |schema: &SchemaDocument, field| {
            schema.clone().compile_with_limits(limits).map_err(|error| {
                let mut error = annotate(error, descriptor, field);
                error.phase = DiagnosticPhase::Prepare;
                error.package = Some(publisher.package.clone());
                error
            })
        };
        let wire = (
            compile(&descriptor.input, "input")?,
            compile(&descriptor.output, "output")?,
        );
        schemas.insert(
            key.clone(),
            Arc::new(PublishedSchema {
                publisher: publisher.clone(),
                wire,
            }),
        );
    }
    Ok(schemas)
}

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Read static, admitted package decisions for a declared or owned contract.
    pub fn provider_catalog(&self, caller: &ExtensionLease, key: &ContractKey) -> ContractResult<Vec<ProviderEntry>> {
        self.extension_registry().provider_catalog(caller, key)
    }

    /// Resolves an owned or explicitly required package decision. A declared optional binding
    /// without an available publisher returns `None`.
    pub fn resolve_published_decision(
        &self,
        consumer: &ExtensionLease,
        key: &ContractKey,
    ) -> ContractResult<Option<PublishedDecision>> {
        self.extension_registry().resolve_decision_for(consumer, key)
    }

    /// Captures the descriptor and currently usable candidates for an admitted lookup.
    pub fn inspect_published_decision(
        &self,
        handle: &PublishedDecision,
    ) -> ContractResult<PublishedDecisionDescription> {
        let registry = self.extension_registry();
        let (descriptor, _) = registry.published_entry(handle)?;
        Ok(PublishedDecisionDescription {
            descriptor: descriptor.clone(),
            candidates: registry.published_candidates(handle),
        })
    }

    /// Invokes a declared package decision off the control actor through its checked wire schemas.
    /// Packed array inputs use the descriptor's binary layout. Structured inputs use UTF-8 JSON.
    /// The caller and selected route are rechecked before releasing a successful result.
    pub fn invoke_published_decision(
        &self,
        handle: &PublishedDecision,
        request: ChoiceRequest<'_>,
        input: &[u8],
    ) -> ContractResult<DecisionResult<serde_json::Value>> {
        let registry = self.extension_registry();
        let (descriptor, schema) = registry.published_entry(handle)?;
        let choice = registry.published_choice(descriptor, request);
        let implementation = choice.effective.as_ref().ok_or_else(|| {
            published_error(
                &handle.key,
                DiagnosticCode::Unavailable,
                "requested published implementation is unavailable",
            )
        })?;
        let (binding, _) = registry.guest_binding(&handle.key, implementation).ok_or_else(|| {
            published_error(
                &handle.key,
                DiagnosticCode::Unavailable,
                "published implementation worker stopped",
            )
        })?;
        let provider = registry
            .lease(&binding.package.package)
            .expect("active contribution has a lease");
        let composed = descriptor.participation.contains(&Participation::Modify);
        let modifiers = if composed {
            self.capture_decision_modifiers(&registry, &handle.key)?
        } else {
            DecisionModifiers::default()
        };
        let deadline = guest::request_deadline(descriptor.budget);
        let output = (|| {
            let input = if modifiers.input.is_empty() {
                Cow::Borrowed(input)
            } else {
                let value = registry.run_modifier_stage(
                    descriptor,
                    &schema.wire.0,
                    ModifierStage::Input,
                    &modifiers.input,
                    Cow::Borrowed(input),
                    deadline,
                )?;
                Cow::Owned(encode_data(&handle.key, &value)?)
            };
            let value =
                registry.invoke_guest_wire(descriptor, &schema.wire, implementation, input, decode_data, deadline)?;
            if modifiers.output.is_empty() {
                return Ok(value);
            }
            let output = Cow::Owned(encode_data(&handle.key, &value)?);
            registry.run_modifier_stage(
                descriptor,
                &schema.wire.1,
                ModifierStage::Output,
                &modifiers.output,
                output,
                deadline,
            )
        })();
        let output = match output {
            Err(error) if super::is_guest_fault(&error) => return Err(error),
            other => other,
        };
        let live = self.extension_registry();
        live.current_published_package(&handle.consumer, &handle.key)?;
        live.current_published_package(&handle.publisher, &handle.key)?;
        live.current_published_package(&provider, &handle.key)?;
        registry.check_modifier_generations(&live, &handle.key, &modifiers)?;
        let output = output?;
        if composed && self.capture_decision_modifiers(&live, &handle.key)? != modifiers {
            return Err(modifier_selection_changed(&handle.key));
        }
        let (live_descriptor, _) = live.published_entry(handle)?;
        if live.published_choice(live_descriptor, request) != choice {
            return Err(published_error(
                &handle.key,
                DiagnosticCode::StaleGeneration,
                "published decision route changed",
            ));
        }
        Ok(DecisionResult {
            implementation: implementation.clone(),
            requested: choice.requested,
            status: choice.status,
            output,
        })
    }
}

impl RegistrySnapshot {
    pub(crate) fn select_package_command(
        &self,
        key: &ContractKey,
        owner: &ExtensionLease,
    ) -> ContractResult<DecisionChoice> {
        let handle = self
            .resolve_decision_for(owner, key)?
            .ok_or_else(|| published_error(key, DiagnosticCode::Unavailable, "command decision is unavailable"))?;
        let (descriptor, _) = self.published_entry(&handle)?;
        Ok(self.published_choice(descriptor, ChoiceRequest::Selected(None)))
    }

    pub(crate) fn invoke_package_command<I: Serialize, O: DeserializeOwned>(
        &self,
        key: &ContractKey,
        owner: &ExtensionLease,
        choice: DecisionChoice,
        input: &I,
        caller_deadline: Option<std::time::Instant>,
    ) -> ContractResult<DecisionResult<O>> {
        let handle = self
            .resolve_decision_for(owner, key)?
            .ok_or_else(|| published_error(key, DiagnosticCode::Unavailable, "command decision is unavailable"))?;
        let (descriptor, schema) = self.published_entry(&handle)?;
        let implementation = choice.effective.ok_or_else(|| {
            published_error(
                key,
                DiagnosticCode::Unavailable,
                "command default provider is unavailable",
            )
        })?;
        let input = serde_json::to_vec(input).map_err(|_| {
            published_error(
                key,
                DiagnosticCode::InvalidPayload,
                "command input could not be encoded",
            )
        })?;
        let deadline = guest::request_deadline(descriptor.budget);
        let deadline = caller_deadline.map_or(deadline, |caller| deadline.min(caller));
        let output = self.invoke_guest_wire(
            descriptor,
            &schema.wire,
            &implementation,
            Cow::Owned(input),
            decode_data,
            deadline,
        )?;
        let output = serde_json::from_value(output).map_err(|_| {
            published_error(
                key,
                DiagnosticCode::InvalidPayload,
                "command result must contain typed parameter values",
            )
        })?;
        Ok(DecisionResult {
            implementation,
            requested: choice.requested,
            status: choice.status,
            output,
        })
    }

    pub(super) fn resolve_decision_for(
        &self,
        consumer: &ExtensionLease,
        key: &ContractKey,
    ) -> ContractResult<Option<PublishedDecision>> {
        let package = self.current_published_package(consumer, key)?;
        let plan = self.plan().expect("active extension lease has a resolution plan");
        let publisher = plan.feature(key).and_then(|feature| feature.publisher.as_ref());
        if publisher != Some(&package.selection) {
            let binding = package.feature_binding(key).ok_or_else(|| {
                published_error(
                    key,
                    DiagnosticCode::PermissionDenied,
                    "package did not declare this feature",
                )
            })?;
            match &binding.target {
                None if !binding.required => return Ok(None),
                Some(BindingTarget::Package { selection }) if Some(selection) == publisher => {}
                _ => {
                    return Err(published_error(
                        key,
                        DiagnosticCode::Unavailable,
                        "no published feature binding is available",
                    ));
                }
            }
        }
        let publisher = publisher.expect("verified publisher binding");
        let publisher = self
            .lease(&publisher.package)
            .expect("active feature publisher has a lease");
        let handle = PublishedDecision {
            key: key.clone(),
            consumer: consumer.clone(),
            publisher,
        };
        self.published_entry(&handle)?;
        Ok(Some(handle))
    }

    // The resolution plan orders contributions by contract and qualified ID.
    fn providers<'a>(&'a self, key: &'a ContractKey) -> impl Iterator<Item = &'a ResolvedContribution> {
        self.plan()
            .expect("live feature plan")
            .contributions
            .iter()
            .filter(move |binding| {
                &binding.key.contract == key
                    && matches!(
                        binding.declaration.kind,
                        Participation::Provide | Participation::Replace
                    )
                    && self
                        .guests
                        .get(&binding.package.package)
                        .is_some_and(|worker| worker.is_live())
                    && self
                        .leases
                        .get(&binding.package.package)
                        .is_some_and(ExtensionLease::is_live)
            })
    }

    pub(super) fn published_candidates(&self, handle: &PublishedDecision) -> BTreeSet<QualifiedId> {
        self.providers(&handle.key)
            .map(|binding| binding.key.implementation.clone())
            .collect()
    }

    pub(super) fn provider_catalog(
        &self,
        caller: &ExtensionLease,
        key: &ContractKey,
    ) -> ContractResult<Vec<ProviderEntry>> {
        let Some(handle) = self.resolve_decision_for(caller, key)? else {
            return Ok(Vec::new());
        };
        let (descriptor, _) = self.published_entry(&handle)?;
        let plan = self.plan().expect("live feature plan");
        let mut entries = Vec::new();
        let mut bytes = 2;
        for binding in self.providers(key) {
            let id = &binding.package.package;
            let entry = ProviderEntry {
                child_inputs: binding.declaration.children.iter().map(|c| c.input.clone()).collect(),
                contract: key.clone(),
                minor: descriptor.minor,
                implementation: binding.key.implementation.clone(),
                version: plan.active[id].version.clone(),
                descriptor: binding.declaration.data.clone(),
                revision: self.provider_revision(&handle, binding),
            };
            bytes += serde_json::to_vec(&entry).expect("serializable provider entry").len() + 1;
            if entries.len() >= 1024 || bytes > 1024 * 1024 {
                return Err(published_error(
                    key,
                    DiagnosticCode::Deferred,
                    "provider catalog exceeds its entry or byte limit",
                ));
            }
            entries.push(entry);
        }
        Ok(entries)
    }

    pub(super) fn provider_revision(
        &self,
        handle: &PublishedDecision,
        binding: &ResolvedContribution,
    ) -> ContentDigest {
        ContentDigest::hash(
            &serde_json::to_vec(&(
                self.epoch(),
                &binding.key,
                handle.publisher.identity(),
                self.leases[&binding.package.package].identity(),
            ))
            .expect("serializable provider revision"),
        )
    }

    pub(super) fn current_published_package(
        &self,
        lease: &ExtensionLease,
        key: &ContractKey,
    ) -> ContractResult<&ResolvedPackage> {
        lease.check()?;
        let package = &lease.identity().selection.package;
        if !self.leases.get(package).is_some_and(|active| active.same(lease)) {
            return Err(published_error(
                key,
                DiagnosticCode::StaleGeneration,
                "extension lease is stale",
            ));
        }
        Ok(&self.plan().expect("active extension has a resolution plan").active[package])
    }

    pub(super) fn published_entry(
        &self,
        handle: &PublishedDecision,
    ) -> ContractResult<(&ContractDescriptor, &PublishedSchema)> {
        let consumer = self.current_published_package(&handle.consumer, &handle.key)?;
        self.current_published_package(&handle.publisher, &handle.key)?;
        let descriptor = &self
            .plan()
            .and_then(|plan| plan.feature(&handle.key))
            .ok_or_else(|| {
                published_error(
                    &handle.key,
                    DiagnosticCode::Unavailable,
                    "published feature is unavailable",
                )
            })?
            .descriptor;
        let schema = self.published.decisions.get(&handle.key).ok_or_else(|| {
            published_error(
                &handle.key,
                DiagnosticCode::Unsupported,
                "published feature has no portable decision route",
            )
        })?;
        if descriptor.permissions.iter().any(|need| {
            need.required
                && !consumer
                    .grants
                    .iter()
                    .any(|grant| grant.kind == need.kind && grant.scope == need.scope)
        }) {
            return Err(published_error(
                &handle.key,
                DiagnosticCode::PermissionDenied,
                "caller lacks a required published feature grant",
            ));
        }
        if [&handle.consumer, &handle.publisher].into_iter().any(|lease| {
            self.guests
                .get(&lease.identity().selection.package)
                .is_some_and(|worker| !worker.is_live())
        }) {
            return Err(published_error(
                &handle.key,
                DiagnosticCode::Unavailable,
                "published decision owner or caller is unavailable",
            ));
        }
        Ok((descriptor, schema))
    }

    pub(super) fn published_choice(
        &self,
        descriptor: &ContractDescriptor,
        request: ChoiceRequest<'_>,
    ) -> DecisionChoice {
        resolve_implementation(descriptor, request, |implementation| {
            self.guest_binding(&descriptor.key, implementation).map(|_| false)
        })
    }
}

pub(super) fn encode_data(key: &ContractKey, value: &serde_json::Value) -> ContractResult<Vec<u8>> {
    serde_json::to_vec(value)
        .map_err(|_| published_error(key, DiagnosticCode::InvalidPayload, "proposal could not be encoded"))
}

pub(super) fn decode_data(schema: &CompiledSchema, bytes: &[u8]) -> ContractResult<serde_json::Value> {
    schema.decode_scoped(bytes, |_| {
        Err("published data-only decisions do not accept project or resource handles".into())
    })
}

pub(super) fn published_error(key: &ContractKey, code: DiagnosticCode, message: &str) -> Box<Diagnostic> {
    diagnostic(DiagnosticPhase::Invoke, code, key, message)
}
