use std::{borrow::Cow, fmt::Write};

use super::{TEXTURE_NAMES, declarations, isf, without_version};
use crate::shader::stages::Stage;
use crate::shader::{CompileError, FragmentFormat, FragmentUniform, TEXTURE_BINDINGS, TEXTURE_INPUTS, uniforms};

mod isf_vertex;
mod shadertoy_compat;

// Texture loads keep filtering in Shader Model 5.0 without a sampler descriptor heap.
const SAMPLE_TEXTURE: &str = r#"
vec4 goldenStraightColor(vec4 rgba) {
    return rgba.a > 0.0 ? vec4(rgba.rgb / rgba.a, rgba.a) : vec4(0.0);
}
vec4 goldenSample(texture2D image, bool raw, vec2 uv) {
    ivec2 extent = textureSize(image, 0);
    if (any(lessThanEqual(extent, ivec2(0)))) return vec4(0.0);
    vec2 p = clamp(goldenTextureCoordinates(uv), vec2(0.0), vec2(1.0)) * vec2(extent) - 0.5;
    ivec2 base = ivec2(floor(p));
    ivec2 lo = clamp(base, ivec2(0), extent - 1);
    ivec2 hi = clamp(base + 1, ivec2(0), extent - 1);
    vec2 weight = fract(p);
    vec4 upper = mix(texelFetch(image, lo, 0), texelFetch(image, ivec2(hi.x, lo.y), 0), weight.x);
    vec4 lower = mix(texelFetch(image, ivec2(lo.x, hi.y), 0), texelFetch(image, hi, 0), weight.x);
    vec4 rgba = mix(upper, lower, weight.y);
    return raw ? rgba : goldenStraightColor(rgba);
}
vec4 goldenSample(texture2D image, vec2 uv) {
    return goldenSample(image, false, uv);
}
#define texture goldenSample
#define texture2D(image, uv) goldenSample(image, uv)
"#;

const FRAME: &str = r#"
layout(std140, binding = 0) uniform GoldenFrame {
    vec4 sizeAndTime;
    vec4 timing;
    ivec4 indices;
    vec4 date;
} goldenFrame;
"#;

const BOTTOM_LEFT: &str = r#"
vec4 goldenFragmentCoordinates() {
    return vec4(gl_FragCoord.x, goldenFrame.sizeAndTime.y - gl_FragCoord.y, gl_FragCoord.zw);
}
#define gl_FragCoord goldenFragmentCoordinates()
"#;

// Let authored parameters and locals shadow frame inputs through ordinary GLSL name lookup.
// The identity macros preserve existing preprocessor checks for these names.
const FRAME_INPUTS: &str = r#"
vec3 iResolution;
float iTime;
#define iResolution iResolution
#define iTime iTime
void goldenLoadFrameInputs() {
    iResolution = goldenFrame.sizeAndTime.xyz;
    iTime = goldenFrame.sizeAndTime.w;
}
"#;

const GLSL: &str = r#"
#define fragColor goldenOutput
#define gl_FragColor goldenOutput
#define main goldenUserMain
"#;

const SHADERTOY: &str = r#"
#define GL_ES 1
#define iGlobalTime (goldenFrame.sizeAndTime.w)
#define iTimeDelta (goldenFrame.timing.x)
#define iFrameRate (goldenFrame.timing.y)
#define iDate (goldenFrame.date)
#define iSampleRate 44100.0
int iFrame;
#define iFrame iFrame
void goldenLoadFrameIndex() {
    iFrame = goldenFrame.indices.x;
}
"#;

const FRAGCOORD: &str = r#"
#define u_resolution (goldenFrame.sizeAndTime.xy)
#define u_time (goldenFrame.sizeAndTime.w)
#define u_time_delta (goldenFrame.timing.x)
#define u_refresh_rate (goldenFrame.timing.y)
#define u_frame (goldenFrame.indices.x)
#define u_date (goldenFrame.date)
#define u_scroll 0.0
#define u_color_gamut 0
#define fragColor goldenOutput
#define gl_FragColor goldenOutput
#define main goldenUserMain
"#;

const MOUSE: &str = r#"
vec4 goldenMouse() {
    vec2 position = pointerPosition * goldenFrame.sizeAndTime.xy;
    vec2 origin = pointerOrigin * goldenFrame.sizeAndTime.xy;
    return vec4(position, goldenFrame.indices.z != 0 ? max(origin.x, 0.0001) : -origin.x,
                         goldenFrame.indices.w != 0 ? max(origin.y, 0.0001) : -origin.y);
}
#define iMouse goldenMouse()
"#;

