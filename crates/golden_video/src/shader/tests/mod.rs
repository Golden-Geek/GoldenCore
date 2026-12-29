use super::{
    CompileError, FragmentEffect, FragmentFormat, FragmentInput, FragmentProgram, MAX_SOURCE_BYTES, TEXTURE_INPUTS,
    inspect_uniforms,
};
use crate::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};

#[test]
fn translates_glsl_with_pixel_coordinates_and_frame_input_to_d3d11() {
    let program = FragmentProgram::compile_glsl(
        "#version 450 core\nvoid main() { fragColor = vec4(gl_FragCoord.xy / iResolution.xy, sin(iTime), 0.5); }",
    )
    .unwrap();
    assert!(program.bytecode().starts_with(b"DXBC"));
}

#[test]
fn fragcoord_preserves_both_entrypoints_and_separates_clock_from_custom_controls() {
    let common = r#"
uniform vec2 u_resolution;
uniform float u_time, u_time_delta, u_refresh_rate;
uniform int u_frame;
uniform float u_level; //0.5 [0, 1]
vec4 shade(vec2 pixel) {
    return vec4(pixel / u_resolution, mod(u_time + u_time_delta + u_refresh_rate + float(u_frame), 1.0), u_level);
}
"#;
    for entry in [
        "void main() { fragColor = shade(gl_FragCoord.xy); }",
        "void mainImage(out vec4 fragColor, in vec2 fragCoord) { fragColor = shade(fragCoord); }",
    ] {
        let source = format!("{common}\n{entry}");
        let effect = FragmentEffect::compile(FragmentFormat::FragCoord, &source).unwrap();
        assert_eq!(effect.uniform_layout().len(), 1);
        assert_eq!(effect.uniform_layout()[0].name, "u_level");
        assert_eq!(effect.uniform_layout()[0].default, super::UniformValue::Float(0.5));
        assert_eq!(
            inspect_uniforms(FragmentFormat::FragCoord, &source).unwrap(),
            effect.uniform_layout().as_ref()
        );
    }
}

#[test]
fn glsl_declarations_use_active_tokens_defaults_and_fragcoord_bounds() {
    use super::UniformValue;

    let code = r#"#version 300 es
    // uniform float commented;
    #define USE_ALT 0
    #if USE_ALT
    uniform int u_amount;
    #else
    uniform float u_amount; //0.5 [0, 1]
    #endif
    uniform highp vec3 u_tint; //0.25, 1.0, 0.0, [0.0, 1.0]
    uniform vec2 center = vec2(0.25);
    layout(location = 3) uniform int u_mode = -2;
    uniform bool enabled = true, trace;
    uniform vec4 tint = vec4(1.0, 0.0, 0.0, 1.0);
    uniform vec3 iResolution;
    uniform sampler2D iChannel0;
    void main() {
        fragColor = u_mode == -2 && enabled
            ? vec4(u_amount, u_tint.y, center.x, tint.a)
            : texture(iChannel0, gl_FragCoord.xy / iResolution.xy);
    }"#;
    let detected = inspect_uniforms(FragmentFormat::Glsl, code).unwrap();
    let program = FragmentProgram::compile_glsl(code).unwrap();
    assert_eq!(program.uniforms(), detected);
    assert_eq!(
        detected
            .iter()
            .map(|field| (field.name.as_str(), field.default))
            .collect::<Vec<_>>(),
        [
            ("u_amount", UniformValue::Float(0.5)),
            ("u_tint", UniformValue::Vector3([0.25, 1.0, 0.0])),
            ("center", UniformValue::Point([0.25; 2])),
            ("u_mode", UniformValue::Int(-2)),
            ("enabled", UniformValue::Bool(true)),
            ("trace", UniformValue::Bool(false)),
            ("tint", UniformValue::Color([1.0, 0.0, 0.0, 1.0])),
        ],
    );
    assert_eq!(detected[0].min, Some(UniformValue::Float(0.0)));
    assert_eq!(detected[0].max, Some(UniformValue::Float(1.0)));
    assert_eq!(detected[1].max, Some(UniformValue::Vector3([1.0; 3])));
    assert!(program.sampled_inputs()[0]);
}

