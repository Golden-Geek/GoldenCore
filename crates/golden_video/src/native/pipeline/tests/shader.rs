use std::rc::Rc;

use golden_time::{PlaybackRate, ShowPosition, SystemClock, TimeAuthority};

use super::*;
use crate::native::tests::pixels::readback;
use crate::shader::{FragmentFormat, FragmentProgram, TEXTURE_BINDINGS, UniformValue};

#[test]
#[ignore = "requires an explicitly available Windows hardware D3D11 adapter"]
fn hardware_isf_custom_vertex_and_legacy_sampling() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let gpu = Device::new(adapter.id).unwrap();
    let pipeline = Pipeline::new(&gpu.device).unwrap();
    let descriptor = TextureDescriptor {
        extent: Extent2D::new(2, 2).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let input = Texture::new(&gpu.device, descriptor).unwrap();
    let target = Texture::new(&gpu.device, descriptor).unwrap();
    let pass = |program| {
        ShaderPass::new(
            Rc::new(ShaderDraw::new(&gpu.device, program).unwrap()),
            Default::default(),
            program,
        )
    };
    let producer = FragmentProgram::compile_glsl("void main() { fragColor = vec4(0.25, 0.5, 0.0, 1.0); }").unwrap();
    let mut time = TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::PAUSED).unwrap();
    let frame = time.sample().unwrap();
    pipeline.draw_shader(
        &gpu.context,
        &input,
        &pass(&producer),
        [None; TEXTURE_BINDINGS],
        0,
        frame,
        None,
    );

    let fragment = r#"
        // Fragment preamble
        /*{"INPUTS":[{"NAME":"image","TYPE":"image"},{"NAME":"scale","TYPE":"float","DEFAULT":0.0}]}*/
        varying vec2 shifted[2];
        varying float gain;
        void main() {
            int i = int(step(0.5, isf_FragNormCoord.x));
            gl_FragColor = vec4(shifted[i].x, gain, float(DATE.x >= 2020.0
                && DATE.z >= 1.0 && DATE.w >= 0.0 && DATE.w < 86400.0), 1.0);
        }
    "#;
    let vertex = r#"
        varying float gain;
        varying vec2 shifted[2];
        void main() {
            vv_vertShaderInit();
            vec2 rg = texture2D(image, vec2(0.5), -100.0).yx;
            gain = rg.y;
            shifted[0] = vec2(vv_FragNormCoord.y * scale, 0.0);
            shifted[1] = vec2(vv_FragNormCoord.y * scale + rg.x * 0.5, 0.0);
        }
    "#;
    let code = crate::shader::embed_isf_vertex(fragment, vertex).unwrap();
    let program = FragmentProgram::compile(FragmentFormat::Isf, &code)
        .unwrap()
        .with_uniform_values(|_| Some(UniformValue::Float(1.0)));
    assert_eq!(program.sampled_inputs(), [true, false, false, false]);
    let inputs = std::array::from_fn(|i| (i == 0).then_some(&input));
    pipeline.draw_shader(&gpu.context, &target, &pass(&program), inputs, 0, frame, None);
    assert_eq!(
        readback(&gpu, &target),
        [
            [191, 64, 255, 255],
            [255, 64, 255, 255],
            [64, 64, 255, 255],
            [128, 64, 255, 255]
        ]
    );

    let plain = FragmentProgram::compile(
        FragmentFormat::Isf,
        r#"/*{"INPUTS":[{"NAME":"image","TYPE":"image"}]}*/
        void main() {
            vec2 rg = texture2D(image, isf_FragNormCoord, -100.0).yx;
            gl_FragColor = vec4(rg, texture2D(image, isf_FragNormCoord).a, 1.0);
        }"#,
    )
    .unwrap();
    pipeline.draw_shader(&gpu.context, &target, &pass(&plain), inputs, 0, frame, None);
    assert_eq!(readback(&gpu, &target), [[128, 64, 255, 255]; 4]);
}