const CHANNEL_RESOLUTION: &str = r#"
vec3 iChannelResolution[4];
vec3 goldenChannelResolution(texture2D source) {
    ivec2 extent = textureSize(source, 0);
    return vec3(vec2(extent), all(greaterThan(extent, ivec2(0))) ? 1.0 : 0.0);
}
"#;

const ISF_FRAME: &str = r#"
#define RENDERSIZE (goldenFrame.sizeAndTime.xy)
#define TIME (goldenFrame.sizeAndTime.w)
#define TIMEDELTA (goldenFrame.timing.x)
#define DATE (goldenFrame.date)
#define FRAMEINDEX (goldenFrame.indices.x)
#define PASSINDEX (goldenFrame.indices.y)
#define vv_FragNormCoord isf_FragNormCoord
#define main goldenUserMain
"#;

const ISF: &str = r#"
#define gl_FragColor goldenOutput
"#;

const ISF_IMAGES: &str = r#"
// There is only one mip level in Media and feedback textures.
vec4 goldenSample(texture2D image, vec2 uv, float bias) {
    return goldenSample(image, false, uv);
}
#undef texture2D
#define texture2D goldenSample
#define IMG_SIZE(image) vec2(textureSize(image, 0))
#define IMG_NORM_PIXEL(image, uv) goldenSample(image, uv)
#define IMG_PIXEL(image, pixel) goldenSample(image, (pixel) / IMG_SIZE(image))
#define IMG_THIS_NORM_PIXEL(image) goldenSample(image, isf_FragNormCoord)
#define IMG_THIS_PIXEL(image) IMG_PIXEL(image, gl_FragCoord.xy)
"#;

const SHADERTOY_TEXELS: &str = r#"
// Native Media and feedback textures have one mip. LOD and bias clamp to that level.
vec4 goldenSample(texture2D image, vec2 uv, float bias) {
    return goldenSample(image, false, uv);
}
vec4 goldenTextureGrad(texture2D image, vec2 uv, vec2 dx, vec2 dy) {
    return goldenSample(image, false, uv);
}
ivec2 goldenTextureSize(texture2D image, int level) {
    return textureSize(image, 0);
}
vec4 goldenTexelFetch(texture2D image, bool raw, ivec2 pixel, int level) {
    if (level != 0) return vec4(0.0);
    ivec2 size = textureSize(image, 0);
    vec4 rgba = texelFetch(image, ivec2(pixel.x, size.y - 1 - pixel.y), 0);
    return raw ? rgba : goldenStraightColor(rgba);
}
vec4 goldenTexelFetch(texture2D image, ivec2 pixel, int level) {
    return goldenTexelFetch(image, false, pixel, level);
}
#define textureSize goldenTextureSize
#define texelFetch goldenTexelFetch
#define textureLod goldenSample
#define texture2DLod goldenSample
#define texture2DLodEXT goldenSample
#define textureGrad goldenTextureGrad
#define texture2DGradEXT goldenTextureGrad
"#;

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::shader) struct ShaderToyBuffers {
    pub raw_output: bool,
    pub raw_inputs: [bool; TEXTURE_INPUTS],
    pub timed_inputs: [bool; TEXTURE_INPUTS],
}

fn textures(format: FragmentFormat, indirect: bool) -> String {
    let mut source = String::new();
    let count = if format == FragmentFormat::Isf {
        TEXTURE_BINDINGS
    } else {
        TEXTURE_INPUTS
    };
    for (slot, name) in TEXTURE_NAMES.iter().take(count).enumerate() {
        writeln!(source, "layout(binding = {}) uniform texture2D {name};", slot + 1).unwrap();
        if format != FragmentFormat::Isf && !indirect {
            writeln!(source, "#define iChannel{slot} {name}").unwrap();
        }
    }
    let coords = match format {
        FragmentFormat::Glsl => "uv",
        FragmentFormat::ShaderToy | FragmentFormat::Isf | FragmentFormat::FragCoord => "vec2(uv.x, 1.0 - uv.y)",
    };
    writeln!(source, "vec2 goldenTextureCoordinates(vec2 uv) {{ return {coords}; }}").unwrap();
    source.push_str(SAMPLE_TEXTURE);
    if format == FragmentFormat::Isf {
        source.push_str(ISF_IMAGES);
    } else if matches!(format, FragmentFormat::ShaderToy | FragmentFormat::FragCoord) {
        source.push_str(SHADERTOY_TEXELS);
    }
    source
}

