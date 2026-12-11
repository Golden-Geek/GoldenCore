use super::{CompileError, MAX_SOURCE_BYTES};
#[cfg(all(windows, feature = "d3d11"))]
use naga::back::hlsl;
#[cfg(feature = "wgpu-backend")]
use naga::back::wgsl;
use naga::{Block, Module, ShaderStage, Statement, front::glsl, proc::Layouter, valid};

/// Lower a bounded, resource-free GLSL function library to shader-model 5 HLSL. The caller
/// supplies GLSL 450 source without an entry point and owns the ABI and eventual dispatch.
/// The returned source contains only declarations and functions, so callers may namespace it.
/// Recursion, loops and resource access are not supported in these per-invocation hooks.
#[cfg(all(windows, feature = "d3d11"))]
pub fn lower_glsl_functions_hlsl(source: &str) -> Result<String, CompileError> {
    let (module, info) = library(source)?;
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
    bounded_output(lowered)
}

/// Lower a bounded, resource-free GLSL function library to WGSL. The requested GLSL `export`
/// must name exactly one function. It is emitted as `<prefix>_entry`, and other module-level
/// declarations are isolated in the same prefix. Callers should use a different prefix for
/// every library in one trusted shader and avoid the prefix in their own declarations.
#[cfg(feature = "wgpu-backend")]
pub fn lower_glsl_functions_wgsl(source: &str, prefix: &str, export: &str) -> Result<String, CompileError> {
    if prefix.len() > 32
        || !prefix.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || !prefix.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || prefix.contains("__")
        || prefix.ends_with('_')
    {
        return Err(CompileError::Invalid("invalid GPU function library prefix".into()));
    }
    let (mut module, info) = library(source)?;
    let name = |namespace: &str, index| Some(format!("{prefix}_{namespace}_{index}"));
    let mut exported = false;
    for (handle, function) in module.functions.iter_mut() {
        function.name = if function.name.as_deref() == Some(export) {
            if std::mem::replace(&mut exported, true) {
                return Err(CompileError::Invalid("GPU function library export is ambiguous".into()));
            }
            Some(format!("{prefix}_entry"))
        } else {
            name("function", handle.index())
        };
        // Avoid user locals claiming a public generated symbol before the writer names it.
        for argument in &mut function.arguments {
            if argument.name.as_ref().is_some_and(|name| name.starts_with(prefix)) {
                argument.name = None;
            }
        }
        for (_, local) in function.local_variables.iter_mut() {
            if local.name.as_ref().is_some_and(|name| name.starts_with(prefix)) {
                local.name = None;
            }
        }
    }
    if !exported {
        return Err(CompileError::Invalid(
            "GPU function library export was not found".into(),
        ));
    }
    let types = module
        .types
        .iter()
        .filter(|(_, ty)| matches!(ty.inner, naga::TypeInner::Struct { .. }))
        .map(|(handle, ty)| (handle, ty.clone()))
        .collect::<Vec<_>>();
    for (handle, mut ty) in types {
        ty.name = name("type", handle.index());
        if let naga::TypeInner::Struct { members, .. } = &mut ty.inner {
            for member in members {
                if member.name.as_ref().is_some_and(|name| name.starts_with(prefix)) {
                    member.name = None;
                }
            }
        }
        module.types.replace(handle, ty);
    }
    for (handle, constant) in module.constants.iter_mut() {
        constant.name = name("constant", handle.index());
    }
    let lowered = wgsl::write_string(&module, &info, wgsl::WriterFlags::empty())
        .map_err(|error| CompileError::Invalid(error.to_string()))?;
    if !lowered.contains(&format!("fn {prefix}_entry(")) {
        return Err(CompileError::Invalid(
            "GPU function library writer lost its export".into(),
        ));
    }
    bounded_output(lowered)
}

fn library(source: &str) -> Result<(Module, valid::ModuleInfo), CompileError> {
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
    Ok((module, info))
}

fn bounded_output(lowered: String) -> Result<String, CompileError> {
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
