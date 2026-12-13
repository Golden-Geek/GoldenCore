use super::*;
use crate::plan::ProcedureRasterMode;

// Two half-transparent surfaces with independent depths and equal weight. The
// third pool supplies an opaque plane in front, between, or behind the pair.
const SHADER: &str = r#"
@group(0) @binding(0) var<uniform> uniforms: array<vec4f, 3>;
@group(0) @binding(1) var<storage, read_write> pool: array<vec4f>;
@group(0) @binding(2) var<storage, read> display: array<vec4f>;
@compute @workgroup_size(64) fn advance(@builtin(global_invocation_id) tid: vec3u) {
    if tid.x == 0u { pool[0] = uniforms[2]; }
}
@vertex fn vertex(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    let triangle = array<vec2f, 3>(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(triangle[id], display[0].w, 1.0);
}
@group(0) @binding(20) var position: texture_2d<f32>;
@group(0) @binding(21) var tint: texture_2d<f32>;
struct Layers { @location(0) color: vec4f, @location(1) attributes: vec4f, @builtin(frag_depth) depth:f32 }
@fragment fn pixel(@builtin(position) at:vec4f) -> Layers {
    if uniforms[1].w == 2.0 {
        return Layers(vec4f(display[0].rgb * 0.25, 0.0), vec4f(0.0), at.z);
    }
    if uniforms[1].w == -2.0 {
        let a = textureLoad(position,vec2i(at.xy),0);
        let b = textureLoad(tint,vec2i(at.xy),0);
        return Layers(vec4f(a.rgb + b.rgb, a.w), vec4f(0.0),0.0);
    }
    let transparent = display[0].b == 0.0;
    if transparent != (uniforms[1].w > 0.0) { discard; }
    if uniforms[1].w == -1.0 {
        return Layers(vec4f(display[0].rgb * 0.25,1.0), vec4f(display[0].rgb * 0.75,0.0),at.z);
    }
    return Layers(vec4f(display[0].rgb, 1.0), vec4f(1.0), at.z);
}
"#;

fn layers(program: &ProcedureProgram, z: f32, order: [u64; 3], deferred: bool) -> RenderPlan {
    let id = |n| TextureId::new(n).unwrap();
    let pass = |n, operation| RenderPass {
        id: PassId::new(n).unwrap(),
        output: id(n),
        descriptor: TextureDescriptor {
            extent: extent(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
        operation,
    };
    let layer = |n, color: [f32; 4]| {
        let procedure =
            Procedure::with_parameter_block(program.clone(), ProcedureLayout::new(1, 16, 3).unwrap(), [color].into())
                .unwrap()
                .without_raster();
        pass(n, RenderOperation::Procedure(procedure))
    };
    let batch = ProcedureRaster::with_mode(
        &order.map(id),
        RasterParameters::new(&[]).unwrap(),
        3,
        [None; crate::procedure::MAX_PROCEDURE_TEXTURES],
        ProcedureRasterMode::WeightedTriangles,
    )
    .unwrap();
    let batch = if deferred {
        batch.with_deferred_shading().unwrap()
    } else {
        batch
    };
    RenderPlan {
        passes: vec![
            layer(1, [1.0, 0.0, 0.0, 0.25]),
            layer(2, [0.0, 1.0, 0.0, 0.75]),
            layer(3, [0.0, 0.0, 1.0, z]),
            pass(4, RenderOperation::ProcedureRaster(batch)),
        ],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source: id(4),
        }],
        ..Default::default()
    }
}

fn additive_layers(program: &ProcedureProgram, order: [u64; 3]) -> RenderPlan {
    let mut plan = layers(program, 0.5, order, false);
    let batch = ProcedureRaster::with_mode(
        &order.map(|n| TextureId::new(n).unwrap()),
        RasterParameters::new(&[]).unwrap(),
        3,
        [None; crate::procedure::MAX_PROCEDURE_TEXTURES],
        ProcedureRasterMode::AdditiveStrip,
    )
    .unwrap()
    .with_clear(LinearColor::from_straight(0., 0., 0., 1.).unwrap());
    assert!(batch.clone().with_deferred_shading().is_none());
    plan.passes[3].operation = RenderOperation::ProcedureRaster(batch);
    plan
}

#[test]
fn additive_batches_reserve_depth_and_reject_deferred_shading() {
    let program = ProcedureProgram::compile_wgsl(SHADER).unwrap();
    let plan = additive_layers(&program, [1, 2, 3]);
    let required = 8 * 8 * (4 * 4 + 4);
    plan.clone().compile(&limits(required)).unwrap();
    assert!(plan.compile(&limits(required - 1)).is_err());
}

fn limits(max_texture_bytes: u64) -> PlanLimits {
    PlanLimits {
        max_passes: 4,
        max_external_textures: 0,
        max_outputs: 1,
        max_dependencies: 6,
        max_texture_dimension: 16,
        max_texture_bytes,
    }
}

#[test]
fn deferred_batch_requires_reserved_inputs_matching_programs_and_full_surface_budget() {
    let program = ProcedureProgram::compile_wgsl(SHADER).unwrap();
    let plan = layers(&program, 0.5, [1, 2, 3], true);
    let required = 8 * 8 * (4 * 4 + 14 + 32);
    plan.clone().compile(&limits(required)).unwrap();
    assert!(plan.clone().compile(&limits(required - 1)).is_err());
    let mut mixed = plan;
    mixed.passes[1].operation =
        RenderOperation::Procedure(invocation(ProcedureProgram::compile_wgsl(SHADER).unwrap(), false, 0));
    assert!(matches!(
        mixed.compile(&limits(required)),
        Err(PlanError::InvalidProcedureView { .. })
    ));
    let missing = ProcedureProgram::compile_wgsl(FIXTURE).unwrap();
    assert!(matches!(
        layers(&missing, 0.5, [1, 2, 3], true).compile(&limits(required)),
        Err(PlanError::InvalidProcedureView { .. })
    ));
    for slot in [1, 2] {
        let mut inputs = [None; crate::procedure::MAX_PROCEDURE_TEXTURES];
        inputs[slot] = TextureId::new(2);
        let draw = ProcedureRaster::new(
            &[TextureId::new(1).unwrap()],
            RasterParameters::new(&[]).unwrap(),
            3,
            inputs,
        )
        .unwrap();
        assert!(draw.with_deferred_shading().is_none());
    }
}

#[test]
#[ignore = "requires a compute-capable portable adapter"]
fn weighted_batch_resolves_all_sources_once_with_read_only_depth() {
    let runtime = uuid::Uuid::new_v4();
    let device = DeviceGeneration::new(runtime, 1);
    let project = ProjectEpoch::new(runtime, 1);
    let (frames, receiver) = readback_channel();
    let mut backend = WgpuBackend::new(
        WgpuConfig {
            outputs: vec![ReadbackOutput {
                id: OutputId::new(1).unwrap(),
                extent: extent(),
                frames,
            }],
            windows: None,
            #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
            dma_buf: None,
            #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
            io_surface: None,
        },
        Vec::new(),
        device,
        WorkerNotifier::new(|| {}),
        NonZeroUsize::new(2).unwrap(),
    );
    backend.initialize().unwrap();
    let clock = Arc::new(ManualTime::default());
    let mut time = TimeAuthority::new(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
    let program = ProcedureProgram::compile_wgsl(SHADER).unwrap();
    for (deferred, additive) in [(false, false), (true, false), (false, true)] {
        for (index, z, order, expected) in [
            (1, 0.9, [1, 2, 3], [137u8, 165, 165, 255]),
            (2, 0.9, [3, 2, 1], [137, 165, 165, 255]),
            (3, 0.5, [1, 3, 2], [188, 0, 188, 255]),
            (4, 0.1, [2, 1, 3], [255, 0, 0, 255]),
        ] {
            let serial = index
                + if deferred {
                    4
                } else if additive {
                    8
                } else {
                    0
                };
            let (plan, expected) = if additive {
                (additive_layers(&program, order), [137, 137, 137, 255])
            } else {
                (layers(&program, z, order, deferred), expected)
            };
            let plan = plan.compile(&limits(4096)).unwrap();
            let bytes = backend.resource_bytes(&plan).unwrap();
            // Four color targets, shared D32 + RGBA16F + R16F, three pools with
            // compute and two raster uniform blocks each, and a single readback.
            assert_eq!(
                bytes,
                8 * 8 * (4 * 4 + 14)
                    + 3 * (16 + 3 * 48)
                    + Capture::resource_bytes(extent())
                    + if deferred { 8 * 8 * 32 + 48 } else { 0 }
                    - if additive { 8 * 8 * 10 + 3 * 48 } else { 0 }
            );
            let resources = backend
                .prepare(
                    &plan,
                    GenerationInfo {
                        generation: GenerationId::new(serial),
                        identity: PlanIdentity {
                            project,
                            revision: PlanRevision::new(serial),
                        },
                        device,
                        bytes,
                        output_count: 1,
                    },
                )
                .unwrap();
            let token = CompletionToken { device, serial };
            clock.0.store(serial * 20_000_000, Ordering::Relaxed);
            backend
                .submit(&resources, &plan, token, time.sample().unwrap())
                .unwrap();
            backend.wait_for_completion(Duration::from_secs(10)).unwrap();
            assert_eq!(backend.completion().unwrap(), token);
            let frame = receiver.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(frame.pixels.len(), 8 * 8 * 4);
            for actual in frame.pixels.chunks_exact(4) {
                assert!(
                    actual.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2),
                    "case {serial}: {actual:?} != {expected:?}"
                );
            }
        }
    }
}