pub(in crate::shader) struct Adapted {
    pub glsl: String,
    pub vertex: Option<String>,
    pub stages: Vec<Stage>,
    pub uniforms: Vec<FragmentUniform>,
}

pub(in crate::shader) fn fragment_source(format: FragmentFormat, source: &str) -> Result<Adapted, CompileError> {
    fragment_source_with_buffers(format, source, ShaderToyBuffers::default())
}

pub(in crate::shader) fn fragment_source_with_buffers(
    format: FragmentFormat,
    source: &str,
    shadertoy: ShaderToyBuffers,
) -> Result<Adapted, CompileError> {
    let source = source.trim_start_matches('\u{feff}').trim_start();
    let mut isf_vertex = None;
    let (source, prelude, mut declarations, stages, uniforms, call) = match format {
        FragmentFormat::Glsl => (
            source,
            GLSL,
            String::new(),
            vec![Stage::default()],
            vec![],
            "goldenUserMain();",
        ),
        FragmentFormat::ShaderToy => (
            source,
            SHADERTOY,
            String::new(),
            vec![Stage::default()],
            vec![],
            "mainImage(goldenOutput, gl_FragCoord.xy);",
        ),
        FragmentFormat::FragCoord => (
            source,
            FRAGCOORD,
            String::new(),
            vec![Stage::default()],
            vec![],
            if declarations::uses_main_image(source) {
                "mainImage(goldenOutput, gl_FragCoord.xy);"
            } else {
                "goldenUserMain();"
            },
        ),
        FragmentFormat::Isf => {
            let isf::IsfSource {
                body,
                vertex,
                aliases: declarations,
                stages,
                uniforms,
            } = isf::source(source)?;
            isf_vertex = vertex.map(without_version);
            (body, ISF, declarations, stages, uniforms, "goldenUserMain();")
        }
    };
    let coordinates = match format {
        FragmentFormat::Glsl => "",
        FragmentFormat::ShaderToy | FragmentFormat::Isf | FragmentFormat::FragCoord => BOTTOM_LEFT,
    };
    let indirect = shadertoy.raw_inputs.contains(&true);
    let textures = textures(format, indirect);
    let source = without_version(source);
    let mut channel_declarations = String::new();
    let mut channel_setup = String::new();
    let mut mouse = String::new();
    let (source, uniforms) = match format {
        FragmentFormat::Isf => (Cow::Borrowed(source), uniforms),
        FragmentFormat::Glsl | FragmentFormat::ShaderToy | FragmentFormat::FragCoord => {
            let declared = declarations::parse(format, source)?;
            if matches!(format, FragmentFormat::ShaderToy | FragmentFormat::FragCoord) {
                if declared.channel_resolution {
                    channel_declarations.push_str(CHANNEL_RESOLUTION);
                    for (slot, name) in TEXTURE_NAMES.iter().take(TEXTURE_INPUTS).enumerate() {
                        if declared.used_textures[slot] {
                            writeln!(
                                channel_setup,
                                "    iChannelResolution[{slot}] = goldenChannelResolution({name});"
                            )
                            .unwrap();
                        } else {
                            writeln!(channel_setup, "    iChannelResolution[{slot}] = vec3(0.0);").unwrap();
                        }
                    }
                }
                if declared.channel_time {
                    channel_declarations.push_str("float iChannelTime[4];\n");
                    for (slot, timed) in shadertoy.timed_inputs.into_iter().enumerate() {
                        let time = if timed { "iTime" } else { "0.0" };
                        writeln!(channel_setup, "    iChannelTime[{slot}] = {time};").unwrap();
                    }
                }
                if declared.mouse {
                    mouse.push_str(MOUSE);
                    if format == FragmentFormat::FragCoord {
                        if declared.mouse_xy_only {
                            mouse.push_str("#define u_mouse (iMouse.xy)\n");
                        } else {
                            mouse.push_str(
                                "vec4 goldenFragCoordMouse() {\n\
                                 \x20   vec2 origin = pointerOrigin * goldenFrame.sizeAndTime.xy;\n\
                                 \x20   return vec4(iMouse.xy, goldenFrame.indices.z != 0 ? origin : -origin);\n\
                                 }\n#define u_mouse goldenFragCoordMouse()\n",
                            );
                        }
                        mouse.push_str("#define u_drag (iMouse.xy - pointerOrigin * goldenFrame.sizeAndTime.xy)\n");
                    }
                }
                if let Some(name) = declared
                    .color_output
                    .as_deref()
                    .filter(|name| !matches!(*name, "fragColor" | "gl_FragColor"))
                {
                    writeln!(channel_declarations, "#define {name} goldenOutput").unwrap();
                }
                for (slot, sampler) in declared.samplers.iter().enumerate() {
                    if let Some(name) = sampler {
                        writeln!(channel_declarations, "#define {name} iChannel{slot}").unwrap();
                    }
                }
                if indirect {
                    shadertoy_compat::samplers(&mut channel_declarations, declared.used_textures, shadertoy.raw_inputs);
                } else {
                    channel_declarations.push_str("#define sampler2D texture2D\n");
                }
                if format == FragmentFormat::ShaderToy {
                    if declared.matrix_inverse {
                        channel_declarations.push_str(shadertoy_compat::MATRIX_INVERSE);
                    }
                    if declared.matrix_comp_mult {
                        shadertoy_compat::matrix_comp_mult(&mut channel_declarations);
                    }
                    for slot in 0..TEXTURE_INPUTS {
                        writeln!(channel_declarations, "#define iTexture{slot} iChannel{slot}").unwrap();
                    }
                    channel_declarations.push_str("#define iTexture iChannel0\n");
                }
            }
            (declared.body(source), declared.uniforms)
        }
    };
    let color_output = if shadertoy.raw_output {
        ""
    } else {
        "    goldenOutput.a = clamp(goldenOutput.a, 0.0, 1.0);\n    goldenOutput.rgb *= goldenOutput.a;\n"
    };
    let mut uniform_setup = String::new();
    uniforms::glsl(&uniforms, &mut declarations, &mut uniform_setup);
    if !uniform_setup.is_empty() {
        // Keep authored macros from rewriting host assignments, e.g. #define time time*1.1.
        writeln!(declarations, "void goldenLoadInputs() {{\n{uniform_setup}}}").unwrap();
        uniform_setup = "    goldenLoadInputs();\n".into();
    }
    let compatibility = match format {
        FragmentFormat::FragCoord => SHADERTOY,
        FragmentFormat::Isf => ISF_FRAME,
        _ => "",
    };
    let (frame_inputs, frame_setup) = match format {
        FragmentFormat::Isf => ("", ""),
        FragmentFormat::Glsl => (FRAME_INPUTS, "    goldenLoadFrameInputs();\n"),
        FragmentFormat::ShaderToy | FragmentFormat::FragCoord => (
            FRAME_INPUTS,
            "    goldenLoadFrameInputs();\n    goldenLoadFrameIndex();\n",
        ),
    };
    let vertex = if let Some(vertex) = isf_vertex {
        let link = isf_vertex::link(&source, vertex)?;
        channel_declarations = link.fragment_interface;
        channel_setup = link.fragment_setup;
        Some(format!(
            "#version 450 core\n{FRAME}\n{ISF_FRAME}\n{}\n{textures}\n{declarations}\n{vertex}\n\
             #undef main\nvoid main() {{\n{uniform_setup}    goldenUserMain();\n{}}}\n",
            link.vertex_interface, link.vertex_outputs,
        ))
    } else {
        if format == FragmentFormat::Isf {
            channel_declarations.push_str("#define isf_FragNormCoord (gl_FragCoord.xy / RENDERSIZE)\n");
        }
        None
    };
    let glsl = format!(
        "#version 450 core\n{FRAME}\nlayout(location = 0) out vec4 goldenOutput;\n{coordinates}\n{compatibility}\n{prelude}\n{frame_inputs}{textures}\n{declarations}\n{mouse}\n{channel_declarations}\n{source}\n\
         #undef main\nvoid main() {{\n    goldenOutput = vec4(0.0);\n{frame_setup}{uniform_setup}{channel_setup}    {call}\n{color_output}}}\n"
    );
    Ok(Adapted {
        glsl,
        vertex,
        stages,
        uniforms,
    })
}