#[test]
#[ignore = "requires an explicitly available Windows hardware D3D11 adapter"]
fn hardware_shader_uses_target_coordinates_time_and_premultiplied_alpha() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let gpu = Device::new(adapter.id).unwrap();
    let pipeline = Pipeline::new(&gpu.device).unwrap();
    let target = Texture::new(
        &gpu.device,
        TextureDescriptor {
            extent: Extent2D::new(2, 2).unwrap(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
    )
    .unwrap();
    let program = FragmentProgram::compile_glsl(
        r#"void main() {
            if (gl_FragCoord.y > iResolution.y / 2.0) discard;
            fragColor = vec4(step(1.0, iTime), step(1.0, gl_FragCoord.x), 1.0, 0.5);
        }"#,
    )
    .unwrap();
    let shader = ShaderPass::new(
        Rc::new(ShaderDraw::new(&gpu.device, &program).unwrap()),
        Default::default(),
        &program,
    );
    let mut time = TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::PAUSED).unwrap();
    pipeline.draw_shader(
        &gpu.context,
        &target,
        &shader,
        [None; TEXTURE_BINDINGS],
        0,
        time.sample().unwrap(),
        None,
    );
    assert_eq!(
        readback(&gpu, &target),
        [[0, 0, 128, 128], [0, 128, 128, 128], [0; 4], [0; 4]]
    );

    let later = time
        .discontinuity(ShowPosition::from_nanos(2_000_000_000), PlaybackRate::PAUSED)
        .unwrap();
    pipeline.draw_shader(&gpu.context, &target, &shader, [None; TEXTURE_BINDINGS], 0, later, None);
    assert_eq!(
        readback(&gpu, &target),
        [[128, 0, 128, 128], [128, 128, 128, 128], [0; 4], [0; 4]]
    );
    pipeline.draw_shader(
        &gpu.context,
        &target,
        &shader,
        [None; TEXTURE_BINDINGS],
        0,
        later,
        Some(ShowPosition::from_nanos(250_000_000)),
    );
    assert_eq!(
        readback(&gpu, &target),
        [[0, 0, 128, 128], [0, 128, 128, 128], [0; 4], [0; 4]]
    );
}

#[test]
#[ignore = "requires an explicitly available Windows hardware D3D11 adapter"]
fn hardware_shadertoy_and_isf_use_bottom_left_coordinates_and_per_pass_frames() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let gpu = Device::new(adapter.id).unwrap();
    let pipeline = Pipeline::new(&gpu.device).unwrap();
    let target = Texture::new(
        &gpu.device,
        TextureDescriptor {
            extent: Extent2D::new(2, 2).unwrap(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
    )
    .unwrap();
    for (format, code) in [
        (
            FragmentFormat::ShaderToy,
            r#"void mainImage(out vec4 color, in vec2 pixel) {
            color = vec4(float(pixel.y > iResolution.y * 0.5), float(iFrame),
                         float(iTimeDelta > 0.0 && iFrameRate > 0.0), 1.0);
        }"#,
        ),
        (
            FragmentFormat::Isf,
            r#"/*{"ISFVSN":"2","INPUTS":[{"NAME":"threshold","TYPE":"float","DEFAULT":0.5}]}*/
        void main() {
            if (PASSINDEX != 0 || RENDERSIZE.y != 2.0) discard;
            gl_FragColor = vec4(float(isf_FragNormCoord.y > threshold), float(FRAMEINDEX),
                                float(TIMEDELTA > 0.0), 1.0);
        }"#,
        ),
    ] {
        let program = FragmentProgram::compile(format, code).unwrap();
        let draw = Rc::new(ShaderDraw::new(&gpu.device, &program).unwrap());
        let primary = ShaderPass::new(draw.clone(), Default::default(), &program);
        let secondary = ShaderPass::new(draw, Default::default(), &program);
        let mut time =
            TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::PAUSED).unwrap();
        let first = time.sample().unwrap();
        let initial = [[255, 0, 0, 255], [255, 0, 0, 255], [0, 0, 0, 255], [0, 0, 0, 255]];
        pipeline.draw_shader(
            &gpu.context,
            &target,
            &primary,
            [None; TEXTURE_BINDINGS],
            0,
            first,
            None,
        );
        assert_eq!(readback(&gpu, &target), initial, "{format:?}");
        let next = time.sample().unwrap();
        let advanced = [
            [255, 255, 255, 255],
            [255, 255, 255, 255],
            [0, 255, 255, 255],
            [0, 255, 255, 255],
        ];
        for _ in 0..2 {
            pipeline.draw_shader(&gpu.context, &target, &primary, [None; TEXTURE_BINDINGS], 0, next, None);
            assert_eq!(readback(&gpu, &target), advanced, "{format:?}");
        }
        pipeline.draw_shader(
            &gpu.context,
            &target,
            &secondary,
            [None; TEXTURE_BINDINGS],
            0,
            next,
            None,
        );
        assert_eq!(readback(&gpu, &target), initial, "{format:?}");
    }
}

