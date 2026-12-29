//! Extract authored uniforms from active top-level GLSL declarations.

#[cfg(all(windows, feature = "d3d11"))]
use std::borrow::Cow;
use std::{collections::HashMap, ops::Range};

use pp_rs::{
    pp::Preprocessor,
    token::{Punct, Token, TokenValue},
};

use super::super::{CompileError, FragmentFormat, FragmentUniform, MAX_SOURCE_BYTES, TEXTURE_INPUTS, UniformValue};

mod values;

const MAX_UNIFORMS: usize = 64;
const MAX_TOKENS: usize = 2 * MAX_SOURCE_BYTES;

pub(super) struct Declarations {
    ranges: Vec<Range<usize>>,
    constant_mix: Vec<Range<usize>>,
    pub uniforms: Vec<FragmentUniform>,
    pub samplers: [Option<String>; TEXTURE_INPUTS],
    pub used_textures: [bool; TEXTURE_INPUTS],
    pub mouse: bool,
    #[cfg_attr(not(all(windows, feature = "d3d11")), allow(dead_code))]
    pub mouse_xy_only: bool,
    #[cfg_attr(not(all(windows, feature = "d3d11")), allow(dead_code))]
    pub color_output: Option<String>,
    #[cfg_attr(not(all(windows, feature = "d3d11")), allow(dead_code))]
    pub channel_resolution: bool,
    #[cfg_attr(not(all(windows, feature = "d3d11")), allow(dead_code))]
    pub channel_time: bool,
    #[cfg_attr(not(all(windows, feature = "d3d11")), allow(dead_code))]
    pub matrix_inverse: bool,
    #[cfg_attr(not(all(windows, feature = "d3d11")), allow(dead_code))]
    pub matrix_comp_mult: bool,
}

#[cfg(all(windows, feature = "d3d11"))]
impl Declarations {
    pub fn body<'a>(&self, source: &'a str) -> Cow<'a, str> {
        if self.ranges.is_empty() && self.constant_mix.is_empty() {
            return Cow::Borrowed(source);
        }
        let mut bytes = source.as_bytes().to_vec();
        for range in &self.ranges {
            for byte in &mut bytes[range.clone()] {
                if !matches!(*byte, b'\n' | b'\r') {
                    *byte = b' ';
                }
            }
        }
        let mut body = String::from_utf8(bytes).expect("source ranges start and end at ASCII token boundaries");
        // Naga folds the equivalent arithmetic, but cannot fold floating-point mix in GLSL constants.
        // Limit the macro to the initializer so runtime calls retain their overloads and evaluation rules.
        for range in self.constant_mix.iter().rev() {
            body.insert_str(range.end, "\n#undef mix\n");
            body.insert_str(
                range.start,
                "\n#define mix(x, y, a) (((x) * (1.0 - (a))) + ((y) * (a)))\n",
            );
        }
        Cow::Owned(body)
    }
}

