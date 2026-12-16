use crate::extensions::{
    Cardinality, ChoiceRequest, ContractDescriptor, ContractKey, ContractResult, DecisionChoice, Diagnostic,
    DiagnosticCode, DiagnosticPhase, ExecutionClass, FallbackPolicy, FeatureBudget, Field, ModuleExtensions,
    Participation, PreparationPolicy, RegistrySnapshot, RetirementPolicy, Schema, SchemaDocument, SelectionScope,
};
use golden_audio::{GainDb, PreparedGainTrim};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrimDeclaration {
    gain_db: GainDb,
}

fn key() -> ContractKey {
    "golden.audio.master-gain@1".parse().expect("master gain contract key")
}

/// Registers the built-in unity trim and admits declarative master gain trim packages.
pub fn register_audio_extensions(modules: &mut ModuleExtensions<'_>) -> ContractResult<()> {
    let record = |fields| SchemaDocument {
        root: Schema::Record { fields },
        definitions: Vec::new(),
    };
    let trim = record(vec![Field {
        name: "gainDb".into(),
        schema: Schema::Number {
            min: Some(f64::from(GainDb::SILENCE_DB)),
            max: Some(f64::from(GainDb::MAX_DB)),
        },
        required: true,
    }]);
    let descriptor = ContractDescriptor {
        owner: "golden.audio".parse().expect("audio namespace"),
        key: key(),
        minor: 0,
        documentation: "Select a bounded trim applied with the native master gain at each audio block.".into(),
        input: record(Vec::new()),
        output: trim.clone(),
        contribution: Some(trim),
        participation: [Participation::Provide].into(),
        cardinality: Cardinality::Single,
        selection: SelectionScope::Project,
        classes: [ExecutionClass::Audio].into(),
        budget: FeatureBudget {
            max_input_bytes: 128,
            max_output_bytes: 128,
            timeout_ms: 100,
        },
        permissions: Vec::new(),
        default_implementation: Some("golden.audio:unity".parse().expect("master gain default")),
        fallback: FallbackPolicy::UseBuiltIn,
        preparation: PreparationPolicy::Prepare,
        retirement: RetirementPolicy::Cancel,
    };
    modules.prepared_decision(descriptor, GainDb::UNITY, |input| {
        let data = input.binding.declaration.data.clone().unwrap_or_default();
        serde_json::from_value::<TrimDeclaration>(data)
            .map(|trim| trim.gain_db)
            .map_err(|error| {
                Box::new(Diagnostic::new(
                    DiagnosticPhase::Prepare,
                    DiagnosticCode::InvalidPayload,
                    error.to_string(),
                ))
            })
    })
}

/// A control-side decision and its ready-to-publish realtime gain data.
pub struct SelectedMasterGainTrim {
    /// Requested and effective implementation, including default and fallback status.
    pub choice: DecisionChoice,
    /// Publish this trim through Golden Audio's acknowledged plan exchange.
    pub trim: PreparedGainTrim,
}

/// Resolves the selected master gain on the control path and prepares its block multiplier.
pub fn prepare_master_gain_trim(
    registry: &RegistrySnapshot,
    request: ChoiceRequest<'_>,
) -> ContractResult<SelectedMasterGainTrim> {
    let selected = registry.select_prepared_decision::<GainDb>(&key(), request)?;
    let mut trim = PreparedGainTrim::new(*selected.value()?);
    if let Some(lease) = selected.lease() {
        trim = trim.with_generation(lease.guard());
    }
    Ok(SelectedMasterGainTrim {
        choice: selected.choice,
        trim,
    })
}
