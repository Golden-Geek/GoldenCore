use crate::extensions::{
    Cardinality, ContractDescriptor, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExecutionClass,
    FallbackPolicy, FeatureBudget, Field, ModuleExtensions, Participation, PermissionKind, PermissionNeed,
    PreparationPolicy, RetirementPolicy, Schema, SchemaDocument, SelectionScope,
};
use golden_video::extension::{PreparedVideoProgram, VideoProgramError};

/// Admits portable Golden Video programs for a host using the compiled render backend.
/// The byte budget bounds one program. The render worker separately enforces device and
/// generation budgets at plan admission.
pub fn register_video_extensions(modules: &mut ModuleExtensions<'_>, program_bytes: u64) -> ContractResult<()> {
    let owner = "golden.video".parse().expect("video namespace");
    let key = "golden.video.compute@1".parse().expect("video contract key");
    let record = |fields| SchemaDocument {
        root: Schema::Record { fields },
        definitions: Vec::new(),
    };
    let descriptor = ContractDescriptor {
        owner,
        key,
        minor: 2,
        documentation: "Prepare a checked persistent WGSL compute program for Golden Video. Programs can declare resolution to use the host's output extent, and bindings to project authored controls, a texture reference, and editor pointer input into GPU resources.".into(),
        input: record(Vec::new()),
        output: record(Vec::new()),
        contribution: Some(record(vec![Field {
            name: "program".into(),
            schema: Schema::String { max_bytes: 240 },
            required: true,
        }])),
        participation: [Participation::Contribute].into(),
        cardinality: Cardinality::Multiple,
        selection: SelectionScope::None,
        classes: [ExecutionClass::Video].into(),
        budget: FeatureBudget {
            max_input_bytes: 1024,
            max_output_bytes: 1024,
            timeout_ms: 1000,
        },
        permissions: vec![PermissionNeed {
            kind: PermissionKind::Gpu,
            scope: "compute".parse().expect("GPU approval scope"),
            required: true,
        }],
        default_implementation: None,
        fallback: FallbackPolicy::RejectInvocation,
        preparation: PreparationPolicy::Prepare,
        retirement: RetirementPolicy::Cancel,
    };
    if program_bytes == 0 {
        return Err(Box::new(Diagnostic::new(
            DiagnosticPhase::Prepare,
            DiagnosticCode::InvalidContract,
            "Golden Video requires a nonzero program byte budget",
        )));
    }
    modules.prepared_contribution(descriptor, move |input| {
        PreparedVideoProgram::prepare(
            input.artifact,
            &input.binding.declaration.id,
            input.grants,
            program_bytes,
        )
        .map_err(|error| {
            let code = match error {
                VideoProgramError::Permission(_) => DiagnosticCode::PermissionDenied,
                VideoProgramError::StaleOwner => DiagnosticCode::StaleGeneration,
                VideoProgramError::Compute(_) | VideoProgramError::Declaration(_) => DiagnosticCode::InvalidPackage,
            };
            Box::new(Diagnostic::new(DiagnosticPhase::Prepare, code, error.to_string()))
        })
    })
}
