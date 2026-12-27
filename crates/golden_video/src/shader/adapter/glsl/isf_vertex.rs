use std::{collections::BTreeMap, fmt::Write};

use pp_rs::{
    pp::Preprocessor,
    token::{Punct, TokenValue},
};

use crate::shader::{CompileError, MAX_SOURCE_BYTES};

// Keep the generated interface within Shader Model 5 register limits.
const MAX_LOCATIONS: usize = 16;
const VERTEX_INTERFACE: &str = r#"
#define varying
layout(location = 0) out vec2 isf_FragNormCoord;
void isf_vertShaderInit() {
    int vertex = int(gl_VertexIndex);
    vec2 uv = vec2(float(vertex & 1), float((vertex >> 1) & 1));
    isf_FragNormCoord = vec2(uv.x, 1.0 - uv.y);
    gl_Position = vec4(isf_FragNormCoord * 2.0 - 1.0, 0.0, 1.0);
}
#define vv_vertShaderInit isf_vertShaderInit
#define gl_FragCoord vec4(isf_FragNormCoord * RENDERSIZE, 0.0, 1.0)
"#;

pub(super) struct Link {
    pub vertex_interface: String,
    pub vertex_outputs: String,
    pub fragment_interface: String,
    pub fragment_setup: String,
}

pub(super) fn link(fragment: &str, vertex: &str) -> Result<Link, CompileError> {
    let fragment_fields = varyings(fragment)?;
    let vertex_fields = varyings(vertex)?;
    let mut link = Link {
        vertex_interface: VERTEX_INTERFACE.into(),
        vertex_outputs: String::new(),
        fragment_interface: "#define varying\nlayout(location = 0) in vec2 isf_FragNormCoord;\n".into(),
        fragment_setup: String::new(),
    };
    let mut location = 1;
    for (name, field) in fragment_fields {
        if vertex_fields.get(&name) != Some(&field) {
            return Err(invalid(format!(
                "ISF varying '{name}' must match in the vertex and fragment shaders"
            )));
        }
        let Field { kind, length } = field;
        let count = length.unwrap_or(1);
        if location + count > MAX_LOCATIONS {
            return Err(invalid("Too many ISF varying locations"));
        }
        // Naga's HLSL stage signatures use individual vector locations. Marshal GLSL arrays
        // through those locations so dynamic indexing still works in the user's shader.
        for index in 0..count {
            let slot = format!("goldenIsfVarying{location}");
            writeln!(
                link.vertex_interface,
                "layout(location = {location}) out {kind} {slot};"
            )
            .unwrap();
            writeln!(
                link.fragment_interface,
                "layout(location = {location}) in {kind} {slot};"
            )
            .unwrap();
            let field = if length.is_some() {
                format!("{name}[{index}]")
            } else {
                name.clone()
            };
            writeln!(link.vertex_outputs, "    {slot} = {field};").unwrap();
            writeln!(link.fragment_setup, "    {field} = {slot};").unwrap();
            location += 1;
        }
    }
    Ok(link)
}

#[derive(PartialEq, Eq)]
struct Field {
    kind: String,
    length: Option<usize>,
}

fn varyings(source: &str) -> Result<BTreeMap<String, Field>, CompileError> {
    let mut fields = BTreeMap::new();
    let mut depth = 0usize;
    let mut statement = Vec::new();
    for (index, token) in Preprocessor::new(source).enumerate() {
        if index == 2 * MAX_SOURCE_BYTES {
            return Err(invalid("ISF varying preprocessing exceeds the token limit"));
        }
        let token = token.map_err(|(error, location)| {
            invalid(format!(
                "ISF preprocessing failed at byte {}: {error:?}",
                location.start
            ))
        })?;
        match token.value {
            TokenValue::Punct(Punct::LeftBrace) => {
                depth += 1;
                statement.clear();
            }
            TokenValue::Punct(Punct::RightBrace) => depth = depth.saturating_sub(1),
            TokenValue::Punct(Punct::Semicolon) if depth == 0 => {
                if matches!(statement.first(), Some(TokenValue::Ident(name)) if name == "varying") {
                    register_fields(&statement[1..], &mut fields)?;
                }
                statement.clear();
            }
            TokenValue::Version(_) | TokenValue::Extension(_) | TokenValue::Pragma(_) => {}
            value if depth == 0 => statement.push(value),
            _ => {}
        }
    }
    Ok(fields)
}

fn register_fields(tokens: &[TokenValue], fields: &mut BTreeMap<String, Field>) -> Result<(), CompileError> {
    let tokens = match tokens {
        [TokenValue::Ident(precision), rest @ ..] if matches!(precision.as_str(), "lowp" | "mediump" | "highp") => rest,
        _ => tokens,
    };
    let [TokenValue::Ident(kind), declarators @ ..] = tokens else {
        return Err(invalid("Invalid ISF varying declaration"));
    };
    if !matches!(kind.as_str(), "float" | "vec2" | "vec3" | "vec4") {
        return Err(invalid(format!("Unsupported ISF varying type '{kind}'")));
    }
    for declarator in declarators.split(|token| matches!(token, TokenValue::Punct(Punct::Comma))) {
        let (name, length) = match declarator {
            [TokenValue::Ident(name)] => (name, None),
            [
                TokenValue::Ident(name),
                TokenValue::Punct(Punct::LeftBracket),
                TokenValue::Integer(length),
                TokenValue::Punct(Punct::RightBracket),
            ] if (1..MAX_LOCATIONS as u64).contains(&length.value) => (name, Some(length.value as usize)),
            _ => return Err(invalid("Expected an ISF varying name or a fixed-size varying array")),
        };
        let field = Field {
            kind: kind.clone(),
            length,
        };
        if fields.insert(name.clone(), field).is_some() {
            return Err(invalid(format!("Duplicate ISF varying '{name}'")));
        }
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> CompileError {
    CompileError::Invalid(message.into())
}