#[test]
fn shadertoy_json_discovers_common_and_per_pass_uniforms_once() {
    use serde_json::json;
    let mut project = json!({"renderpass": [
        {"type": "common", "code": "uniform float sharedLevel; //0.5 [0, 1]"},
        {"type": "buffer", "name": "Buffer A", "outputs": [{"id": "A"}],
            "code": "uniform vec2 offset = vec2(0.0); void mainImage(out vec4 c, in vec2 p) {c = vec4(sharedLevel, offset, 1.0);}"},
        {"type": "image", "inputs": [{"ctype": "buffer", "channel": 0, "id": "A"}],
            "code": "uniform bool visible = true; void mainImage(out vec4 c, in vec2 p) {c = visible ? texture(iChannel0, p / iResolution.xy) * sharedLevel : vec4(1.0);}"}
    ]});
    let source = project.to_string();
    let metadata = inspect_uniforms(FragmentFormat::ShaderToy, &source).unwrap();
    assert_eq!(
        metadata.iter().map(|field| field.name.as_str()).collect::<Vec<_>>(),
        ["sharedLevel", "offset", "visible"]
    );
    assert!(FragmentEffect::compile(FragmentFormat::ShaderToy, &source).is_ok());
    project["renderpass"][0]["code"] = "".into();
    project["renderpass"][1]["code"] =
        "uniform float sharedLevel; void mainImage(out vec4 c, in vec2 p) {c = vec4(sharedLevel);}".into();
    project["renderpass"][2]["code"] =
        "uniform int sharedLevel; void mainImage(out vec4 c, in vec2 p) {c = vec4(float(sharedLevel));}".into();
    let conflict = project.to_string();
    for error in [
        inspect_uniforms(FragmentFormat::ShaderToy, &conflict).unwrap_err(),
        FragmentEffect::compile(FragmentFormat::ShaderToy, &conflict).unwrap_err(),
    ] {
        assert!(
            error.to_string().contains("conflicting ShaderToy declarations"),
            "{error}"
        );
    }
}

#[test]
fn shadertoy_common_can_shadow_frame_inputs_and_multiply_matrix_components() {
    let source = r#"
// @format ShaderToy
// @shadertoy-pass {"name":"Common","type":"common"}
        uniform float iTime;
        #if defined(iResolution) && defined(iFrame)
        uniform vec3 iResolution;
        uniform int iFrame;
        #endif
        float shade(float iTime, vec3 iResolution, int iFrame) {
            mat3 coefficients = matrixCompMult(mat3(iTime), mat3(iResolution.x));
            return coefficients[0][0] / (float(iFrame) + 1.0);
        }
// @shadertoy-pass {"name":"Buffer A","type":"buffer","outputs":[{"id":"A"}]}
        void mainImage(out vec4 c, in vec2 p) {
            c = vec4(shade(iTime, iResolution, iFrame));
        }
// @shadertoy-pass {"name":"Image","type":"image","inputs":[{"ctype":"buffer","channel":0,"id":"A"}]}
        #define SAMPLE(offset) textureLod(iChannel0, (p + (offset+0.0)) / iResolution.xy, 0.0)
        void mainImage(out vec4 c, in vec2 p) {
            c = SAMPLE();
        }
    "#;
    let effect = FragmentEffect::compile(FragmentFormat::ShaderToy, source).unwrap();
    assert!(effect.uniform_layout().is_empty());
}

