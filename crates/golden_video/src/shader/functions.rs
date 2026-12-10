use super::{CompileError, MAX_SOURCE_BYTES};
use naga::{Block, Module, ShaderStage, Statement, back::hlsl, front::glsl, proc::Layouter, valid};

/// Lower a bounded, resource-free GLSL function library to shader-model 5 HLSL. The caller
/// supplies GLSL 450 source without an entry point and owns the ABI and eventual dispatch.
/// The returned source contains only declarations and functions, so callers may namespace it.
/// Recursion, loops and resource access are not supported in these per-invocation hooks.
pub fn lower_glsl_functions_hlsl(source: &str) -> Result<String, CompileError> {
    let invalid = |message: &str| CompileError::Invalid(message.to_owned());
    if source.trim().is_empty() || source.len() > MAX_SOURCE_BYTES / 8 {
        return Err(CompileError::Size);
    }
    // The host chooses the version and entry point. In particular there are no macros that
    // can multiply a small source into an arbitrarily large compilation job.
    if source.contains('#') {
        return Err(invalid("GLSL hook libraries do not accept preprocessor directives"));
    }
    let glsl = format!("#version 450\n{source}\nlayout(local_size_x=1) in;\nvoid main() {{}}\n");
    let mut module = glsl::Frontend::default()
        .parse(&glsl::Options::from(ShaderStage::Compute), &glsl)
        .map_err(|error| CompileError::Invalid(error.emit_to_string(&glsl)))?;
    if module.entry_points.len() != 1 || !module.global_variables.is_empty() {
        return Err(invalid(
            "GLSL hook libraries cannot declare global variables, resources or entry points",
        ));
    }
    module.entry_points.clear();
    check_work(&module)?;
    let info = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
        .validate(&module)
        .map_err(|error| CompileError::Invalid(error.emit_to_string(&glsl)))?;
    let mut layout = Layouter::default();
    layout
        .update(module.to_ctx())
        .map_err(|error| CompileError::Invalid(error.to_string()))?;
    for (handle, _) in module.types.iter() {
        if layout[handle].size > 1024 {
            return Err(invalid("GLSL hook value types may occupy at most 1024 bytes"));
        }
    }
    let options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_0,
        fake_missing_bindings: false,
        restrict_indexing: true,
        ..Default::default()
    };
    let mut lowered = String::new();
    hlsl::Writer::new(&mut lowered, &options, &Default::default())
        .write(&module, &info, None)
        .map_err(|error| CompileError::Invalid(error.to_string()))?;
    if lowered.len() > MAX_SOURCE_BYTES / 4 {
        return Err(CompileError::Size);
    }
    Ok(lowered)
}

fn check_work(module: &Module) -> Result<(), CompileError> {
    // Naga functions are topologically ordered. Count conservative expanded work, not just
    // source length: a chain of otherwise small functions can multiply inlined GPU work.
    let mut work = Vec::with_capacity(module.functions.len());
    const LIMIT: usize = 2048;
    for (_, function) in module.functions.iter() {
        let cost = function.expressions.len() + block_work(&function.body, &work)?;
        if cost > LIMIT {
            return Err(CompileError::Invalid(
                "GLSL hook expanded work exceeds 2048 operations".into(),
            ));
        }
        work.push(cost);
    }
    Ok(())
}

fn block_work(block: &Block, functions: &[usize]) -> Result<usize, CompileError> {
    let mut cost = block.len();
    for statement in block.iter() {
        cost += match statement {
            Statement::Block(block) => block_work(block, functions)?,
            Statement::If { accept, reject, .. } => block_work(accept, functions)? + block_work(reject, functions)?,
            Statement::Switch { cases, .. } => {
                let mut total = 0;
                for case in cases {
                    total += block_work(&case.body, functions)?;
                }
                total
            }
            Statement::Call { function, .. } => *functions.get(function.index()).ok_or_else(|| {
                CompileError::Invalid("GLSL hooks cannot call themselves or a recursive function".into())
            })?,
            Statement::Loop { .. } | Statement::ControlBarrier(_) | Statement::MemoryBarrier(_) | Statement::Kill => {
                return Err(CompileError::Invalid(
                    "GLSL hooks cannot loop, synchronize or discard".into(),
                ));
            }
            _ => 0,
        };
    }
    Ok(cost)
}