pub(super) fn parse(format: FragmentFormat, source: &str) -> Result<Declarations, CompileError> {
    let mut declarations = Declarations {
        ranges: Vec::new(),
        constant_mix: Vec::new(),
        uniforms: Vec::new(),
        samplers: Default::default(),
        used_textures: [false; TEXTURE_INPUTS],
        mouse: false,
        mouse_xy_only: false,
        color_output: None,
        channel_resolution: false,
        channel_time: false,
        matrix_inverse: false,
        matrix_comp_mult: false,
    };
    let mut seen = HashMap::new();
    let mut samplers = Vec::new();
    let mut identifiers = Vec::new();
    let mut array_tokens = 0u8;
    let mut depth = 0usize;
    let mut statement = Vec::new();
    let mut preprocessor = Preprocessor::new(source);
    for (name, value) in [
        ("iChannel0", "iChannel0"),
        ("iChannel1", "iChannel1"),
        ("iChannel2", "iChannel2"),
        ("iChannel3", "iChannel3"),
        ("iTime", "iTime"),
        ("iResolution", "iResolution"),
    ] {
        preprocessor.add_define(name, value).expect("valid host GLSL macro");
    }
    if matches!(format, FragmentFormat::ShaderToy | FragmentFormat::FragCoord) {
        for (name, value) in [
            ("GL_ES", "1"),
            ("iMouse", "iMouse"),
            ("iDate", "iDate"),
            ("iFrame", "iFrame"),
            ("iChannelResolution", "iChannelResolution"),
            ("iChannelTime", "iChannelTime"),
        ] {
            preprocessor.add_define(name, value).expect("valid host GLSL macro");
        }
    }
    if format == FragmentFormat::ShaderToy {
        for (name, value) in [
            ("iTexture", "iChannel0"),
            ("iTexture0", "iChannel0"),
            ("iTexture1", "iChannel1"),
            ("iTexture2", "iChannel2"),
            ("iTexture3", "iChannel3"),
        ] {
            preprocessor.add_define(name, value).expect("valid host GLSL macro");
        }
    }
    for (index, token) in preprocessor.enumerate() {
        if index == MAX_TOKENS {
            return Err(invalid("GLSL uniform preprocessing exceeds the token limit"));
        }
        let token = token.map_err(|(error, location)| {
            invalid(format!(
                "GLSL preprocessing failed at byte {}: {error:?}",
                location.start
            ))
        })?;
        if let Some(name) = ident(&token) {
            declarations.mouse |= matches!(
                (format, name),
                (FragmentFormat::ShaderToy, "iMouse") | (FragmentFormat::FragCoord, "iMouse" | "u_mouse" | "u_drag")
            );
            declarations.channel_resolution |= name == "iChannelResolution";
            declarations.channel_time |= name == "iChannelTime";
            declarations.matrix_inverse |= name == "inverse";
            declarations.matrix_comp_mult |= name == "matrixCompMult";
        }
        // Retain the three tokens following a channel array reference for constant-index inspection.
        let name = ident(&token);
        if array_tokens > 0 || name.is_some_and(|name| name.starts_with("iChannel") || name.starts_with("iTexture")) {
            identifiers.push(token.clone());
        }
        array_tokens = if matches!(name, Some("iChannelResolution" | "iChannelTime")) {
            3
        } else {
            array_tokens.saturating_sub(1)
        };
        match token.value {
            TokenValue::Punct(Punct::LeftBrace) => {
                depth += 1;
                statement.clear();
            }
            TokenValue::Punct(Punct::RightBrace) => {
                depth = depth.saturating_sub(1);
            }
            TokenValue::Punct(Punct::Semicolon) if depth == 0 => {
                if format == FragmentFormat::ShaderToy
                    && let Some(range) = constant_mix(source, &statement, &token)
                {
                    declarations.constant_mix.push(range);
                }
                if format == FragmentFormat::FragCoord
                    && let Some((range, name)) = color_output(source, &statement, &token)
                {
                    if declarations.color_output.replace(name.into()).is_some() {
                        return Err(invalid("Only one FragCoord color output is supported"));
                    }
                    declarations.ranges.push(range);
                } else if let Some((range, uniforms, names, mouse_xy_only)) =
                    declaration(format, source, &statement, &token)?
                {
                    declarations.ranges.push(range);
                    samplers.extend(names);
                    declarations.mouse_xy_only |= mouse_xy_only;
                    for uniform in uniforms {
                        if seen.contains_key(&uniform.name) {
                            return Err(invalid(format!("Duplicate uniform '{}'", uniform.name)));
                        }
                        insert_uniform(&mut seen, &mut declarations.uniforms, &uniform)?;
                    }
                }
                statement.clear();
            }
            TokenValue::Version(_) | TokenValue::Extension(_) | TokenValue::Pragma(_) => {}
            _ if depth == 0 => statement.push(token),
            _ => {}
        }
    }
    let mut tokens = identifiers.iter().peekable();
    while let Some(token) = tokens.next() {
        let Some(name) = ident(token) else { continue };
        if let Some(slot) = channel_slot(format, name) {
            declarations.used_textures[slot] = true;
        } else if matches!(format, FragmentFormat::ShaderToy | FragmentFormat::FragCoord)
            && matches!(name, "iChannelResolution" | "iChannelTime")
        {
            let index = tokens
                .next_if(|token| punct(token, Punct::LeftBracket))
                .and_then(|_| tokens.next_if(|token| matches!(token.value, TokenValue::Integer(_))));
            if let Some(Token {
                value: TokenValue::Integer(index),
                ..
            }) = index
                && tokens.next_if(|token| punct(token, Punct::RightBracket)).is_some()
            {
                if let Some(used) = declarations.used_textures.get_mut(index.value as usize) {
                    *used = true;
                }
            } else {
                declarations.used_textures.fill(true);
            }
        }
    }
    for name in samplers {
        if seen.insert(name.clone(), usize::MAX).is_some() {
            return Err(invalid(format!("Duplicate uniform '{name}'")));
        }
        let slot = (0..TEXTURE_INPUTS)
            .find(|&slot| !declarations.used_textures[slot])
            .ok_or_else(|| invalid("Only four 2D Media texture inputs are supported"))?;
        declarations.used_textures[slot] = true;
        declarations.samplers[slot] = Some(name);
    }
    if declarations.mouse {
        for field in mouse_inputs() {
            if let Some(&index) = seen.get(&field.name) {
                if index == usize::MAX
                    || std::mem::discriminant(&declarations.uniforms[index].default)
                        != std::mem::discriminant(&field.default)
                {
                    return Err(invalid(format!("Invalid Interaction parameter '{}'", field.name)));
                }
            } else {
                insert_uniform(&mut seen, &mut declarations.uniforms, &field)?;
            }
        }
    }
    Ok(declarations)
}

