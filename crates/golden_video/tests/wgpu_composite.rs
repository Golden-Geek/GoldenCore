#![cfg(feature = "wgpu-backend")]

use std::time::{Duration, Instant};

use golden_video::plan::{
    BlendMode, InterpolationCurve, Layer, OpacityEnvelope, PlanOutput, ProjectiveMapping, Quad, RenderOperation,
    RenderPass, RenderPlan, SampleFilter, UnitRect, WarpMesh,
};
use golden_video::runtime::{LatePolicy, PlanActivation, PlanSubmission, VideoRuntime};
use golden_video::{
    AlphaMode, ColorEncoding, Extent2D, LinearColor, Opacity, OutputId, PassId, PixelFormat, TextureDescriptor,
    TextureId,
};

#[path = "fixtures/portable_readback.rs"]
mod portable_readback;

#[test]
#[ignore = "requires a portable GPU adapter, including software Vulkan"]
fn curved_mesh_uses_the_same_coverage_with_fixed_and_sampled_blending() {
    let extent = Extent2D::new(64, 64).unwrap();
    let (mut runtime, receivers) = portable_readback::start_renderer(
        extent,
        2,
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        None,
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        None,
    );
    let perspective = ProjectiveMapping::new(UnitRect::FULL, Quad::default()).unwrap();
    let mesh = WarpMesh::tessellate(&perspective, extent, [4, 4], |u, v| {
        [u, v + 0.4 * u * (1.0 - u) * (1.0 - v)]
    })
    .unwrap();
    let mapping = perspective.with_mesh(mesh);
    let mut plan = RenderPlan {
        external_textures: vec![],
        passes: vec![
            clear(1, extent, [0.2, 0.1, 0.5, 1.0]),
            clear(2, extent, [1.0, 0.0, 0.0, 1.0]),
        ],
        outputs: vec![],
    };
    for (index, blend) in [BlendMode::Normal, BlendMode::Multiply].into_iter().enumerate() {
        let id = (index + 3) as u64;
        plan.passes.push(pass(
            id,
            extent,
            PixelFormat::Rgba8Unorm,
            RenderOperation::Composite {
                layers: vec![
                    layer(1, BlendMode::Normal),
                    Layer {
                        mapping: Some(mapping.clone()),
                        ..layer(2, blend)
                    },
                ],
            },
        ));
        plan.outputs.push(PlanOutput {
            id: OutputId::new(index as u64 + 1).unwrap(),
            source: texture(id),
        });
    }
    submit(&mut runtime, plan);
    for (index, receiver) in receivers.into_iter().enumerate() {
        let frame = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        let pixel = |x: usize, y: usize| &frame.pixels[(y * 64 + x) * 4..][..4];
        let backdrop = [srgb(0.5), srgb(0.1), srgb(0.2), 255];
        let inside = [0, 0, if index == 0 { 255 } else { srgb(0.2) }, 255];
        let matches = |actual: &[u8], expected: [u8; 4]| {
            assert!(
                actual.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2),
                "{actual:?} != {expected:?}"
            );
        };
        matches(pixel(32, 3), backdrop);
        matches(pixel(5, 3), inside);
        matches(pixel(32, 20), inside);
    }
}

#[test]
#[ignore = "requires a portable GPU adapter, including software Vulkan"]
fn texture_blends_preserve_premultiplied_color_and_saturate_plus_for_both_target_formats() {
    let extent = Extent2D::new(32, 16).unwrap();
    let cases = [
        (BlendMode::Normal, [0.86, 0.48, 0.30]),
        (BlendMode::Add, [1.0, 0.80, 0.70]),
        (BlendMode::Multiply, [0.62, 0.40, 0.28]),
        (BlendMode::Screen, [0.86, 0.64, 0.60]),
    ];
    let (mut runtime, frames) = portable_readback::start_renderer(
        extent,
        10,
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        None,
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        None,
    );
    let mut plan = RenderPlan {
        external_textures: vec![],
        passes: vec![
            clear(1, extent, [0.30, 0.40, 0.50, 0.60]),
            clear(2, extent, [0.80, 0.40, 0.20, 0.80]),
            clear(3, extent, [0.0; 4]),
            clear(4, extent, [0.0, 0.0, 0.20, 1.0]),
        ],
        outputs: vec![],
    };
    let mut expected = Vec::new();
    for format in [PixelFormat::Rgba8Unorm, PixelFormat::Rgba16Float] {
        for (mode, rgb) in cases {
            let id = 5 + expected.len() as u64;
            let mut layers = vec![layer(1, BlendMode::Normal), layer(2, mode)];
            if mode == BlendMode::Multiply && format == PixelFormat::Rgba8Unorm {
                // Verify that both odd and even sampled layer counts leave their result in the output.
                layers.push(layer(3, BlendMode::Normal));
            }
            plan.passes
                .push(pass(id, extent, format, RenderOperation::Composite { layers }));
            let output = if mode == BlendMode::Add {
                // Compositing the sum over blue tests that Plus saturated coverage as well as color.
                let wrapped = 20 + expected.len() as u64;
                plan.passes.push(pass(
                    wrapped,
                    extent,
                    format,
                    RenderOperation::Composite {
                        layers: vec![layer(4, BlendMode::Normal), layer(id, BlendMode::Normal)],
                    },
                ));
                wrapped
            } else {
                id
            };
            expected.push(rgb);
            plan.outputs.push(PlanOutput {
                id: OutputId::new(expected.len() as u64).unwrap(),
                source: texture(output),
            });
        }
        let id = 5 + expected.len() as u64;
        plan.passes
            .push(pass(id, extent, format, RenderOperation::Composite { layers: vec![] }));
        expected.push([0.0; 3]);
        plan.outputs.push(PlanOutput {
            id: OutputId::new(expected.len() as u64).unwrap(),
            source: texture(id),
        });
    }
    submit(&mut runtime, plan);
    for (receiver, [r, g, b]) in frames.into_iter().zip(expected) {
        let frame = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("composite readback");
        let pixel = [srgb(b), srgb(g), srgb(r), 255];
        assert_eq!(frame.pixels.len(), (extent.width() * extent.height() * 4) as usize);
        for actual in frame.pixels.chunks_exact(4) {
            assert!(
                actual.iter().zip(pixel).all(|(&a, b)| a.abs_diff(b) <= 2),
                "expected {pixel:?}, got {actual:?}"
            );
        }
    }
}

