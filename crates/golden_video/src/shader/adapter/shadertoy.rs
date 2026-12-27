use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::shader::stages::{FragmentInput, Stage};
use crate::shader::{CompileError, TEXTURE_INPUTS};

const MAX_PASSES: usize = 6;
const HEADER: &str = "// @format ShaderToy";
const PASS: &str = "// @shadertoy-pass ";

#[derive(Deserialize)]
#[serde(untagged)]
enum Document {
    Wrapped {
        #[serde(rename = "Shader")]
        shader: Shader,
    },
    Direct(Shader),
    List([Shader; 1]),
}

#[derive(Deserialize)]
struct Shader {
    renderpass: Vec<Pass>,
}

#[derive(Deserialize, Serialize)]
struct Pass {
    #[serde(default)]
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, skip_serializing)]
    code: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inputs: Vec<Input>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outputs: Vec<Output>,
}

#[derive(Deserialize, Serialize)]
struct Input {
    #[serde(alias = "type")]
    ctype: String,
    channel: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Id>,
}

#[derive(Deserialize, Serialize)]
struct Output {
    #[serde(default)]
    channel: u8,
    id: Id,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Id {
    Number(u64),
    String(String),
}

impl Id {
    fn key(&self) -> String {
        match self {
            Self::Number(number) => number.to_string(),
            Self::String(value) => value.clone(),
        }
    }
}

fn json(source: &str) -> Result<Shader, CompileError> {
    let document = serde_json::from_str::<Document>(source)
        .map_err(|error| invalid(format!("Invalid ShaderToy JSON: {error}")))?;
    Ok(match document {
        Document::Wrapped { shader } | Document::Direct(shader) | Document::List([shader]) => shader,
    })
}

pub(in crate::shader) fn to_glsl(source: &str) -> Result<String, CompileError> {
    use std::fmt::Write as _;

    let shader = json(source)?;
    let mut glsl = format!("{HEADER}\n");
    if let [pass] = shader.renderpass.as_slice()
        && pass.kind == "image"
        && pass.inputs.is_empty()
        && !pass.code.trim().is_empty()
        && !pass.code.lines().any(|line| line.starts_with(PASS))
    {
        glsl.push_str(&pass.code);
        glsl.push('\n');
        return Ok(glsl);
    }
    for pass in shader.renderpass {
        if pass.code.lines().any(|line| line.starts_with(PASS)) {
            return Err(invalid("ShaderToy source uses a reserved pass marker"));
        }
        let metadata = serde_json::to_string(&pass).map_err(|error| invalid(error.to_string()))?;
        writeln!(glsl, "{PASS}{metadata}\n{}", pass.code).unwrap();
    }
    Ok(glsl)
}

pub(in crate::shader) fn structured(source: &str) -> bool {
    source.starts_with(['{', '[']) || source.starts_with(HEADER) && source.lines().any(|line| line.starts_with(PASS))
}

fn text(source: &str) -> Result<Shader, CompileError> {
    let mut renderpass = Vec::<Pass>::new();
    for line in source.split_inclusive('\n') {
        if let Some(metadata) = line.strip_prefix(PASS) {
            if renderpass.len() == MAX_PASSES {
                return Err(invalid("Too many ShaderToy passes"));
            }
            let mut pass: Pass = serde_json::from_str(metadata)
                .map_err(|error| invalid(format!("Invalid ShaderToy pass marker: {error}")))?;
            pass.code.clear();
            renderpass.push(pass);
        } else if let Some(pass) = renderpass.last_mut() {
            pass.code.push_str(line);
        }
    }
    Ok(Shader { renderpass })
}

pub(in crate::shader) fn parse(source: &str) -> Result<Vec<(String, Stage)>, CompileError> {
    let shader = if source.starts_with(['{', '[']) {
        json(source)?
    } else {
        text(source)?
    };
    if shader.renderpass.len() > MAX_PASSES {
        return Err(invalid("Too many ShaderToy passes"));
    }
    let mut common = None;
    let mut image = None;
    let mut buffers = Vec::new();
    for pass in shader.renderpass {
        let destination = match pass.kind.as_str() {
            "common" => &mut common,
            "image" => &mut image,
            "buffer" => {
                if buffers.len() == TEXTURE_INPUTS {
                    return Err(invalid("ShaderToy supports at most four Buffer passes"));
                }
                buffers.push(pass);
                continue;
            }
            kind => return Err(invalid(format!("Unsupported ShaderToy pass type '{kind}'"))),
        };
        if destination.replace(pass).is_some() {
            return Err(invalid("Duplicate ShaderToy pass"));
        }
    }
    let image = image
        .filter(|pass| !pass.code.trim().is_empty())
        .ok_or_else(|| invalid("ShaderToy requires an Image pass with GLSL source"))?;
    let mut output_ids = HashMap::new();
    let mut slots = [const { None }; TEXTURE_INPUTS];
    let mut other = Vec::new();
    for pass in buffers {
        let [output] = pass.outputs.as_slice() else {
            return Err(invalid("A ShaderToy Buffer pass requires one output"));
        };
        let id = output.id.key();
        if id.is_empty() || output.channel != 0 || output_ids.insert(id.clone(), 0).is_some() {
            return Err(invalid("Invalid or duplicate ShaderToy buffer output"));
        }
        // ShaderToy archive output IDs identify the fixed execution slots regardless of the labels.
        if let Some(slot) = ["257", "258", "259", "260"]
            .iter()
            .position(|candidate| *candidate == id)
        {
            slots[slot] = Some((id, pass));
        } else {
            other.push((id, pass));
        }
    }
    let mut unordered = Vec::new();
    for (id, pass) in other {
        // Older standalone documents can use arbitrary IDs with the original buffer labels.
        if let Some(slot) = ["Buffer A", "Buffer B", "Buffer C", "Buffer D"]
            .iter()
            .position(|candidate| *candidate == pass.name)
            && slots[slot].is_none()
        {
            slots[slot] = Some((id, pass));
        } else {
            unordered.push((id, pass));
        }
    }
    for (slot, buffer) in slots.iter_mut().filter(|slot| slot.is_none()).zip(unordered) {
        *slot = Some(buffer);
    }
    let mut draws = Vec::with_capacity(MAX_PASSES - 1);
    for (id, pass) in slots.into_iter().flatten() {
        output_ids.insert(id, draws.len() as u8);
        draws.push(pass);
    }
    draws.push(image);
    let common = common.as_ref().map_or("", |pass| pass.code.as_str());
    draws
        .into_iter()
        .enumerate()
        .map(|(index, pass)| {
            let mut stage = Stage {
                float: pass.kind == "buffer",
                ..Stage::default()
            };
            let mut seen = [false; TEXTURE_INPUTS];
            for input in pass.inputs {
                let channel = usize::from(input.channel);
                if channel >= TEXTURE_INPUTS || std::mem::replace(&mut seen[channel], true) {
                    return Err(invalid("Invalid or duplicate ShaderToy input channel"));
                }
                stage.inputs[channel] = Some(match input.ctype.as_str() {
                    "buffer" => {
                        let writer = input
                            .id
                            .as_ref()
                            .and_then(|id| output_ids.get(&id.key()))
                            .copied()
                            .ok_or_else(|| invalid("ShaderToy input refers to a missing Buffer pass"))?;
                        if usize::from(writer) < index {
                            FragmentInput::EarlierPass(writer)
                        } else {
                            FragmentInput::PreviousFrame(writer)
                        }
                    }
                    "texture" | "video" | "webcam" => FragmentInput::Media(input.channel),
                    kind => return Err(invalid(format!("Unsupported ShaderToy input type '{kind}'"))),
                });
                stage.timed_inputs[channel] = matches!(input.ctype.as_str(), "video" | "webcam" | "buffer");
                stage.external_inputs[channel] = matches!(input.ctype.as_str(), "texture" | "video" | "webcam");
            }
            Ok((
                format!(
                    "{}\n{}",
                    super::without_version(common),
                    super::without_version(&pass.code)
                ),
                stage,
            ))
        })
        .collect()
}

fn invalid(message: impl Into<String>) -> CompileError {
    CompileError::Invalid(message.into())
}
