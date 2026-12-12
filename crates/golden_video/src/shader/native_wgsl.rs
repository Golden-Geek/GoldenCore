//! Compile an admitted WGSL entry point to Shader Model 5 on a preparation worker.

use std::ffi::CString;

use naga::{ShaderStage, back::hlsl};
use windows::{
    Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob},
    core::{PCSTR, s},
};

pub(crate) fn compile(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    stage: ShaderStage,
    entry: &str,
    binding_map: hlsl::BindingMap,
) -> Result<Box<[u8]>, String> {
    let invalid = |message: &str| format!("{entry} (D3D11): {message}");
    let target = match stage {
        ShaderStage::Compute => s!("cs_5_0"),
        ShaderStage::Vertex => s!("vs_5_0"),
        ShaderStage::Fragment => s!("ps_5_0"),
        _ => return Err(invalid("unsupported shader stage")),
    };
    let options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_0,
        fake_missing_bindings: false,
        binding_map,
        ..Default::default()
    };
    let options_entry = hlsl::PipelineOptions {
        entry_point: Some((stage, entry.to_owned())),
    };
    let mut source = String::new();
    let reflection = hlsl::Writer::new(&mut source, &options, &options_entry)
        .write(module, info, None)
        .map_err(|error| invalid(&error.to_string()))?;
    let name = reflection
        .entry_point_names
        .iter()
        .find_map(|name| name.as_ref().ok())
        .ok_or_else(|| invalid("missing HLSL entry point"))?;
    let name = CString::new(name.as_str()).map_err(|error| invalid(&error.to_string()))?;
    let mut bytecode = None;
    let mut diagnostics = None;
    // SAFETY: the source and nul-terminated entry outlive the call. FXC returns owned blobs.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("golden-wgsl"),
            None,
            None,
            PCSTR(name.as_ptr().cast()),
            target,
            0,
            0,
            &mut bytecode,
            Some(&mut diagnostics),
        )
    }
    .map_err(|error| {
        diagnostics.as_ref().map_or_else(
            || invalid(&error.to_string()),
            |blob| invalid(String::from_utf8_lossy(blob_bytes(blob)).trim_end_matches('\0')),
        )
    })?;
    let bytecode = bytecode
        .as_ref()
        .map(blob_bytes)
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= 256 * 1024)
        .ok_or_else(|| invalid("invalid shader bytecode size"))?;
    Ok(bytecode.into())
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the returned bytes borrow the live, immutable compiler blob.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}
