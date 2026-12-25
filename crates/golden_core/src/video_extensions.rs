use crate::extensions::{
    Cardinality, ContractDescriptor, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExecutionClass,
    FallbackPolicy, FeatureBudget, Field, ModuleExtensions, Participation, PermissionKind, PermissionNeed,
    PreparationPolicy, RetirementPolicy, Schema, SchemaDocument, SelectionScope,
};
use golden_video::extension::{PreparedTriangleProgram, PreparedVideoProgram, VideoProgramError};

/// Admits portable Golden Video programs for a host using the compiled render backend.
/// The byte budget bounds one program. The render worker separately enforces device and
/// generation budgets at plan admission.
pub fn register_video_extensions(modules: &mut ModuleExtensions<'_>, program_bytes: u64) -> ContractResult<()> {
    if program_bytes == 0 {
        return Err(Box::new(Diagnostic::new(
            DiagnosticPhase::Prepare,
            DiagnosticCode::InvalidContract,
            "Golden Video requires a nonzero program byte budget",
        )));
    }
    let compute = descriptor(
        "compute",
        2,
        "Prepare a checked persistent WGSL compute program for Golden Video. Programs can declare resolution to use the host's output extent, and bindings to project authored controls, a texture reference, and editor pointer input into GPU resources.",
    );
    modules.prepared_contribution(compute, move |input| {
        PreparedVideoProgram::prepare(
            input.artifact,
            &input.binding.declaration.id,
            input.grants,
            program_bytes,
        )
        .map_err(diagnostic)
    })?;
    let triangles = descriptor(
        "triangles",
        2,
        "Prepare a bounded WGSL geometry producer with depth-tested triangle views. A program declares capacity, stride, vertices per instance, parameters and compute texture inputs. The host supplies each output extent and declared raster image inputs. An optional fullscreen resolve samples one earlier raster target and retains the view's image inputs.",
    );
    modules.prepared_contribution(triangles, move |input| {
        PreparedTriangleProgram::prepare(
            input.artifact,
            &input.binding.declaration.id,
            input.grants,
            program_bytes,
        )
        .map_err(diagnostic)
    })
}

fn diagnostic(error: VideoProgramError) -> Box<Diagnostic> {
    let code = match error {
        VideoProgramError::Permission(_) => DiagnosticCode::PermissionDenied,
        VideoProgramError::StaleOwner => DiagnosticCode::StaleGeneration,
        VideoProgramError::Compute(_) | VideoProgramError::Declaration(_) => DiagnosticCode::InvalidPackage,
    };
    Box::new(Diagnostic::new(DiagnosticPhase::Prepare, code, error.to_string()))
}

fn descriptor(scope: &str, minor: u32, documentation: &str) -> ContractDescriptor {
    let record = |fields| SchemaDocument {
        root: Schema::Record { fields },
        definitions: Vec::new(),
    };
    ContractDescriptor {
        owner: "golden.video".parse().expect("video namespace"),
        key: format!("golden.video.{scope}@1").parse().expect("video contract key"),
        minor,
        documentation: documentation.into(),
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
            scope: scope.parse().expect("GPU approval scope"),
            required: true,
        }],
        default_implementation: None,
        fallback: FallbackPolicy::RejectInvocation,
        preparation: PreparationPolicy::Prepare,
        retirement: RetirementPolicy::Cancel,
    }
}
