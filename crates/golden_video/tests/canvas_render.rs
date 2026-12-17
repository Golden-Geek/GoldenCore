#![cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use golden_video::image::ImageData;
use golden_video::plan::{
    BlendMode, CanvasPaint, CanvasPattern, CanvasPrimitive, CanvasText, CanvasTextStyle, Layer, LayerSource, Pattern,
    PlanLimits, PlanOutput, RenderOperation, RenderPass, RenderPlan, SampleFilter, UnitRect,
};
use golden_video::readback::{ReadbackSink, readback_channel};
use golden_video::runtime::{LatePolicy, PlanActivation, ResourceLimits, RuntimeConfig, VideoRuntime};
use golden_video::{
    AlphaMode, ColorEncoding, Extent2D, LinearColor, Opacity, OutputId, PassId, PixelFormat, TextureDescriptor,
    TextureId,
};

fn extent() -> Extent2D {
    Extent2D::new(32, 32).unwrap()
}

fn output_id() -> OutputId {
    OutputId::new(1).unwrap()
}

fn runtime_config() -> RuntimeConfig {
    RuntimeConfig {
        plan_limits: PlanLimits {
            max_passes: 3,
            max_external_textures: 0,
            max_outputs: 1,
            max_dependencies: 12,
            max_texture_dimension: 64,
            max_texture_bytes: 32 * 1024,
        },
        resource_limits: ResourceLimits {
            max_bytes: 2 * 1024 * 1024,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
        additional_frame_rates: vec![],
        frame_rate: golden_time::RationalRate::new(60, 1).unwrap(),
        max_outstanding: NonZeroUsize::new(4).unwrap(),
        max_input_bytes: NonZeroUsize::new(256 * 1024).unwrap(),
        max_retained_input_bytes: NonZeroUsize::new(512 * 1024).unwrap(),
        recovery_delay: Duration::from_millis(10),
        max_recovery_delay: Duration::from_millis(100),
        notifier: None,
    }
}

fn layer(source: LayerSource) -> Layer {
    Layer {
        source,
        opacity: Opacity::new(1.0).unwrap(),
        opacity_envelope: None,
        blend: BlendMode::Normal,
        filter: SampleFilter::Linear,
        mapping: None,
    }
}

fn brush_plan() -> RenderPlan {
    let descriptor = TextureDescriptor {
        extent: extent(),
        format: PixelFormat::Rgba16Float,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let placement = |x, y, width, height| UnitRect { x, y, width, height };
    let solid = |r, g, b, a| CanvasPaint::solid(LinearColor::from_straight(r, g, b, a).unwrap());
    let red = solid(1.0, 0.0, 0.0, 1.0);
    let half_red = solid(1.0, 0.0, 0.0, 0.5);
    let hard = Opacity::new(1.0).unwrap();
    let soft = Opacity::new(0.0).unwrap();
    let image = ImageData::new(
        TextureDescriptor {
            extent: Extent2D::new(2, 1).unwrap(),
            format: PixelFormat::Bgra8Unorm,
            color_encoding: ColorEncoding::Srgb,
            alpha_mode: AlphaMode::Straight,
        },
        vec![255, 0, 0, 255, 0, 0, 255, 0],
    )
    .unwrap();
    let canvas = CanvasPattern::with_image(
        vec![
            CanvasPrimitive::feathered_ellipse(placement(0.0, 0.0, 0.5, 0.5), hard, red).unwrap(),
            CanvasPrimitive::feathered_ellipse(placement(0.5, 0.0, 0.5, 0.5), soft, red).unwrap(),
            CanvasPrimitive::rectangle(placement(0.0, 0.5, 0.25, 0.5), half_red).unwrap(),
            CanvasPrimitive::rectangle(placement(0.0, 0.5, 0.25, 0.5), solid(0.0, 1.0, 0.0, 0.5)).unwrap(),
            CanvasPrimitive::image(placement(0.25, 0.5, 0.5, 0.5), hard).unwrap(),
            CanvasPrimitive::text(
                placement(0.75, 0.5, 0.25, 0.5),
                CanvasText::literal("A").unwrap(),
                CanvasTextStyle {
                    cells: [1.0; 2],
                    glyph: [1.0; 2],
                    inset: [0.0; 2],
                    centered: false,
                },
                solid(0.0, 1.0, 0.0, 1.0),
            )
            .unwrap(),
            CanvasPrimitive::feathered_ellipse_at([1., 0.5], [0.08, 0.08], hard, solid(0., 0., 1., 1.)).unwrap(),
        ],
        Arc::new(image),
    )
    .unwrap();
    let rgba = TextureId::new(1).unwrap();
    let sampled = TextureId::new(2).unwrap();
    RenderPlan {
        passes: vec![
            RenderPass {
                id: PassId::new(1).unwrap(),
                output: rgba,
                descriptor,
                operation: RenderOperation::Composite {
                    layers: vec![layer(LayerSource::Pattern(Pattern::Canvas(canvas)))],
                },
            },
            RenderPass {
                id: PassId::new(2).unwrap(),
                output: sampled,
                descriptor,
                operation: RenderOperation::Composite {
                    layers: vec![layer(LayerSource::Texture(rgba))],
                },
            },
        ],
        outputs: vec![PlanOutput {
            id: output_id(),
            source: sampled,
        }],
        ..Default::default()
    }
}

fn verify_canvas_pixels(start: impl FnOnce(ReadbackSink) -> VideoRuntime) {
    let (sink, frames) = readback_channel();
    let mut runtime = start(sink);
    let epoch = runtime.read_time().unwrap().epoch();
    let request = runtime
        .submit_plan(
            runtime.project_epoch(),
            brush_plan(),
            PlanActivation::NextFrame(epoch),
            LatePolicy::Activate,
        )
        .unwrap();
    let timeout = Duration::from_secs(10);
    let frame = frames.recv_timeout(timeout).unwrap_or_else(|error| {
        let mut outcomes = Vec::new();
        runtime.drain_outcomes(&mut outcomes, NonZeroUsize::new(4).unwrap());
        panic!(
            "canvas runtime returned no pixels for {request:?}: {error}, outcomes {outcomes:?}, {:?}",
            runtime.snapshot()
        );
    });
    let pixels = &frame.pixels;
    let pixel = |x: usize, y: usize| &pixels[(y * 32 + x) * 4..][..3]; // BGRA readback
    assert_eq!(pixel(7, 7), [0, 0, 255]);
    assert!(pixel(23, 7)[2] > 250, "soft edge preserves center paint");
    assert_eq!(pixel(13, 7), [0, 0, 255]);
    assert!(pixel(29, 7)[2] < 180, "soft dab feathers before the hard dab edge");
    assert_eq!(pixel(15, 15), [0, 0, 0]);
    assert_eq!(
        pixel(31, 15),
        [255, 0, 0],
        "edge mark reaches the clipped canvas boundary"
    );
    assert_eq!(pixel(28, 15)[0], 0, "clipping does not shift the mark inward");
    assert!(pixel(2, 21)[1].abs_diff(188) <= 1);
    assert!(pixel(2, 21)[2].abs_diff(137) <= 1, "premultiplied painter order");
    assert!(pixel(15, 21)[0] > 180);
    assert_eq!(
        pixel(15, 21)[2],
        0,
        "transparent red does not bleed into interpolated blue"
    );
    assert!(
        (16..32).any(|y| (24..32).any(|x| pixel(x, y) == [0, 255, 0])),
        "the bitmap font renders literal text"
    );
    let retired = runtime.retirement();
    drop(runtime);
    assert!(retired.wait(timeout));
}

#[cfg(feature = "wgpu-backend")]
#[test]
fn portable_canvas_shader_validates_without_a_device() {
    let source = concat!(
        include_str!(concat!(env!("OUT_DIR"), "/canvas_font.wgsl")),
        "\n",
        include_str!("../src/wgpu_backend/presentation.wgsl"),
        "\n",
        include_str!("../src/wgpu_backend/canvas.wgsl"),
    );
    let module =
        naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires a wgpu adapter, including software Vulkan"]
fn canvas_brush_renders_on_wgpu() {
    use golden_video::wgpu_backend::{ReadbackOutput, WgpuConfig};
    verify_canvas_pixels(|frames| {
        VideoRuntime::spawn_wgpu(
            runtime_config(),
            WgpuConfig {
                outputs: vec![ReadbackOutput {
                    id: output_id(),
                    extent: extent(),
                    frames,
                }],
                windows: None,
                #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
                dma_buf: None,
                #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
                io_surface: None,
            },
        )
        .unwrap()
    });
}

#[cfg(all(windows, feature = "d3d11"))]
#[test]
#[ignore = "requires a D3D11 hardware adapter"]
fn canvas_brush_renders_on_d3d11() {
    use golden_video::native::{D3d11Config, OutputBinding, preferred_adapters};
    verify_canvas_pixels(|frames| {
        VideoRuntime::spawn_d3d11(
            runtime_config(),
            D3d11Config {
                adapter: preferred_adapters().unwrap().first().unwrap().id,
                diagnostics: None,
                outputs: vec![OutputBinding::Readback {
                    id: output_id(),
                    extent: extent(),
                    frames,
                }],
                output_rates: vec![],
                inputs: Default::default(),
            },
        )
        .unwrap()
    });
}