#[test]
fn shadertoy_frame_uniforms_and_lod_compile_with_editable_inputs() {
    let source = r#"
        #ifdef GL_ES
        precision highp float;
        #endif
        uniform vec4 iMouse, iDate;
        uniform float iTime, iTimeDelta, iFrameRate, iSampleRate, iChannelTime[4];
        uniform vec3 iResolution, iChannelResolution[4];
        uniform int iFrame;
        #define sourceImage iTexture2
        vec4 sampleMedia(sampler2D image, vec2 uv) { return textureLod(image, uv, 1.0); }
        void mainImage(out vec4 c, in vec2 p) {
            vec2 uv = (p + iMouse.xy + iMouse.zw) / iResolution.xy;
            c = sampleMedia(sourceImage, uv) * (iChannelResolution[2].x + iDate.w
                + iTime + iTimeDelta + iFrameRate + float(iFrame) + iChannelTime[2] + iSampleRate);
        }
    "#;
    let effect = FragmentEffect::compile(FragmentFormat::ShaderToy, source).unwrap();
    assert_eq!(
        effect
            .uniform_layout()
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["pointerPosition", "pointerOrigin", "pointerState"],
    );
    assert_eq!(
        super::inspect_texture_inputs(FragmentFormat::ShaderToy, source).unwrap(),
        [None, None, Some("iChannel2".into()), None],
    );
}

#[test]
fn fragcoord_binds_named_samplers_alongside_explicit_channels() {
    let source = r#"// GLSL export
        #version 300 es
        precision mediump float;
        uniform sampler2D inputImage, overlayImage;
        uniform highp sampler2D iChannel0;
        uniform vec2 u_mouse;
        layout(location = 0) out highp vec4 resultColor;
        vec4 sampleMedia(sampler2D image, vec2 uv) { return textureLod(image, uv, 0.0); }
        void main() {
            vec2 uv = (gl_FragCoord.xy + u_mouse) / u_resolution;
            resultColor = sampleMedia(inputImage, uv) + sampleMedia(overlayImage, uv)
                + texture(iChannel0, uv);
        }
    "#;
    let program = FragmentProgram::compile(FragmentFormat::FragCoord, source).unwrap();
    assert_eq!(program.sampled_inputs(), [true, true, true, false]);
    assert_eq!(program.uniforms().len(), 3);
    assert_eq!(
        super::inspect_texture_inputs(FragmentFormat::FragCoord, source).unwrap(),
        [
            Some("iChannel0".into()),
            Some("inputImage".into()),
            Some("overlayImage".into()),
            None
        ],
    );
    let excess = "uniform sampler2D a, b, c, d, e; void main() { fragColor = vec4(0.0); }";
    assert!(FragmentProgram::compile(FragmentFormat::FragCoord, excess).is_err());
}

#[test]
fn editable_shadertoy_glsl_preserves_common_code_and_pass_wiring() {
    let json = serde_json::json!({"Shader": {"renderpass": [
        {"type": "common", "code": "vec4 shade() { return vec4(1.0); }"},
        {"type": "buffer", "name": "Buffer A", "code": "void mainImage(out vec4 c, in vec2 p) { c = shade(); }",
            "outputs": [{"id": 8}]},
        {"type": "image", "code": "void mainImage(out vec4 c, in vec2 p) { c = textureLod(iChannel0, p, 0.0); }",
            "inputs": [{"ctype": "buffer", "id": 8, "channel": 0}, {"ctype": "texture", "channel": 2}]}
    ]}});
    let source = super::shader_toy_glsl(&json.to_string()).unwrap();
    assert!(source.contains("\nvec4 shade()"));
    let effect = FragmentEffect::compile(FragmentFormat::ShaderToy, &source).unwrap();
    let output = TextureDescriptor {
        extent: Extent2D::new(4, 4).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        alpha_mode: AlphaMode::Premultiplied,
        color_encoding: ColorEncoding::Linear,
    };
    let stages = effect.stage_layout(output).unwrap();
    assert_eq!(stages.len(), 2);
    assert_eq!(stages[1].inputs[0], Some(FragmentInput::EarlierPass(0)));
    assert_eq!(
        super::inspect_texture_inputs(FragmentFormat::ShaderToy, &source).unwrap(),
        [None, None, Some("iChannel2".into()), None],
    );
}

