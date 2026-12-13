//! Compile fixed HLSL programs for embedding in an application binary.

use std::{ffi::CStr, io};

use windows::{
    Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob},
    core::{PCSTR, s},
};

/// Compile a trusted source at build time with the standard Shader Model 5 compiler flags.
pub fn compile_shader(source: &str, entry: &CStr, profile: &CStr) -> io::Result<Vec<u8>> {
    let mut code = None;
    let mut diagnostics = None;
    // SAFETY: the source, entry point and profile are retained for the call. Includes are disabled.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("golden-procedure"),
            None,
            None,
            PCSTR(entry.as_ptr().cast()),
            PCSTR(profile.as_ptr().cast()),
            0,
            0,
            &mut code,
            Some(&mut diagnostics),
        )
    }
    .map_err(|error| {
        io::Error::other(diagnostics.as_ref().map_or_else(
            || error.to_string(),
            |blob| String::from_utf8_lossy(bytes(blob)).trim_end_matches('\0').to_owned(),
        ))
    })?;
    let code = code.ok_or_else(|| io::Error::other("D3DCompile returned no shader"))?;
    Ok(bytes(&code).to_vec())
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the compiler-owned data remains live throughout the borrow.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}
