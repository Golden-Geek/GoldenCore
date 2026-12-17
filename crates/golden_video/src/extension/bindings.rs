use std::collections::BTreeMap;

use golden_extensions::LocalId;
use golden_parameters::ParamValue;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Declares which host values a program consumes.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoBindings {
    /// Ordered projections for each authored uniform buffer.
    #[serde(default)]
    pub uniforms: Vec<VideoUniformBinding>,
    /// Path to the authored Reference supplying the program's input texture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub texture: Option<String>,
    /// Optional live input from a declared editor tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pointer: Option<VideoPointerBinding>,
}

/// Packs a list of projections into a uniform buffer in declaration order.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoUniformBinding {
    /// Index in the program's resource table.
    pub resource: usize,
    /// Lanes written in order with explicit padding.
    pub values: Vec<VideoUniformValue>,
}

/// One or more consecutive f32 lanes in a uniform buffer.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum VideoUniformValue {
    /// A finite Float, Int, or Boolean. Booleans write 0 or 1.
    Scalar {
        /// Slash-separated path to the authored parameter.
        field: String,
    },
    /// Four lanes from a straight linear RGBA Color.
    Rgba {
        /// Slash-separated path to the authored parameter.
        field: String,
    },
    /// One lane from a package-defined mapping of an Enum value.
    Choice {
        /// Slash-separated path to the authored Enum.
        field: String,
        /// Shader values keyed by the authored Enum string.
        values: BTreeMap<String, f32>,
    },
    /// A literal lane, including any padding required by the shader layout.
    Constant {
        /// Literal f32 value.
        value: f32,
    },
}

/// Four f32 values for normalized x, y, pressure and active state.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoPointerBinding {
    /// Index of the 16-byte uniform in the program's resource table.
    pub resource: usize,
    /// The editor action whose pointer samples feed this resource.
    #[ts(type = "string")]
    pub tool: LocalId,
}

impl VideoBindings {
    #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
    pub(super) fn validate(&self, program: &super::VideoProgram) -> Result<(), String> {
        let validate_path = |path: &str| {
            if path.split('/').any(|part| part.parse::<LocalId>().is_err()) {
                return Err(format!("Invalid video parameter path {path}"));
            }
            Ok(())
        };
        let mut occupied = std::collections::BTreeSet::new();
        if let Some(resolution) = &program.resolution {
            occupied.insert(resolution.uniform);
        }
        let mut claim = |resource, size| {
            if !occupied.insert(resource) {
                return Err(format!("Video uniform resource {resource} has multiple bindings"));
            }
            match program.compute.resources.get(resource) {
                Some(super::ComputeResource::UniformBuffer { bytes }) if *bytes as usize == size && size != 0 => Ok(()),
                _ => Err(format!(
                    "Video resource {resource} must be a uniform buffer of {size} bytes"
                )),
            }
        };
        for uniform in &self.uniforms {
            claim(
                uniform.resource,
                uniform
                    .values
                    .iter()
                    .map(|value| match value {
                        VideoUniformValue::Rgba { .. } => 16,
                        _ => 4,
                    })
                    .sum(),
            )?;
            for value in &uniform.values {
                if let VideoUniformValue::Scalar { field }
                | VideoUniformValue::Rgba { field }
                | VideoUniformValue::Choice { field, .. } = value
                {
                    validate_path(field)?;
                }
                match value {
                    VideoUniformValue::Choice { values, .. }
                        if values.is_empty() || values.values().any(|value| !value.is_finite()) =>
                    {
                        return Err("A video choice requires finite numeric mappings".into());
                    }
                    VideoUniformValue::Constant { value } if !value.is_finite() => {
                        return Err("A video uniform constant must be finite".into());
                    }
                    _ => {}
                }
            }
        }
        if let Some(pointer) = &self.pointer {
            claim(pointer.resource, 16)?;
        }
        if let Some(texture) = &self.texture {
            validate_path(texture)?;
            if program.texture_input.is_none() {
                return Err("A video texture binding requires a textureInput resource".into());
            }
        }
        Ok(())
    }

    /// Evaluates typed projections and returns the bytes for each declared resource.
    pub fn pack_uniforms(
        &self,
        mut lookup: impl FnMut(&str) -> Option<ParamValue>,
    ) -> Result<Vec<(usize, Vec<u8>)>, String> {
        self.uniforms
            .iter()
            .map(|uniform| {
                let mut bytes = Vec::new();
                for value in &uniform.values {
                    value.pack(&mut lookup, &mut bytes)?;
                }
                Ok((uniform.resource, bytes))
            })
            .collect()
    }
}

impl VideoUniformValue {
    fn pack(&self, lookup: &mut impl FnMut(&str) -> Option<ParamValue>, bytes: &mut Vec<u8>) -> Result<(), String> {
        let mut write = |field: &str, lanes: &[f32]| {
            for value in lanes {
                if !value.is_finite() {
                    return Err(format!("Video parameter {field} exceeds the finite f32 range"));
                }
                bytes.extend(value.to_le_bytes());
            }
            Ok(())
        };
        match self {
            Self::Scalar { field } => {
                let value = match lookup(field) {
                    Some(ParamValue::Float(value)) => value as f32,
                    Some(ParamValue::Int(value)) => value as f32,
                    Some(ParamValue::Bool(value)) => u8::from(value) as f32,
                    _ => return Err(format!("Video parameter {field} requires a Float, Int, or Boolean")),
                };
                write(field, &[value])
            }
            Self::Rgba { field } => {
                let Some(ParamValue::Color(r, g, b, a)) = lookup(field) else {
                    return Err(format!("Video parameter {field} requires a Color"));
                };
                write(field, &[r, g, b, a].map(|value| value as f32))
            }
            Self::Choice { field, values } => {
                let Some(ParamValue::Enum(value)) = lookup(field) else {
                    return Err(format!("Video parameter {field} requires an Enum"));
                };
                let value = values
                    .get(&value)
                    .ok_or_else(|| format!("Video parameter {field} has no mapping for {value}"))?;
                write(field, &[*value])
            }
            Self::Constant { value } => {
                bytes.extend(value.to_le_bytes());
                Ok(())
            }
        }
    }
}