fn constant_mix(source: &str, tokens: &[Token], end: &Token) -> Option<Range<usize>> {
    let first = tokens.first()?;
    let start = first.location.start as usize;
    let stop = end.location.end as usize;
    (source.get(start..first.location.end as usize) == Some("const")
        && source.get(end.location.start as usize..stop) == Some(";")
        && !source[..start]
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .trim_start()
            .starts_with('#')
        && tokens
            .windows(2)
            .any(|pair| ident(&pair[0]) == Some("mix") && punct(&pair[1], Punct::LeftParen)))
    .then_some(start..stop)
}

type UniformStatement = (Range<usize>, Vec<FragmentUniform>, Vec<String>, bool);

fn declaration(
    format: FragmentFormat,
    source: &str,
    tokens: &[Token],
    end: &Token,
) -> Result<Option<UniformStatement>, CompileError> {
    let Some(storage) = tokens.iter().position(|token| ident(token) == Some("uniform")) else {
        return Ok(None);
    };
    let first = &tokens[0];
    let keyword = &tokens[storage];
    let start = first.location.start as usize;
    let stop = end.location.end as usize;
    // Macro-generated declarations do not have a contiguous authored span to remove.
    let keyword_position = keyword.location.start as usize;
    if start > keyword_position
        || keyword.location.end > end.location.start
        || source.get(keyword_position..keyword.location.end as usize) != Some("uniform")
        || source[..start]
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .trim_start()
            .starts_with('#')
        || source.get(end.location.start as usize..stop) != Some(";")
        || (storage != 0 && (ident(first) != Some("layout") || !punct(&tokens[storage - 1], Punct::RightParen)))
    {
        return Ok(None);
    }
    let mut suffix = &tokens[storage + 1..];
    if suffix
        .first()
        .and_then(ident)
        .is_some_and(|word| matches!(word, "lowp" | "mediump" | "highp"))
    {
        suffix = &suffix[1..];
    }
    let Some((ty, names)) = suffix.split_first().and_then(|(ty, names)| Some((ident(ty)?, names))) else {
        return Ok(None);
    };
    let groups = comma_groups(names);
    let mut uniforms = Vec::new();
    let mut samplers = Vec::new();
    let mut mouse_xy_only = false;
    for group in &groups {
        let Some((name, rest)) = group.split_first().and_then(|(name, rest)| Some((ident(name)?, rest))) else {
            return Ok(None);
        };
        if format == FragmentFormat::FragCoord && name == "u_mouse" && ty == "vec2" && rest.is_empty() {
            mouse_xy_only = true;
            continue;
        }
        if let Some((host_type, array_len)) = host_uniform(format, name) {
            if ty != host_type || !has_extent(rest, array_len) {
                return Err(invalid(format!("Invalid declaration of host uniform '{name}'")));
            }
            continue;
        }
        if ty == "sampler2D" && format == FragmentFormat::FragCoord {
            if !rest.is_empty() || name.len() > 128 || !name.is_ascii() || name.starts_with("gl_") {
                return Err(invalid(format!("Unsupported 2D sampler declaration '{name}'")));
            }
            samplers.push(name.to_owned());
            continue;
        }
        let Some(zero) = values::zero(ty) else {
            // Preserve unsupported resource declarations for the compiler's ordinary validation.
            return Ok(None);
        };
        if !name.is_ascii() || name.len() > 128 || name.starts_with("gl_") {
            return Err(invalid(format!("Invalid GLSL uniform name '{name}'")));
        }
        let mut uniform = FragmentUniform {
            name: name.into(),
            label: None,
            default: zero,
            min: None,
            max: None,
        };
        match rest {
            [] => {}
            [equal, initializer @ ..] if punct(equal, Punct::Equal) => {
                uniform.default = values::literal(ty, zero, initializer)
                    .ok_or_else(|| invalid(format!("Unsupported initializer for uniform '{name}'")))?;
            }
            _ => return Ok(None),
        }
        if groups.len() == 1 {
            values::annotation(source, stop, ty, &mut uniform)?;
        }
        uniforms.push(uniform);
    }
    Ok(Some((start..stop, uniforms, samplers, mouse_xy_only)))
}

