use std::time::Instant;

use super::*;
use crate::node::NodeUuid;

struct ModifierAdapter<I, O> {
    decode_input: fn(serde_json::Value) -> serde_json::Result<I>,
    encode_output: fn(&O) -> serde_json::Result<Vec<u8>>,
}

impl ExtensionBuilder<'_> {
    /// Registers a typed decision that can pass input and output through portable modifiers.
    pub fn composable_decision<I, O>(
        &mut self,
        descriptor: ContractDescriptor,
        input: NativeSchema<I>,
        output: NativeSchema<O>,
    ) -> ContractResult<DecisionKey<I, O>>
    where
        I: Serialize + DeserializeOwned + 'static,
        O: Serialize + DeserializeOwned + 'static,
    {
        if !descriptor.participation.contains(&Participation::Modify)
            || !descriptor.classes.iter().any(|class| class.uses_guest_wire())
        {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                &descriptor.key,
                "composable decisions must declare a guest execution class for modifiers",
            ));
        }
        let decision = self.decision(descriptor, input, output)?;
        let adapter: ModifierAdapter<I, O> = ModifierAdapter {
            decode_input: serde_json::from_value,
            encode_output: serde_json::to_vec,
        };
        self.registry
            .contracts
            .get_mut(&decision.key)
            .expect("composable decision is registered")
            .modifier_adapter = Some(Box::new(adapter));
        Ok(decision)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DecisionModifiers {
    pub(super) input: Vec<QualifiedId>,
    pub(super) output: Vec<QualifiedId>,
}

impl DecisionModifiers {
    pub(crate) fn is_empty(&self) -> bool {
        self.input.is_empty() && self.output.is_empty()
    }
}

pub(crate) fn modifier_selections<T: ProjectLifecycle>(engine: &Engine<T>) -> ContractResult<Vec<ModifierSelection>> {
    let mut selections = T::extension_modifier_selections(engine)?;
    if selections.len() > MAX_REGISTRATIONS
        || selections
            .iter()
            .map(|selection| selection.enabled.len() + selection.user_order.len())
            .sum::<usize>()
            > 2 * MAX_REGISTRATIONS
    {
        return Err(Box::new(Diagnostic::new(
            DiagnosticPhase::Resolve,
            DiagnosticCode::Rejected,
            "modifier selection exceeds the registration limit",
        )));
    }
    let identity = |entry: &ModifierSelection| (entry.contract.clone(), entry.stage, entry.scope.clone());
    selections.sort_by_key(identity);
    if let Some(duplicate) = selections
        .windows(2)
        .find(|pair| identity(&pair[0]) == identity(&pair[1]))
    {
        return Err(diagnostic(
            DiagnosticPhase::Resolve,
            DiagnosticCode::Conflict,
            &duplicate[0].contract,
            "duplicate modifier selection for this scope and stage",
        ));
    }
    Ok(selections)
}

pub(crate) fn validate_modifier_candidate(
    plan: &mut ResolutionPlan,
    previous: Option<&ResolutionPlan>,
    selections: &[ModifierSelection],
    permits_unavailable: bool,
) -> ContractResult<()> {
    for selection in selections.iter().filter(|selection| !selection.enabled.is_empty()) {
        match plan.order_modifiers(selection) {
            Ok(chain) => plan.modifiers.push(chain),
            Err(error)
                if error.code == DiagnosticCode::Unavailable
                    && (permits_unavailable
                        || previous.is_none_or(|plan| plan.order_modifiers(selection).is_err())) => {}
            Err(mut error) => {
                error.package = plan
                    .contributions
                    .iter()
                    .find(|entry| error.details.affected_choices.contains(&entry.key))
                    .map(|entry| entry.package.package.clone());
                return Err(error);
            }
        }
    }
    Ok(())
}

impl RegistrySnapshot {
    pub(crate) fn modifiers_for(
        &self,
        key: &ContractKey,
        target: Option<NodeUuid>,
        selections: &[ModifierSelection],
    ) -> ContractResult<DecisionModifiers> {
        let mut modifiers = DecisionModifiers::default();
        for selection in selections.iter().filter(|selection| {
            &selection.contract == key
                && !selection.enabled.is_empty()
                && match selection.scope {
                    ModifierScope::Project => true,
                    ModifierScope::Item { target: item } => target == Some(NodeUuid(item)),
                    ModifierScope::Editor { .. } => false,
                }
        }) {
            let plan = self.plan().ok_or_else(|| {
                diagnostic(
                    DiagnosticPhase::Invoke,
                    DiagnosticCode::Unavailable,
                    key,
                    "enabled modifiers are unavailable",
                )
            })?;
            let chain = plan.order_modifiers(selection).map_err(|mut error| {
                error.phase = DiagnosticPhase::Invoke;
                error
            })?;
            match chain.stage {
                ModifierStage::Input => modifiers.input = chain.ordered,
                ModifierStage::Output => modifiers.output = chain.ordered,
            }
        }
        self.check_modifier_workers(key, &modifiers)?;
        Ok(modifiers)
    }

    pub(crate) fn check_modifier_workers(
        &self,
        key: &ContractKey,
        modifiers: &DecisionModifiers,
    ) -> ContractResult<()> {
        for implementation in modifiers.input.iter().chain(&modifiers.output) {
            self.modifier_binding(key, implementation)?;
        }
        Ok(())
    }