#[test]
#[ignore = "requires a portable GPU adapter, including software Vulkan"]
fn additive_crossfade_evaluates_opacity_on_each_frame_of_the_same_plan() {
    let extent = Extent2D::new(32, 16).unwrap();
    let (mut runtime, mut receivers) = portable_readback::start_renderer(
        extent,
        1,
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        None,
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        None,
    );
    let frames = receivers.pop().unwrap();
    let mut plan = RenderPlan {
        external_textures: vec![],
        passes: vec![
            clear(1, extent, [1.0, 0.0, 0.0, 1.0]),
            clear(2, extent, [0.0, 0.0, 1.0, 1.0]),
        ],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source: texture(1),
        }],
    };
    submit(&mut runtime, plan.clone());
    let warmup = frames
        .recv_timeout(Duration::from_secs(10))
        .expect("adapter warmup")
        .plan;
    let anchor = runtime.read_time().unwrap();
    let timed = |id, from, to| Layer {
        opacity_envelope: Some(
            OpacityEnvelope::new(
                anchor,
                Duration::from_millis(1250),
                from,
                to,
                InterpolationCurve::Linear,
            )
            .unwrap(),
        ),
        ..layer(id, BlendMode::Add)
    };
    plan.passes.push(pass(
        3,
        extent,
        PixelFormat::Rgba8Unorm,
        RenderOperation::Composite {
            layers: vec![
                timed(1, Opacity::OPAQUE, Opacity::TRANSPARENT),
                timed(2, Opacity::TRANSPARENT, Opacity::OPAQUE),
            ],
        },
    ));
    plan.outputs[0].source = texture(3);
    submit(&mut runtime, plan);
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut previous = None;
    let mut mixed = false;
    loop {
        let frame = frames
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("timed crossfade readback");
        if frame.plan == warmup {
            continue;
        }
        let [blue, green, red, alpha] = frame.pixels[..4].try_into().unwrap();
        assert_eq!([green, alpha], [0, 255]);
        if let Some((plan, prev_blue, prev_red)) = previous {
            assert_eq!(plan, frame.plan);
            assert!(blue >= prev_blue && red <= prev_red, "crossfade reversed");
        }
        mixed |= (50..225).contains(&blue) && (50..225).contains(&red);
        if [blue, red] == [255, 0] {
            break;
        }
        previous = Some((frame.plan, blue, red));
    }
    assert!(mixed, "missing intermediate crossfade pixels");
}

fn srgb(value: f32) -> u8 {
    let encoded = if value <= 0.0031308 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

fn texture(id: u64) -> TextureId {
    TextureId::new(id).unwrap()
}

fn layer(id: u64, blend: BlendMode) -> Layer {
    Layer {
        source: texture(id).into(),
        blend,
        opacity: Opacity::OPAQUE,
        opacity_envelope: None,
        filter: SampleFilter::Nearest,
        mapping: None,
    }
}

fn pass(id: u64, extent: Extent2D, format: PixelFormat, operation: RenderOperation) -> RenderPass {
    RenderPass {
        id: PassId::new(id).unwrap(),
        output: texture(id),
        descriptor: TextureDescriptor {
            extent,
            format,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
        operation,
    }
}

fn clear(id: u64, extent: Extent2D, rgba: [f32; 4]) -> RenderPass {
    pass(
        id,
        extent,
        PixelFormat::Rgba16Float,
        RenderOperation::Clear(LinearColor::premultiplied(rgba).unwrap()),
    )
}

fn submit(renderer: &mut VideoRuntime, plan: RenderPlan) {
    let epoch = renderer.read_time().unwrap().epoch();
    renderer
        .submit(
            renderer.project_epoch(),
            PlanSubmission::new(plan),
            PlanActivation::NextFrame(epoch),
            LatePolicy::Activate,
        )
        .unwrap();
}