fn color_output<'a>(source: &str, mut tokens: &'a [Token], end: &Token) -> Option<(Range<usize>, &'a str)> {
    let first = tokens.first()?;
    let start = first.location.start as usize;
    let stop = end.location.end as usize;
    if source.get(start..first.location.end as usize) != ident(first)
        || source.get(end.location.start as usize..stop) != Some(";")
    {
        return None;
    }
    if let [layout, open, location, equal, index, close, rest @ ..] = tokens
        && ident(layout) == Some("layout")
        && punct(open, Punct::LeftParen)
        && ident(location) == Some("location")
        && punct(equal, Punct::Equal)
        && matches!(&index.value, TokenValue::Integer(value) if value.value == 0)
        && punct(close, Punct::RightParen)
    {
        tokens = rest;
    }
    let [output, rest @ ..] = tokens else { return None };
    let rest = match rest {
        [precision, rest @ ..] if matches!(ident(precision), Some("lowp" | "mediump" | "highp")) => rest,
        _ => rest,
    };
    let [ty, name] = rest else { return None };
    if ident(output) == Some("out") && ident(ty) == Some("vec4") {
        Some((start..stop, ident(name)?))
    } else {
        None
    }
}

pub(super) fn channel_slot(format: FragmentFormat, name: &str) -> Option<usize> {
    let slot = name.strip_prefix("iChannel").or_else(|| {
        (format == FragmentFormat::ShaderToy)
            .then(|| {
                name.strip_prefix("iTexture")
                    .map(|slot| if slot.is_empty() { "0" } else { slot })
            })
            .flatten()
    })?;
    match slot.as_bytes() {
        [slot @ b'0'..=b'3'] => Some(usize::from(slot - b'0')),
        _ => None,
    }
}

fn host_uniform(format: FragmentFormat, name: &str) -> Option<(&'static str, Option<u64>)> {
    match (format, name) {
        (FragmentFormat::FragCoord, "u_resolution" | "u_drag") => Some(("vec2", None)),
        (FragmentFormat::FragCoord, "u_time" | "u_time_delta" | "u_refresh_rate" | "u_scroll") => Some(("float", None)),
        (FragmentFormat::FragCoord, "u_frame" | "u_color_gamut") => Some(("int", None)),
        (FragmentFormat::FragCoord, "u_date" | "u_mouse") => Some(("vec4", None)),
        (_, "iResolution") => Some(("vec3", None)),
        (_, "iTime") | (FragmentFormat::ShaderToy | FragmentFormat::FragCoord, "iGlobalTime") => Some(("float", None)),
        (FragmentFormat::ShaderToy | FragmentFormat::FragCoord, "iTimeDelta" | "iFrameRate" | "iSampleRate") => {
            Some(("float", None))
        }
        (FragmentFormat::ShaderToy | FragmentFormat::FragCoord, "iMouse" | "iDate") => Some(("vec4", None)),
        (FragmentFormat::ShaderToy | FragmentFormat::FragCoord, "iFrame") => Some(("int", None)),
        (FragmentFormat::ShaderToy | FragmentFormat::FragCoord, "iChannelResolution") => Some(("vec3", Some(4))),
        (FragmentFormat::ShaderToy | FragmentFormat::FragCoord, "iChannelTime") => Some(("float", Some(4))),
        _ if channel_slot(format, name).is_some() => Some(("sampler2D", None)),
        _ => None,
    }
}

