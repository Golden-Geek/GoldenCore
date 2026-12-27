//! Source dialect adapters for the shared fragment compiler.

use super::{CompileError, FragmentFormat, FragmentUniform, TEXTURE_BINDINGS, TEXTURE_INPUTS};
use crate::shader::stages::FragmentInput;

mod declarations;
#[cfg(all(windows, feature = "d3d11"))]
mod glsl;
mod isf;
pub(super) use isf::{embed_vertex, metadata};
pub(super) mod shadertoy;
#[cfg(all(windows, feature = "d3d11"))]
pub(super) use glsl::{ShaderToyBuffers, fragment_source, fragment_source_with_buffers};

pub(super) const TEXTURE_NAMES: [&str; TEXTURE_BINDINGS] = [
    "goldenMedia0",
    "goldenMedia1",
    "goldenMedia2",
    "goldenMedia3",
    "goldenBuffer0",
    "goldenBuffer1",
    "goldenBuffer2",
    "goldenBuffer3",
];

pub(super) fn inspect_uniforms(format: FragmentFormat, source: &str) -> Result<Vec<FragmentUniform>, CompileError> {
    let source = source.trim_start_matches('\u{feff}').trim_start();
    match format {
        FragmentFormat::Isf => Ok(isf::source(source)?.uniforms),
        FragmentFormat::ShaderToy if shadertoy::structured(source) => {
            let fields = shadertoy::parse(source)?
                .into_iter()
                .map(|(code, _)| declarations::parse(format, without_version(&code)).map(|declared| declared.uniforms))
                .collect::<Result<Vec<_>, _>>()?;
            declarations::merge_uniforms(fields.iter().flatten())
        }
        FragmentFormat::Glsl | FragmentFormat::ShaderToy | FragmentFormat::FragCoord => {
            Ok(declarations::parse(format, without_version(source))?.uniforms)
        }
    }
}

pub(super) fn inspect_texture_inputs(
    format: FragmentFormat,
    source: &str,
) -> Result<[Option<String>; TEXTURE_INPUTS], CompileError> {
    let source = source.trim_start_matches('\u{feff}').trim_start();
    if format == FragmentFormat::ShaderToy && shadertoy::structured(source) {
        let mut names: [Option<String>; TEXTURE_INPUTS] = Default::default();
        for (code, stage) in shadertoy::parse(source)? {
            let declared = declarations::parse(format, without_version(&code))?;
            for (slot, (name, input)) in names.iter_mut().zip(stage.inputs).enumerate() {
                if matches!(input, Some(FragmentInput::Media(_)))
                    && (declared.used_textures[slot] || stage.external_inputs[slot])
                {
                    *name = Some(format!("iChannel{slot}"));
                }
            }
        }
        return Ok(names);
    }
    let declared = declarations::parse(format, without_version(source))?;
    Ok(std::array::from_fn(|slot| {
        declared.used_textures[slot].then(|| {
            declared.samplers[slot]
                .clone()
                .unwrap_or_else(|| format!("iChannel{slot}"))
        })
    }))
}

#[cfg(all(windows, feature = "d3d11"))]
pub(super) fn merge_uniforms<'a>(
    fields: impl IntoIterator<Item = &'a FragmentUniform>,
) -> Result<Vec<FragmentUniform>, CompileError> {
    declarations::merge_uniforms(fields)
}

fn without_version(source: &str) -> &str {
    let mut body = source.trim_start();
    loop {
        if body.starts_with("#version ") || body.starts_with("#version\t") {
            return body.split_once('\n').map_or("", |(_, body)| body);
        }
        let next = if body.starts_with("//") {
            body.split_once('\n')
        } else if body.starts_with("/*") {
            body.split_once("*/")
        } else {
            None
        };
        let Some((_, rest)) = next else { return source };
        body = rest.trim_start();
    }
}
