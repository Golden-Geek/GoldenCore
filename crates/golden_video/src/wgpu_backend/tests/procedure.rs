use std::sync::atomic::{AtomicU64, Ordering};

use golden_time::{Clock, MonotonicTime, PlaybackRate, ShowPosition, TimeAuthority, TimeError};

use super::super::*;
use crate::image::{ImageData, ImageStream};
use crate::plan::{
    ExternalTexture, PlanError, PlanLimits, PlanOutput, ProcedureRaster, RasterParameters, RenderPass, RenderPlan,
};
use crate::procedure::{Procedure, ProcedureBlend, ProcedureLayout, ProcedureProgram};
use crate::readback::readback_channel;
use crate::runtime::{GenerationId, PlanRevision, ProjectEpoch};
use crate::shader::lower_glsl_functions_wgsl;
use crate::{LinearColor, PassId, TextureId};

const FIXTURE: &str = r#"
@group(0) @binding(0) var<uniform> uniforms: array<vec4f, 3>;
@group(0) @binding(1) var<storage, read_write> pool: array<vec4f>;
@group(0) @binding(2) var<storage, read> display: array<vec4f>;
@compute @workgroup_size(1) fn setup() { pool[0].y = 0.125; }
@compute @workgroup_size(64) fn advance(@builtin(global_invocation_id) tid: vec3u) {
    if tid.x >= u32(uniforms[1].x) { return; }
    if uniforms[0].w > 0.0 { pool[tid.x].x = 0.25; }
    else { pool[tid.x].x += 0.125; }
}
@vertex fn vertex(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    let triangle = array<vec2f, 3>(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(triangle[id], 0.5, 1.0);
}
@fragment fn pixel() -> @location(0) vec4f { return vec4f(display[0].x, uniforms[2].x, display[0].y, 1.0); }
"#;

fn extent() -> Extent2D {
    Extent2D::new(8, 8).unwrap()
}

fn invocation(program: ProcedureProgram, paused: bool, reset: u64) -> Procedure {
    Procedure::with_parameter_block(
        program,
        ProcedureLayout::new(1, 16, 3).unwrap(),
        [[0.125, 0., 0., 0.]].into(),
    )
    .unwrap()
    .with_transport(paused, reset)
}

fn plan(owner: RenderOperation, override_prefix: RasterParameters) -> Result<CompiledPlan, PlanError> {
    plan_with_texture(owner, override_prefix, false)
}

fn plan_with_texture(
    owner: RenderOperation,
    override_prefix: RasterParameters,
    textured: bool,
) -> Result<CompiledPlan, PlanError> {
    plan_with_inputs(owner, override_prefix, textured, Vec::new())
}

fn plan_with_inputs(
    owner: RenderOperation,
    override_prefix: RasterParameters,
    textured: bool,
    external_textures: Vec<ExternalTexture>,
) -> Result<CompiledPlan, PlanError> {
    let pass = |id, operation| RenderPass {
        id: PassId::new(id).unwrap(),
        output: TextureId::new(id).unwrap(),
        descriptor: TextureDescriptor {
            extent: extent(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
        operation,
    };
    let mut plan = RenderPlan {
        // The view is first in public input. The plan must demand and sort its owner before it.
        passes: vec![
            pass(
                2,
                RenderOperation::ProcedureView {
                    source: TextureId::new(1).unwrap(),
                    parameters: override_prefix,
                },
            ),
            pass(1, owner),
        ],
        outputs: (1..=2)
            .map(|id| PlanOutput {
                id: OutputId::new(id).unwrap(),
                source: TextureId::new(id).unwrap(),
            })
            .collect(),
        external_textures,
        ..Default::default()
    };
    if textured {
        plan.passes.push(pass(
            3,
            RenderOperation::Clear(LinearColor::from_straight(0.375, 0.0, 0.0, 1.0).unwrap()),
        ));
    }
    plan.compile(&PlanLimits {
        max_passes: 4,
        max_external_textures: 2,
        max_outputs: 4,
        max_dependencies: 4,
        max_texture_dimension: 16,
        max_texture_bytes: 4096,
    })
}

fn textured_fixture() -> String {
    let source = "
@group(0) @binding(3) var missing: texture_2d<f32>;
@group(0) @binding(18) var current: texture_2d<f32>;";
    format!(
        "{source}\n{}",
        FIXTURE.replace(
            "pool[tid.x].x = 0.25;",
            "pool[tid.x].x = textureLoad(current, vec2i(0), 0).r; pool[tid.x].y = textureLoad(missing, vec2i(0), 0).r;",
        )
    )
}

#[test]
fn compute_texture_bindings_are_bounded_and_plan_ordered() {
    let source = textured_fixture();
    assert!(ProcedureProgram::compile_wgsl(&source.replace("@binding(18)", "@binding(19)")).is_err());
    assert!(
        ProcedureProgram::compile_wgsl(&source.replace(
            "display[0].x, uniforms",
            "textureLoad(current, vec2i(0), 0).r, uniforms"
        ))
        .is_err()
    );
    let program = ProcedureProgram::compile_wgsl(&source).unwrap();
    let mut inputs = [None; crate::procedure::MAX_PROCEDURE_TEXTURES];
    inputs[15] = TextureId::new(3);
    let owner = RenderOperation::Procedure(invocation(program, false, 0).with_compute_textures(inputs));
    let prefix = RasterParameters::new(&[]).unwrap();
    assert!(matches!(
        plan(owner.clone(), prefix.clone()),
        Err(PlanError::MissingPassInput { .. })
    ));
    let compiled = plan_with_texture(owner, prefix, true).unwrap();
    assert_eq!(
        compiled.passes().iter().map(|pass| pass.id.get()).collect::<Vec<_>>(),
        [3, 1, 2]
    );
}

#[test]
fn depth_batch_demands_its_pools_and_raster_textures_and_charges_depth_storage() {
    let source = format!(
        "@group(0) @binding(19) var image: texture_2d<f32>;\n{}",
        FIXTURE.replace("display[0].x, uniforms", "textureLoad(image, vec2i(0), 0).r, uniforms")
    );
    let program = ProcedureProgram::compile_wgsl(&source).unwrap();
    assert!(ProcedureProgram::compile_wgsl(&source.replace("@binding(19)", "@binding(18)")).is_err());
    let id = |id| TextureId::new(id).unwrap();
    let descriptor = TextureDescriptor {
        extent: extent(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let pass = |number, operation| RenderPass {
        id: PassId::new(number).unwrap(),
        output: id(number),
        descriptor,
        operation,
    };
    let owner = RenderOperation::Procedure(invocation(program, false, 0).without_raster());
    let mut inputs = [None; crate::procedure::MAX_PROCEDURE_TEXTURES];
    inputs[0] = Some(id(3));
    let batch = ProcedureRaster::new(&[id(1), id(2)], RasterParameters::new(&[]).unwrap(), 36, inputs).unwrap();
    let image = RenderOperation::Clear(LinearColor::TRANSPARENT);
    let plan = RenderPlan {
        passes: vec![
            pass(4, RenderOperation::ProcedureRaster(batch)),
            pass(3, image.clone()),
            pass(2, owner.clone()),
            pass(1, owner),
        ],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source: id(4),
        }],
        ..Default::default()
    };
    let limits = PlanLimits {
        max_passes: 4,
        max_external_textures: 0,
        max_outputs: 1,
        max_dependencies: 5,
        max_texture_dimension: 16,
        max_texture_bytes: 5 * 8 * 8 * 4,
    };
    let compiled = plan.clone().compile(&limits).unwrap();
    assert_eq!(
        compiled.passes().iter().map(|pass| pass.output).collect::<Vec<_>>(),
        [id(1), id(2), id(3), id(4)]
    );
    assert_eq!(compiled.footprint().target_texture_bytes, 5 * 8 * 8 * 4);
    let mut strips = plan.clone();
    let draw = |mode| ProcedureRaster::with_mode(&[id(1), id(2)], RasterParameters::new(&[]).unwrap(), 4, inputs, mode);
    use crate::plan::ProcedureRasterMode::{BlendedStrip, DepthTriangles};
    assert!(draw(DepthTriangles).is_none());
    let strip = draw(BlendedStrip).unwrap();
    assert_eq!(strip.vertices(), 4);
    assert_eq!(strip.sources(), &[id(1), id(2)]);
    strips.passes[0].operation = RenderOperation::ProcedureRaster(strip);
    let compiled = strips
        .compile(&PlanLimits {
            max_texture_bytes: 4 * 8 * 8 * 4,
            ..limits
        })
        .unwrap();
    assert_eq!(compiled.footprint().target_texture_bytes, 4 * 8 * 8 * 4);
    let mut weighted = plan.clone();
    use crate::plan::ProcedureRasterMode::{WeightedStrip, WeightedTriangles};
    assert!(draw(WeightedTriangles).is_none());
    weighted.passes[0].operation = RenderOperation::ProcedureRaster(draw(WeightedStrip).unwrap());
    let weighted_bytes = (4 * 4 + 4 + 8 + 2) * 8 * 8;
    let compiled = weighted
        .clone()
        .compile(&PlanLimits {
            max_texture_bytes: weighted_bytes,
            ..limits
        })
        .unwrap();
    assert_eq!(compiled.footprint().target_texture_bytes, weighted_bytes);
    assert!(matches!(
        weighted.compile(&PlanLimits {
            max_texture_bytes: weighted_bytes - 1,
            ..limits
        }),
        Err(PlanError::TextureBudgetExceeded { .. })
    ));
    let mut invalid = plan.clone();
    invalid.passes[2].operation = image;
    assert!(matches!(invalid.compile(&limits), Err(PlanError::InvalidProcedureView { source, .. }) if source == id(2)));
    assert!(matches!(
        plan.compile(&PlanLimits {
            max_texture_bytes: limits.max_texture_bytes - 1,
            ..limits
        }),
        Err(PlanError::TextureBudgetExceeded { .. })
    ));
}

#[test]
fn portable_procedure_validates_abi_and_view_owner_without_a_device() {
    let program = ProcedureProgram::compile_wgsl(FIXTURE).unwrap();
    let atomic_alias = FIXTURE
        .replace(
            "@group(0) @binding(1)",
            "struct WriteSlot { x: f32, y: f32, z: f32, claims: atomic<u32> }\n@group(0) @binding(1)",
        )
        .replace("pool: array<vec4f>", "pool: array<WriteSlot>")
        .replace(
            "pool[0].y = 0.125;",
            "atomicStore(&pool[0].claims, 0u); pool[0].y = 0.125;",
        );
    ProcedureProgram::compile_wgsl(&atomic_alias).unwrap();
    assert!(
        ProcedureProgram::compile_wgsl(&atomic_alias.replace("display: array<vec4f>", "display: array<vec2f>"))
            .is_err()
    );
    assert!(ProcedureProgram::compile_wgsl(&FIXTURE.replace("workgroup_size(64)", "workgroup_size(32)")).is_err());
    assert!(ProcedureProgram::compile_wgsl(&FIXTURE.replace("@binding(2)", "@binding(3)")).is_err());
    assert!(
        ProcedureProgram::compile_wgsl(&FIXTURE.replace("@group(0) @binding(2)", "@group(1) @binding(2)")).is_err()
    );
    assert!(
        Procedure::with_parameter_block(
            program.clone(),
            ProcedureLayout::new(1, 32, 3).unwrap(),
            [[0.; 4]].into()
        )
        .is_none()
    );
    assert!(
        Procedure::with_parameter_block(
            program.clone(),
            ProcedureLayout::new(1, 16, 3).unwrap(),
            [[0.; 4]; 2].into()
        )
        .is_none()
    );
    assert!(matches!(
        plan(
            RenderOperation::Clear(LinearColor::TRANSPARENT),
            RasterParameters::new(&[]).unwrap()
        ),
        Err(PlanError::InvalidProcedureView { .. })
    ));
    assert!(matches!(
        plan(
            RenderOperation::Procedure(invocation(program.clone(), false, 0)),
            RasterParameters::new(&[[0.; 4]; 2]).unwrap()
        ),
        Err(PlanError::InvalidProcedureView { .. })
    ));
    let compiled = plan(
        RenderOperation::Procedure(invocation(program, false, 0)),
        RasterParameters::new(&[[0.; 4]]).unwrap(),
    )
    .unwrap();
    assert_eq!(
        compiled.passes().iter().map(|pass| pass.id.get()).collect::<Vec<_>>(),
        [1, 2]
    );
}

#[derive(Default)]
struct ManualTime(AtomicU64);
impl Clock for ManualTime {
    fn now(&self) -> Result<MonotonicTime, TimeError> {
        Ok(MonotonicTime::from_nanos(self.0.load(Ordering::Relaxed)))
    }
}

mod atlas;
mod weighted;

#[test]
#[ignore = "requires a compute-capable portable adapter, including software Vulkan"]
fn portable_procedure_shares_one_gpu_pool_and_step_across_two_views() {
    let runtime = uuid::Uuid::new_v4();
    let device = DeviceGeneration::new(runtime, 1);
    let project = ProjectEpoch::new(runtime, 1);
    let mut receivers = Vec::new();
    let outputs = (1..=2)
        .map(|id| {
            let (frames, receiver) = readback_channel();
            receivers.push(receiver);
            ReadbackOutput {
                id: OutputId::new(id).unwrap(),
                extent: extent(),
                frames,
            }
        })
        .collect();
    let mut backend = WgpuBackend::new(
        WgpuConfig {
            outputs,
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
    let adapter = backend.device.as_ref().unwrap().adapter.get_info();
    eprintln!(
        "procedure fixture adapter: {} ({:?}, {:?})",
        adapter.name, adapter.backend, adapter.device_type
    );
    let clock = Arc::new(ManualTime::default());
    let mut time = TimeAuthority::new(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
    let percent = |value: f32| ((1.055 * value.powf(1.0 / 2.4) - 0.055) * 255.).round() as u8;
    let library = lower_glsl_functions_wgsl(
        "float increment(float old) { return old + 0.125; }",
        "gTest",
        "increment",
    )
    .unwrap();
    let linked = format!(
        "{library}\n{}",
        FIXTURE.replace("pool[tid.x].x += 0.125;", "pool[tid.x].x = gTest_entry(pool[tid.x].x);")
    );
    let program = ProcedureProgram::compile_wgsl(&linked).unwrap();
    let prefix = RasterParameters::new(&[[0.75, 0., 0., 0.]]).unwrap();
    let first = plan(
        RenderOperation::Procedure(invocation(program.clone(), false, 0)),
        prefix.clone(),
    )
    .unwrap();
    let prepare = |backend: &mut WgpuBackend, plan: &CompiledPlan, project, revision| {
        let identity = PlanIdentity {
            project,
            revision: PlanRevision::new(revision),
        };
        let bytes = backend.resource_bytes(plan).unwrap();
        // Two output image textures and their readback staging, one 16-byte pool, two 48-byte uniform blocks.
        let inputs = plan
            .external_textures()
            .iter()
            .map(|external| {
                assert_eq!(external.descriptor.format, PixelFormat::Rgba32Float);
                // The test texture occupies two rows of 256-byte staging per admitted frame.
                2 * 2 * 256 + 2 * 2 * 16
            })
            .sum::<u64>();
        assert_eq!(
            bytes,
            2 * (8 * 8 * 4 + Capture::resource_bytes(extent()))
                + 16
                + 2 * 48
                + (plan.passes().len() as u64 - 2) * 8 * 8 * 4
                + inputs
        );
        backend
            .prepare(
                plan,
                GenerationInfo {
                    generation: GenerationId::new(revision),
                    identity,
                    device,
                    bytes,
                    output_count: 2,
                },
            )
            .unwrap()
    };
    let mut serial = 0;
    let mut submit =
        |backend: &mut WgpuBackend, plan: &CompiledPlan, resources: &Resources, ms: u64, expected: [f32; 4]| {
            clock.0.store(ms * 1_000_000, Ordering::Relaxed);
            serial += 1;
            let token = CompletionToken { device, serial };
            backend.submit(resources, plan, token, time.sample().unwrap()).unwrap();
            backend.wait_for_completion(Duration::from_secs(10)).unwrap();
            assert_eq!(backend.completion().unwrap(), token);
            for (index, receiver) in receivers.iter().enumerate() {
                let frame = receiver.recv_timeout(Duration::from_secs(3)).unwrap();
                assert_eq!(frame.plan, resources.plan);
                let actual: [u8; 4] = frame.pixels[..4].try_into().unwrap();
                let expected = [
                    percent(expected[3]),
                    percent(expected[1 + index]),
                    percent(expected[0]),
                    255,
                ];
                assert!(
                    actual.into_iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                    "{actual:?} != {expected:?}"
                );
            }
        };
    let initial = prepare(&mut backend, &first, project, 1);
    submit(&mut backend, &first, &initial, 0, [0.25, 0.125, 0.75, 0.125]);
    submit(&mut backend, &first, &initial, 20, [0.375, 0.125, 0.75, 0.125]);
    assert!(prefix.replace(&[[0.5, 0., 0., 0.]]));
    // Same admitted timestamp and a live camera register change must not step the pool.
    submit(&mut backend, &first, &initial, 20, [0.375, 0.125, 0.5, 0.125]);

    let swapped =
        ProcedureProgram::compile_wgsl(&linked.replace("display[0].y, 1.0", "display[0].y + 0.125, 1.0")).unwrap();
    let paused = plan(
        RenderOperation::Procedure(invocation(swapped.clone(), true, 0)),
        prefix.clone(),
    )
    .unwrap();
    let held = prepare(&mut backend, &paused, project, 2);
    drop(initial);
    // New pipeline and plan preserve live state. View reads it without a second dispatch.
    submit(&mut backend, &paused, &held, 40, [0.375, 0.125, 0.5, 0.25]);
    let reset = plan(RenderOperation::Procedure(invocation(swapped, true, 1)), prefix.clone()).unwrap();
    let reset_pool = prepare(&mut backend, &reset, project, 3);
    drop(held);
    submit(&mut backend, &reset, &reset_pool, 60, [0.25, 0.125, 0.5, 0.25]);
    drop(reset_pool);

    // No plan generation retains the storage, so even a same-project/same-pass reappearance resets.
    let fresh = prepare(&mut backend, &first, project, 4);
    submit(&mut backend, &first, &fresh, 80, [0.25, 0.125, 0.5, 0.125]);

    // Two overlapping triangles screen their light in both the procedure and its raster-only view.
    let screen = ProcedureProgram::compile_wgsl(&FIXTURE.replace("triangle[id]", "triangle[id % 3u]")).unwrap();
    let screen = Procedure::with_parameter_block(
        screen,
        ProcedureLayout::new(1, 16, 6).unwrap(),
        [[0.125, 0., 0., 0.]].into(),
    )
    .unwrap()
    .with_blend(ProcedureBlend::Screen)
    .with_transport(true, 1);
    let overlap = plan(RenderOperation::Procedure(screen), prefix.clone()).unwrap();
    let resources = prepare(&mut backend, &overlap, project, 5);
    submit(
        &mut backend,
        &overlap,
        &resources,
        100,
        [0.4375, 0.234375, 0.75, 0.234375],
    );

    let program = ProcedureProgram::compile_wgsl(&textured_fixture()).unwrap();
    let mut inputs = [None; crate::procedure::MAX_PROCEDURE_TEXTURES];
    inputs[15] = TextureId::new(3);
    let operation = RenderOperation::Procedure(invocation(program, true, 2).with_compute_textures(inputs));
    let textured = plan_with_texture(operation, prefix.clone(), true).unwrap();
    let resources = prepare(&mut backend, &textured, project, 6);
    // Both views read the same compute result, including the transparent fallback sample.
    // The source is RGBA8 and round-trips through that format before the compute load.
    submit(
        &mut backend,
        &textured,
        &resources,
        120,
        [96.0 / 255.0, 0.125, 0.5, 0.0],
    );

    // Sample the second row to exercise row padding and preserve components outside
    // [0, 1], including W. A missing stream sample must clear the previous contents.
    let descriptor = TextureDescriptor {
        extent: Extent2D::new(2, 2).unwrap(),
        format: PixelFormat::Rgba32Float,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Opaque,
    };
    let stream = ImageStream::new(descriptor);
    let publish = |x: f32, w: f32| {
        let samples = [[0.; 4], [0.; 4], [0.; 4], [x, 0., 0., w]];
        let bytes = samples.into_iter().flatten().flat_map(f32::to_le_bytes).collect();
        stream
            .publish(Some(ImageData::new(descriptor, bytes).unwrap()))
            .unwrap();
    };
    let program = textured_fixture()
        .replace(
            "textureLoad(current, vec2i(0), 0).r",
            "abs(textureLoad(current, vec2i(1), 0).r) * 0.125 + textureLoad(current, vec2i(1), 0).a * 0.25",
        )
        .replace("else { pool[tid.x].x += 0.125; }", "");
    let program = program.replace("if uniforms[0].w > 0.0 { ", "{ ");
    let program = ProcedureProgram::compile_wgsl(&program).unwrap();
    let operation = RenderOperation::Procedure(invocation(program, false, 3).with_compute_textures(inputs));
    let data = plan_with_inputs(
        operation,
        prefix,
        false,
        vec![ExternalTexture {
            id: TextureId::new(3).unwrap(),
            descriptor,
            source: Some(ExternalSource::Frames(stream.clone())),
        }],
    )
    .unwrap();
    publish(-2.0, 0.25);
    let resources = prepare(&mut backend, &data, project, 7);
    submit(&mut backend, &data, &resources, 140, [0.3125, 0.125, 0.5, 0.0]);
    publish(4.0, 0.5);
    submit(&mut backend, &data, &resources, 160, [0.625, 0.125, 0.5, 0.0]);
    stream.publish(None).unwrap();
    submit(&mut backend, &data, &resources, 180, [0.0, 0.125, 0.5, 0.0]);
}