fn mouse_inputs() -> [FragmentUniform; 3] {
    use UniformValue::{Int, Point};
    [
        ("pointerPosition", "Pointer Position", Point([0.0; 2]), Point([1.0; 2])),
        ("pointerOrigin", "Click Origin", Point([0.0; 2]), Point([1.0; 2])),
        ("pointerState", "Pointer State", Int(0), Int(7)),
    ]
    .map(|(name, label, default, max)| FragmentUniform {
        name: name.into(),
        label: Some(format!("Interaction/{label}")),
        default,
        min: Some(default),
        max: Some(max),
    })
}

#[cfg(all(windows, feature = "d3d11"))]
pub(super) fn uses_main_image(source: &str) -> bool {
    let mut previous = false;
    for token in Preprocessor::new(source).take(MAX_TOKENS).map_while(Result::ok) {
        let name = ident(&token);
        if previous && matches!(name, Some("main" | "mainImage")) {
            return name == Some("mainImage");
        }
        previous = name == Some("void");
    }
    false
}

fn has_extent(tokens: &[Token], extent: Option<u64>) -> bool {
    match (tokens, extent) {
        ([], None) => true,
        ([open, size, close], Some(extent)) => {
            punct(open, Punct::LeftBracket)
                && punct(close, Punct::RightBracket)
                && matches!(&size.value, TokenValue::Integer(size) if size.value == extent)
        }
        _ => false,
    }
}

pub(super) fn merge_uniforms<'a>(
    fields: impl IntoIterator<Item = &'a FragmentUniform>,
) -> Result<Vec<FragmentUniform>, CompileError> {
    let mut seen = HashMap::new();
    let mut uniforms = Vec::new();
    for field in fields {
        insert_uniform(&mut seen, &mut uniforms, field)?;
    }
    Ok(uniforms)
}

fn insert_uniform(
    seen: &mut HashMap<String, usize>,
    uniforms: &mut Vec<FragmentUniform>,
    field: &FragmentUniform,
) -> Result<(), CompileError> {
    if let Some(&index) = seen.get(&field.name) {
        if &uniforms[index] != field {
            return Err(invalid(format!(
                "Uniform '{}' has conflicting ShaderToy declarations",
                field.name
            )));
        }
        return Ok(());
    }
    if uniforms.len() == MAX_UNIFORMS {
        return Err(invalid("Too many shader uniforms"));
    }
    seen.insert(field.name.clone(), uniforms.len());
    uniforms.push(field.clone());
    Ok(())
}

fn comma_groups(tokens: &[Token]) -> Vec<&[Token]> {
    let mut depth = 0usize;
    tokens
        .split(|token| match token.value {
            TokenValue::Punct(Punct::LeftParen) => {
                depth += 1;
                false
            }
            TokenValue::Punct(Punct::RightParen) => {
                depth = depth.saturating_sub(1);
                false
            }
            TokenValue::Punct(Punct::Comma) => depth == 0,
            _ => false,
        })
        .collect()
}

fn ident(token: &Token) -> Option<&str> {
    match &token.value {
        TokenValue::Ident(word) => Some(word),
        _ => None,
    }
}

fn punct(token: &Token, mark: Punct) -> bool {
    token.value == TokenValue::Punct(mark)
}

fn invalid(message: impl Into<String>) -> CompileError {
    CompileError::Invalid(message.into())
}
