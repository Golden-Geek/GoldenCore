//! Opt-in package-defined fields, clip tracks and fade sampling.

mod binding;
mod replacement;
pub(crate) use binding::create_item;
pub use binding::{TIMELINE_FIELDS, TimelineBinding, TimelineDefinition};
pub use replacement::{ClipDraft, LayerDraft, prepare_layer_append, prepare_layer_replacement};

use golden_core::{
    engine::Engine,
    extensions::{
        Cardinality, ChoiceRequest, ContractDescriptor, ContractKey, ContractResult, DecisionChoice, Diagnostic,
        DiagnosticCode, DiagnosticPhase, ExecutionClass, FallbackPolicy, FeatureBudget, Field, ModuleExtensions,
        Participation, PreparationPolicy, PreparedDecision, RetirementPolicy, Schema, SchemaDocument, SelectionScope,
    },
    node::Node,
};

#[derive(Clone, Copy)]
pub(crate) enum FadeCurve {
    Linear,
    Smoothstep,
}

impl FadeCurve {
    pub(crate) fn sample(self, progress: f64) -> f64 {
        match self {
            Self::Linear => progress,
            Self::Smoothstep => progress * progress * (3.0 - 2.0 * progress),
        }
    }
}

/// One prepared fade and its effective choice at preparation time.
pub struct PreparedBlockFade(PreparedDecision<FadeCurve>);

impl PreparedBlockFade {
    pub fn choice(&self) -> &DecisionChoice {
        &self.0.choice
    }

    pub(crate) fn curve(&self) -> FadeCurve {
        self.0.live_value().copied().unwrap_or(FadeCurve::Linear)
    }
}

/// The project-scoped contract for evaluating a normalized block fade.
pub fn block_fade_contract() -> ContractKey {
    "golden.timeline.block-fade@1".parse().expect("Timeline fade contract")
}

/// Registers the native linear fade and portable fade choices. The host supplies
/// the path of its writable open enum below Project Settings.
pub fn register_timeline_extensions(modules: &mut ModuleExtensions<'_>, provider_path: &[&str]) -> ContractResult<()> {
    let record = |name: &str, schema| SchemaDocument {
        root: Schema::Record {
            fields: vec![Field {
                name: name.into(),
                schema,
                required: true,
            }],
        },
        definitions: Vec::new(),
    };
    let normalized = Schema::Number {
        min: Some(0.0),
        max: Some(1.0),
    };
    let key = block_fade_contract();
    let descriptor = ContractDescriptor {
        owner: "golden.timeline".parse().expect("Timeline namespace"),
        key: key.clone(),
        minor: 0,
        documentation: "Sample normalized block fade progress as opacity using the selected Timeline curve.".into(),
        input: record("progress", normalized.clone()),
        output: record("opacity", normalized),
        contribution: Some(record(
            "curve",
            Schema::Enum {
                keys: ["linear", "smoothstep"]
                    .map(|name| name.parse().expect("Timeline curve name"))
                    .into(),
            },
        )),
        participation: [Participation::Provide].into(),
        cardinality: Cardinality::Single,
        selection: SelectionScope::Project,
        classes: [ExecutionClass::Timeline].into(),
        budget: FeatureBudget {
            max_input_bytes: 128,
            max_output_bytes: 128,
            timeout_ms: 100,
        },
        permissions: Vec::new(),
        default_implementation: Some("golden.timeline:linear".parse().expect("Timeline default")),
        fallback: FallbackPolicy::UseBuiltIn,
        preparation: PreparationPolicy::Prepare,
        retirement: RetirementPolicy::Cancel,
    };
    modules.prepared_decision(descriptor, FadeCurve::Linear, |input| {
        match input
            .binding
            .declaration
            .data
            .as_ref()
            .and_then(|data| data["curve"].as_str())
        {
            Some("linear") => Ok(FadeCurve::Linear),
            Some("smoothstep") => Ok(FadeCurve::Smoothstep),
            _ => Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidPayload,
                "unknown Timeline fade curve",
            ))),
        }
    })?;
    modules.bind_prepared_project_choice(&key, provider_path)
}

/// Resolves the Project Settings choice once for a Timeline sampling pass.
pub fn prepare_block_fade<T: Node>(engine: &Engine<T>) -> ContractResult<PreparedBlockFade> {
    let key = block_fade_contract();
    let requested = engine.requested_project_provider(&key)?;
    let registry = engine.extension_registry().expect("a bound choice has a registry");
    registry
        .select_prepared_decision(&key, ChoiceRequest::Selected(requested.as_ref()))
        .map(PreparedBlockFade)
}