    pub(super) fn check_modifier_generations(
        &self,
        live: &Self,
        key: &ContractKey,
        modifiers: &DecisionModifiers,
    ) -> ContractResult<()> {
        for id in modifiers.input.iter().chain(&modifiers.output) {
            let binding = self
                .plan()
                .and_then(|plan| {
                    plan.contributions
                        .iter()
                        .find(|entry| &entry.key.contract == key && &entry.key.implementation == id)
                })
                .expect("captured modifier has a binding");
            let lease = self
                .lease(&binding.package.package)
                .expect("captured modifier has a lease");
            live.current_published_package(&lease, key)?;
        }
        Ok(())
    }

    fn modifier_binding(
        &self,
        key: &ContractKey,
        id: &QualifiedId,
    ) -> ContractResult<(&ResolvedContribution, &guest::GuestWorker)> {
        let route = self
            .plan()
            .and_then(|plan| {
                plan.contributions.iter().find(|entry| {
                    &entry.key.contract == key
                        && &entry.key.implementation == id
                        && entry.declaration.kind == Participation::Modify
                })
            })
            .and_then(|entry| {
                let worker = self.guests.get(&entry.package.package)?;
                worker.is_live().then_some((entry, worker.as_ref()))
            });
        route.ok_or_else(|| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                key,
                format!("enabled modifier {id} is unavailable"),
            )
        })
    }

    pub(super) fn invoke_composed<I: Serialize + 'static, O: DeserializeOwned + 'static>(
        &self,
        feature: FeatureHandle<'_, I, O>,
        choice: DecisionChoice,
        mut input: I,
        modifiers: &DecisionModifiers,
        deadline: Instant,
    ) -> ContractResult<DecisionResult<O>> {
        let descriptor = &feature.entry.advertised.descriptor;
        let adapter = feature
            .entry
            .modifier_adapter
            .as_ref()
            .and_then(|entry| entry.downcast_ref::<ModifierAdapter<I, O>>())
            .ok_or_else(|| {
                diagnostic(
                    DiagnosticPhase::Invoke,
                    DiagnosticCode::Unsupported,
                    &descriptor.key,
                    "decision does not admit portable modifiers",
                )
            })?;
        let (input_wire, output_wire) = feature
            .entry
            .guest_wire
            .as_ref()
            .expect("composable decision has wire schemas");
        if !modifiers.input.is_empty() {
            feature
                .signature
                .0
                .validate(&input)
                .map_err(|error| annotate(error, descriptor, "input"))?;
            let input_bytes =
                serde_json::to_vec(&input).map_err(|_| wire_error(descriptor, "input could not be encoded"))?;
            let value = self.run_modifier_stage(
                descriptor,
                input_wire,
                ModifierStage::Input,
                &modifiers.input,
                Cow::Owned(input_bytes),
                deadline,
            )?;
            input = (adapter.decode_input)(value)
                .map_err(|_| wire_error(descriptor, "modified input differs from the native input type"))?;
        }
        let output_schema = &feature.signature.1;
        let mut result = self.invoke_provider(feature, choice, input, deadline)?;
        if !modifiers.output.is_empty() {
            let output = (adapter.encode_output)(&result.output)
                .map_err(|_| wire_error(descriptor, "output could not be encoded"))?;
            let value = self.run_modifier_stage(
                descriptor,
                output_wire,
                ModifierStage::Output,
                &modifiers.output,
                Cow::Owned(output),
                deadline,
            )?;
            result.output = serde_json::from_value(value)
                .map_err(|_| wire_error(descriptor, "modified output differs from the native output type"))?;
            output_schema
                .validate(&result.output)
                .map_err(|error| annotate(error, descriptor, "output"))?;
        }
        self.check_modifier_workers(&descriptor.key, modifiers)?;
        if Instant::now() >= deadline {
            return Err(diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Timeout,
                &descriptor.key,
                "composed decision deadline elapsed",
            ));
        }
        Ok(result)
    }

    pub(super) fn run_modifier_stage(
        &self,
        descriptor: &ContractDescriptor,
        schema: &CompiledSchema,
        stage: ModifierStage,
        order: &[QualifiedId],
        mut payload: Cow<'_, [u8]>,
        deadline: Instant,
    ) -> ContractResult<serde_json::Value> {
        let decode = |schema: &CompiledSchema, bytes: &[u8]| {
            schema.decode_scoped(bytes, |_| Err("pure modifier data cannot carry host handles".into()))
        };
        let maximum = match stage {
            ModifierStage::Input => descriptor.budget.max_input_bytes,
            ModifierStage::Output => descriptor.budget.max_output_bytes,
        };
        let budget = FeatureBudget {
            max_input_bytes: maximum,
            max_output_bytes: maximum,
            ..descriptor.budget
        };
        for (index, id) in order.iter().enumerate() {
            let (binding, worker) = self.modifier_binding(&descriptor.key, id)?;
            let output =
                self.invoke_checked_guest(binding, worker, (schema, schema), payload, decode, budget, deadline)?;
            if index + 1 == order.len() {
                return Ok(output);
            }
            payload = Cow::Owned(
                serde_json::to_vec(&output)
                    .map_err(|_| wire_error(descriptor, "modified proposal could not be encoded"))?,
            );
        }
        decode(schema, &payload)
    }
}

fn wire_error(descriptor: &ContractDescriptor, message: &str) -> Box<Diagnostic> {
    diagnostic(
        DiagnosticPhase::Invoke,
        DiagnosticCode::InvalidPayload,
        &descriptor.key,
        message,
    )
}

pub(crate) fn modifier_selection_changed(key: &ContractKey) -> Box<Diagnostic> {
    diagnostic(
        DiagnosticPhase::Invoke,
        DiagnosticCode::RevisionConflict,
        key,
        "modifier selection changed during decision dispatch",
    )
}