#[test]
#[ignore = "requires an explicitly available Windows hardware D3D11 adapter"]
fn hardware_shadertoy_mouse_tracks_a_press_after_a_buffer_render() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let gpu = Device::new(adapter.id).unwrap();
    let pipeline = Pipeline::new(&gpu.device).unwrap();
    let target = Texture::new(
        &gpu.device,
        TextureDescriptor {
            extent: Extent2D::new(1, 1).unwrap(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
    )
    .unwrap();
    let buffer = FragmentProgram::compile(
        FragmentFormat::ShaderToy,
        "void mainImage(out vec4 c, in vec2 p) { c = vec4(0.0); }",
    )
    .unwrap();
    let image = FragmentProgram::compile(
        FragmentFormat::ShaderToy,
        r#"
        void mainImage(out vec4 c, in vec2 p) {
            c = vec4(iMouse.x, float(iMouse.z > 0.0 && abs(iMouse.z) == 0.75),
                float(iMouse.w > 0.0 && iDate.x > 0.0), 1.0);
        }
    "#,
    )
    .unwrap();
    let clock = Rc::new(ShaderClock::default());
    let draw = |program| Rc::new(ShaderDraw::new(&gpu.device, program).unwrap());
    let buffer = ShaderPass::new(draw(&buffer), clock.clone(), &buffer);
    let image_draw = draw(&image);
    let mut time = TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::PAUSED).unwrap();
    for (state, expected) in [(1, [64, 255, 255, 255]), (1, [64, 255, 0, 255]), (0, [64, 0, 0, 255])] {
        let frame = time.sample().unwrap();
        let program = image.with_uniform_values(|field| match field.name.as_str() {
            "pointerPosition" => Some(UniformValue::Point([0.25, 0.5])),
            "pointerOrigin" => Some(UniformValue::Point([0.75, 0.5])),
            "pointerState" => Some(UniformValue::Int(state)),
            _ => None,
        });
        let image = ShaderPass::new(image_draw.clone(), clock.clone(), &program);
        pipeline.draw_shader(&gpu.context, &target, &buffer, [None; TEXTURE_BINDINGS], 0, frame, None);
        pipeline.draw_shader(&gpu.context, &target, &image, [None; TEXTURE_BINDINGS], 1, frame, None);
        assert_eq!(readback(&gpu, &target), [expected]);
    }
}

#[test]
#[ignore = "requires an explicitly available Windows hardware D3D11 adapter"]
fn hardware_shader_inputs_preserve_orientation_and_alpha_and_clear_when_unbound() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let gpu = Device::new(adapter.id).unwrap();
    let pipeline = Pipeline::new(&gpu.device).unwrap();
    let descriptor = TextureDescriptor {
        extent: Extent2D::new(2, 2).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let source = Texture::new(&gpu.device, descriptor).unwrap();
    let target = Texture::new(&gpu.device, descriptor).unwrap();
    let compile = |format, code: &str| {
        let program = FragmentProgram::compile(format, code).unwrap();
        ShaderPass::new(
            Rc::new(ShaderDraw::new(&gpu.device, &program).unwrap()),
            Default::default(),
            &program,
        )
    };
    let producer = compile(
        FragmentFormat::Glsl,
        r#"void main() {
        fragColor = gl_FragCoord.y < 1.0 ? vec4(1.0, 0.0, 0.0, 0.5) : vec4(0.0, 1.0, 0.0, 1.0);
    }"#,
    );
    let time = TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::PAUSED)
        .unwrap()
        .sample()
        .unwrap();
    let empty = [None; TEXTURE_BINDINGS];
    pipeline.draw_shader(&gpu.context, &source, &producer, empty, 0, time, None);
    let expected = [[128, 0, 0, 128], [128, 0, 0, 128], [0, 255, 0, 255], [0, 255, 0, 255]];
    for (format, code, slot) in [
        (
            FragmentFormat::Glsl,
            "void main() { fragColor = texture(iChannel2, gl_FragCoord.xy / iResolution.xy); }",
            2,
        ),
        (
            FragmentFormat::ShaderToy,
            "void mainImage(out vec4 color, in vec2 p) { color = textureLod(iTexture3, p / iResolution.xy, 1.0); }",
            3,
        ),
        (
            FragmentFormat::FragCoord,
            "uniform sampler2D cameraImage; void main() { fragColor = texture(cameraImage, gl_FragCoord.xy / u_resolution); }",
            0,
        ),
        (
            FragmentFormat::Isf,
            r#"/*{"INPUTS":[{"NAME":"image","TYPE":"image"}]}*/
            void main() { gl_FragColor = IMG_THIS_PIXEL(image); }"#,
            0,
        ),
    ] {
        let consumer = compile(format, code);
        let mut inputs = empty;
        inputs[slot] = Some(&source);
        pipeline.draw_shader(&gpu.context, &target, &consumer, inputs, 0, time, None);
        assert_eq!(readback(&gpu, &target), expected, "{format:?}");
        pipeline.draw_shader(&gpu.context, &target, &consumer, empty, 0, time, None);
        assert_eq!(readback(&gpu, &target), [[0; 4]; 4], "{format:?}");
    }
}