#[test]
fn shadertoy_links_renamed_and_unnamed_buffers_by_output_id() {
    let document = serde_json::json!({"renderpass": [
        {"type": "buffer", "name": "Second simulation", "outputs": [{"id": 258}],
         "inputs": [{"ctype": "buffer", "channel": 1, "id": 257}],
         "code": "void mainImage(out vec4 c, in vec2 p) { c = inspectBuffer(iChannel1); }"},
        {"type": "common",
         "code": "vec4 inspectBuffer(sampler2D image) { return textureLod(image, vec2(0.5), 1.0); }"},
        {"type": "buffer", "outputs": [{"id": 257}],
         "inputs": [{"ctype": "buffer", "channel": 2, "id": 258}],
         "code": "void mainImage(out vec4 c, in vec2 p) { c = inspectBuffer(iChannel2); }"},
        {"type": "buffer", "name": "Local-only buffer", "outputs": [{"id": "aux"}],
         "code": "void mainImage(out vec4 c, in vec2 p) { c = vec4(1.0); }"},
        {"type": "image", "inputs": [
            {"ctype": "buffer", "channel": 0, "id": 258}, {"ctype": "buffer", "channel": 3, "id": "aux"}
         ], "code": "void mainImage(out vec4 c, in vec2 p) { c = inspectBuffer(iChannel0) + inspectBuffer(iChannel3); }"}
    ]})
    .to_string();
    let texture = TextureDescriptor {
        extent: Extent2D::new(4, 4).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    for source in [&document, &super::shader_toy_glsl(&document).unwrap()] {
        let effect = FragmentEffect::compile(FragmentFormat::ShaderToy, source).unwrap();
        let stages = effect.stage_layout(texture).unwrap();
        assert_eq!(stages.len(), 4);
        assert_eq!(stages[0].inputs[2], Some(FragmentInput::PreviousFrame(1)));
        assert_eq!(stages[1].inputs[1], Some(FragmentInput::EarlierPass(0)));
        assert_eq!(stages[3].inputs[0], Some(FragmentInput::EarlierPass(1)));
        assert_eq!(stages[3].inputs[3], Some(FragmentInput::EarlierPass(2)));
        assert_eq!(stages[3].program.sampled_inputs(), [true, false, false, true]);
    }
}

#[test]
fn shadertoy_compiles_constant_mix_and_runtime_inverse_without_replacing_runtime_mix() {
    let source = r#"
        #define COLOR(t) mix(vec2(0.0, 0.25), vec2(1.0, 0.75), (t))
        const vec2 color = COLOR(0.5);
        void mainImage(out vec4 c, in vec2 p) {
            mat2 transform = mat2(1.0, 0.25, 0.0, 1.0 + p.x);
            vec2 result = inverse(transform) * color;
            c = vec4(mix(result, color, bvec2(false, true)), 0.0, 1.0);
        }
    "#;
    FragmentProgram::compile(FragmentFormat::ShaderToy, source).unwrap();
}

#[test]
fn rejects_unsupported_isf_passes_and_resources_explicitly() {
    for (header, diagnostic) in [
        (r#"{"PASSES":[{"PERSISTENT":true}]}"#, "requires a TARGET"),
        (r#"{"PASSES":[{},{}]}"#, "requires a TARGET"),
        (
            r#"{"PASSES":[{"TARGET":"buffer","WIDTH":"$WIDTH/foo"},{}]}"#,
            "dimension",
        ),
        (r#"{"IMPORTED":{"mask":{"PATH":"mask.png"}}}"#, "imported images"),
        (r#"{"INPUTS":[{"NAME":"levels","TYPE":"audioFFT"}]}"#, "texture binding"),
        (
            r#"{"INPUTS":[{"NAME":"tint","TYPE":"color","DEFAULT":[1,0]}]}"#,
            "Invalid default",
        ),
        (
            r#"{"INPUTS":[{"NAME":"bad-name","TYPE":"float"}]}"#,
            "Invalid or duplicate",
        ),
    ] {
        let source = format!("/*{header}*/\nvoid main() {{ gl_FragColor = vec4(1.0); }}");
        let error = FragmentEffect::compile(FragmentFormat::Isf, &source).unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
}

#[test]
fn isf_layout_resolves_dimensions_precision_and_latest_earlier_writer() {
    let program = FragmentEffect::compile(
        FragmentFormat::Isf,
        r#"/*{
        "INPUTS":[{"NAME":"divisor","TYPE":"float","DEFAULT":2.0}],
        "PASSES":[
            {"TARGET":"buffer","WIDTH":"($WIDTH + 8) / $divisor","HEIGHT":"$HEIGHT * 0.25","FLOAT":1},
            {"TARGET":"buffer","WIDTH":12,"HEIGHT":"1e+1"},
            {}
        ]
    }*/
    void main() {
        gl_FragColor = PASSINDEX == 0 ? vec4(2.0, 0.0, 1.0, 1.0) : IMG_THIS_NORM_PIXEL(buffer);
    }"#,
    )
    .unwrap();
    let target = TextureDescriptor {
        extent: Extent2D::new(88, 80).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let passes = program.stage_layout(target).unwrap();
    assert_eq!(passes.len(), 3);
    assert_eq!(passes[0].target.extent, Extent2D::new(48, 20).unwrap());
    assert_eq!(passes[0].target.format, PixelFormat::Rgba32Float);
    assert_eq!(passes[0].inputs[TEXTURE_INPUTS..], [None; 4]);
    assert_eq!(passes[1].target.extent, Extent2D::new(12, 10).unwrap());
    assert_eq!(
        passes[1].inputs[TEXTURE_INPUTS..],
        [Some(FragmentInput::EarlierPass(0)), None, None, None]
    );
    assert_eq!(passes[2].target, target);
    assert_eq!(
        passes[2].inputs[TEXTURE_INPUTS..],
        [Some(FragmentInput::EarlierPass(1)), None, None, None]
    );
    assert!(passes[2].program.sampled_bindings()[TEXTURE_INPUTS]);
    let tuned = program
        .stage_layout_with_uniforms(target, |field| {
            assert_eq!(field.name, "divisor");
            assert_eq!(field.default, super::UniformValue::Float(2.0));
            Some(super::UniformValue::Float(4.0))
        })
        .unwrap();
    assert_eq!(tuned[0].target.extent, Extent2D::new(24, 20).unwrap());
    assert_eq!(
        tuned[0].program.bytecode().as_ptr(),
        passes[0].program.bytecode().as_ptr()
    );
}

#[test]
fn isf_persistent_reads_the_last_writer_before_the_first_write_of_each_frame() {
    let program = FragmentEffect::compile(
        FragmentFormat::Isf,
        r#"/*{
            "PASSES":[{"TARGET":"state","PERSISTENT":true}, {"TARGET":"state"}, {}]
        }*/
        void main() { gl_FragColor = IMG_THIS_NORM_PIXEL(state); }"#,
    )
    .unwrap();
    let stages = program
        .stage_layout(TextureDescriptor {
            extent: Extent2D::new(16, 16).unwrap(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        })
        .unwrap();
    assert_eq!(stages[0].inputs[TEXTURE_INPUTS], Some(FragmentInput::PreviousFrame(1)));
    assert_eq!(stages[1].inputs[TEXTURE_INPUTS], Some(FragmentInput::EarlierPass(0)));
    assert_eq!(stages[2].inputs[TEXTURE_INPUTS], Some(FragmentInput::EarlierPass(1)));
}

#[test]
fn shadertoy_json_compiles_common_and_binds_each_pass_in_buffer_order() {
    let effect = FragmentEffect::compile(
        FragmentFormat::ShaderToy,
        r#"{"Shader":{"renderpass":[
        {"type":"image","code":"void mainImage(out vec4 c, in vec2 p) { c = texture(iChannel1,p/iResolution.xy); }",
            "inputs":[{"ctype":"buffer","channel":1,"id":"258"}]},
        {"type":"buffer","name":"Buffer B","outputs":[{"id":258,"channel":0}],
            "code":"void mainImage(out vec4 c,in vec2 p) { c = texture(iChannel2,p/iChannelResolution[2].xy); }",
            "inputs":[{"ctype":"buffer","channel":2,"id":257}]},
        {"type":"common","code":"vec4 previous(vec2 uv) { return texture(iChannel0,uv)+texture(iChannel1,uv); }"},
        {"type":"buffer","name":"Buffer A","outputs":[{"id":257,"channel":0}],
            "code":"void mainImage(out vec4 c, in vec2 p) { c = previous(p/iResolution.xy); }",
            "inputs":[{"ctype":"buffer","channel":0,"id":257},{"ctype":"buffer","channel":1,"id":258}]}
    ]}}"#,
    )
    .unwrap();
    let output = TextureDescriptor {
        extent: Extent2D::new(8, 4).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let stages = effect.stage_layout(output).unwrap();
    assert_eq!(stages.len(), 3);
    assert_eq!(stages[0].target.format, PixelFormat::Rgba32Float);
    assert_eq!(stages[1].target.format, PixelFormat::Rgba32Float);
    assert_eq!(stages[2].target, output);
    assert_eq!(stages[0].inputs[0], Some(FragmentInput::PreviousFrame(0)));
    assert_eq!(stages[0].inputs[1], Some(FragmentInput::PreviousFrame(1)));
    assert_eq!(stages[1].inputs[2], Some(FragmentInput::EarlierPass(0)));
    assert_eq!(stages[2].inputs[1], Some(FragmentInput::EarlierPass(1)));
    assert_ne!(stages[0].program.bytecode(), stages[1].program.bytecode());
    assert!(
        stages
            .iter()
            .all(|stage| stage.program.effect() == stages[0].program.effect())
    );
}

#[test]
fn shadertoy_json_rejects_unknown_buffer_ids_and_duplicate_channels() {
    let shader = |inputs| {
        format!(
            r#"{{"renderpass":[
        {{"type":"image","code":"void mainImage(out vec4 c,in vec2 p) {{ c=vec4(1.0); }}","inputs":{inputs}}}
    ]}}"#
        )
    };
    for (inputs, expected) in [
        (r#"[{"ctype":"buffer","channel":0,"id":257}]"#, "missing Buffer"),
        (
            r#"[{"ctype":"texture","channel":0},{"ctype":"texture","channel":0}]"#,
            "duplicate",
        ),
        (r#"[{"ctype":"cubemap","channel":3}]"#, "Unsupported ShaderToy input"),
    ] {
        assert!(
            FragmentEffect::compile(FragmentFormat::ShaderToy, &shader(inputs))
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
}
#[test]
fn compiles_independent_texture_slots_in_each_dialect() {
    for (format, source, expected) in [
        (
            FragmentFormat::Glsl,
            "void main() { fragColor = texture(iChannel1, vec2(0.5)); }",
            [false, true, false, false],
        ),
        (
            FragmentFormat::ShaderToy,
            "void mainImage(out vec4 color, in vec2 p) { color = texture(iChannel3, p / iResolution.xy); }",
            [false, false, false, true],
        ),
        (
            FragmentFormat::Isf,
            r#"/*{"INPUTS":[{"NAME":"source","TYPE":"image"},{"NAME":"overlay","TYPE":"image"}]}*/
            void main() { gl_FragColor = IMG_THIS_NORM_PIXEL(overlay); }"#,
            [false, true, false, false],
        ),
    ] {
        let program = FragmentProgram::compile(format, source).unwrap();
        assert!(program.bytecode().starts_with(b"DXBC"));
        assert_eq!(program.sampled_inputs(), expected, "{format:?}");
    }
}

#[test]
fn rejects_unbound_resources_invalid_source_and_oversize_source() {
    for source in [
        "void main() { fragColor = missing; }",
        "layout(binding = 1) uniform User { vec4 color; } user; void main() { fragColor = user.color; }",
        "layout(location = 0) in vec4 varyingColor; void main() { fragColor = varyingColor; }",
        "layout(location = 1) out vec4 extra; void main() { fragColor = extra = vec4(1.0); }",
    ] {
        assert!(matches!(
            FragmentProgram::compile_glsl(source),
            Err(CompileError::Invalid(_))
        ));
    }
    assert!(matches!(
        FragmentProgram::compile_glsl(&"x".repeat(MAX_SOURCE_BYTES + 1)),
        Err(CompileError::Size)
    ));
}
#[test]
fn glsl_functions_emit_resource_free_hlsl_and_keep_the_wrapper_callable() {
    let hlsl = crate::shader::lower_glsl_functions_hlsl(
        "vec3 adjust(vec3 v) { return normalize(v) * 2.0; }\nvoid mgAbi(inout vec3 v) { v = adjust(v); }",
    )
    .unwrap();
    assert!(hlsl.contains("void mgAbi(") && hlsl.contains("inout float3"), "{hlsl}");
    assert!(!hlsl.contains("numthreads") && !hlsl.contains("register("));
    assert!(crate::shader::lower_glsl_functions_hlsl("float g; float f() { return g; }").is_err());
    assert!(
        crate::shader::lower_glsl_functions_hlsl("float f(int i) { float localData[4096]; return localData[i]; }")
            .is_err()
    );
    assert!(
        crate::shader::lower_glsl_functions_hlsl("float f(float x) { while (x > 0) { x -= 1; } return x; }").is_err()
    );
}
#[test]
fn isf_accepts_a_commented_preamble_and_keeps_real_metadata_errors() {
    let source = "\u{feff}\n// Shader name\r\n/* license */\n#version 120\n\
                  /*{\"INPUTS\":[{\"NAME\":\"amount\",\"TYPE\":\"float\",\"DEFAULT\":0.75}]}*/\n\
                  void main() { gl_FragColor = vec4(amount); }";
    let program = FragmentProgram::compile(FragmentFormat::Isf, source).unwrap();
    assert_eq!(program.uniforms()[0].default, super::UniformValue::Float(0.75));
    assert!(
        inspect_uniforms(FragmentFormat::Isf, "// Only a comment\nvoid main() {}")
            .unwrap_err()
            .to_string()
            .contains("missing its JSON metadata")
    );
    assert!(
        inspect_uniforms(FragmentFormat::Isf, "/* license */\n/*{broken}*/\nvoid main() {}")
            .unwrap_err()
            .to_string()
            .contains("Invalid ISF metadata")
    );
}

#[test]
fn isf_accepts_numeric_boolean_defaults_and_shader_macros_over_authored_inputs() {
    let source = r#"
        /*{"INPUTS":[{"NAME":"speed","TYPE":"float","DEFAULT":0.5},
                     {"NAME":"invert","TYPE":"bool","DEFAULT":1.0}]}*/
        #define speed speed*1.1
        void main() { gl_FragColor = vec4(invert ? speed : 0.0); }
    "#;
    let program = FragmentProgram::compile(FragmentFormat::Isf, source).unwrap();
    assert_eq!(program.uniforms()[1].default, super::UniformValue::Bool(true));
    assert!(inspect_uniforms(FragmentFormat::Isf, &source.replace("1.0", "0.5")).is_err());
}

#[test]
fn isf_vertex_is_optional_and_reports_mismatched_varyings() {
    let fragment = "/*{}*/\nvoid main() { gl_FragColor = vec4(1.0); }";
    for default in [
        "",
        "void main() { isf_vertShaderInit(); }",
        "void main() { vv_vertShaderInit(); }",
    ] {
        assert_eq!(super::embed_isf_vertex(fragment, default).unwrap(), fragment);
    }

    let fragment = "/*{}*/\nvarying vec2 position;\nvoid main() { gl_FragColor = vec4(position, 0.0, 1.0); }";
    let linked = super::embed_isf_vertex(
        fragment,
        "varying vec2 position;\nvoid main() { isf_vertShaderInit(); position = isf_FragNormCoord; }",
    )
    .unwrap();
    assert!(
        FragmentProgram::compile(FragmentFormat::Isf, &linked)
            .unwrap()
            .vertex_bytecode()
            .unwrap()
            .starts_with(b"DXBC")
    );
    let code = super::embed_isf_vertex(
        fragment,
        "varying vec3 position;\nvoid main() { isf_vertShaderInit(); position = vec3(1.0); }",
    )
    .unwrap();
    assert!(
        FragmentProgram::compile(FragmentFormat::Isf, &code)
            .unwrap_err()
            .to_string()
            .contains("varying 'position' must match")
    );
}
