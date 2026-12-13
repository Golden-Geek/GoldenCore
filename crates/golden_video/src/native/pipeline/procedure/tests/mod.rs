use super::*;
use golden_time::{Clock, MonotonicTime, PlaybackRate, ShowPosition, TimeAuthority, TimeError};
use std::sync::atomic::{AtomicU64, Ordering};

const FIXTURE: &str = r#"
RWStructuredBuffer<float4> state : register(u0);
StructuredBuffer<float4> raster : register(t0);
cbuffer Frame : register(b0) { float4 frame; float4 work; };

[numthreads(1, 1, 1)]
void setup() { state[0] = 0.0; }

[numthreads(64, 1, 1)]
void advance(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= (uint)work.x) return;
    if (frame.w != 0.0) state[tid.x] = 0.0;
    else state[tid.x].x += frame.z;
}
float4 vertex(uint id : SV_VertexID, uint slot : SV_InstanceID) : SV_Position {
    return float4(float2(id, slot) + raster[slot].xy, 0.5, 1.0);
}
float4 pixel() : SV_Target { return float4(1, 0, 0, 1); }
"#;

#[test]
fn camera_counter_stage_is_bounded_charged_and_preserved_by_raster_specialization() {
    let program = ProcedureProgram::compile_hlsl_with_setup(FIXTURE).unwrap();
    let code = program.d3d11().unwrap();
    let kernel = compile(
        "RWStructuredBuffer<uint> counts:register(u1); [numthreads(64,1,1)] void count(uint i:SV_GroupIndex) { InterlockedAdd(counts[i%4],1); }",
        s!("count"),
        s!("cs_5_0"),
    ).unwrap();
    let profile = program.with_d3d11_counters(&kernel).unwrap();
    let specialized = profile.with_d3d11_raster(&code.vertex, &code.pixel).unwrap();
    assert_eq!(
        specialized.d3d11().unwrap().counters.as_deref(),
        Some(kernel.as_slice())
    );
    assert!(code.counters.is_none());
    let layout = ProcedureLayout::new(67, 16, 3).unwrap();
    let charge = |p| {
        Procedure::new(p, layout, [[0.0; 4]; PROCEDURE_PARAMETERS])
            .unwrap()
            .retained_bytes()
    };
    assert_eq!(charge(specialized), charge(program.clone()) + kernel.len());
    assert!(program.with_d3d11_counters(b"").is_err());
    let mut invalid = vec![0u8; MAX_STAGE_BYTES + 1];
    invalid[..4].copy_from_slice(b"DXBC");
    assert!(program.with_d3d11_counters(&invalid).is_err());
}

#[test]
fn procedure_admits_only_bounded_layout_and_finite_constants() {
    let program =
        ProcedureProgram::compile_hlsl_with_setup(FIXTURE).expect("valid setup, compute, vertex and pixel stages");
    assert!(ProcedureProgram::compile_hlsl("not a shader").is_err());
    for (count, stride, vertices) in [
        (0, 32, 6),
        (1_048_577, 32, 6),
        (262_145, 256, 6),
        (1, 3, 6),
        (1, 260, 6),
        (1, 32, 4),
    ] {
        assert!(ProcedureLayout::new(count, stride, vertices).is_none());
    }
    assert_eq!(
        ProcedureLayout::new(1_048_576, 64, 6).unwrap().bytes(),
        64 * 1024 * 1024
    );
    let layout = ProcedureLayout::new(768, 16, 3).unwrap();
    let mut constants = [[0.0; 4]; PROCEDURE_PARAMETERS];
    let pass = Procedure::new(program.clone(), layout, constants).unwrap();
    assert_eq!(pass.gpu_bytes(), 768 * 16 + 160);
    assert!(pass.retained_bytes() > 0);
    constants[1][2] = f32::NAN;
    assert!(Procedure::new(program, layout, constants).is_none());
}

#[test]
fn procedure_variable_blocks_have_bounded_cpu_and_gpu_charges() {
    let program = ProcedureProgram::compile_hlsl(FIXTURE).unwrap();
    let layout = ProcedureLayout::new(1, 16, 3).unwrap();
    let new = |len| Procedure::with_parameter_block(program.clone(), layout, vec![[0.0; 4]; len].into());
    let short = new(0).unwrap();
    let long = new(MAX_PROCEDURE_PARAMETERS).unwrap();
    assert_eq!(
        long.gpu_bytes() - short.gpu_bytes(),
        16 * MAX_PROCEDURE_PARAMETERS as u64
    );
    assert_eq!(
        long.parameter_bytes() - short.parameter_bytes(),
        16 * MAX_PROCEDURE_PARAMETERS
    );
    assert!(new(MAX_PROCEDURE_PARAMETERS + 1).is_none());
}

#[derive(Default)]
struct TestClock(AtomicU64);

#[test]
fn raster_view_demands_one_owner_and_cannot_bind_an_unrelated_target_or_larger_layout() {
    use crate::{
        AlphaMode, ColorEncoding, Extent2D, LinearColor, OutputId, PixelFormat, TextureDescriptor, TextureId,
        plan::{PlanError, PlanLimits, PlanOutput, RasterParameters, RenderOperation, RenderPass, RenderPlan},
    };
    let owner = TextureId::new(73).unwrap();
    let view = TextureId::new(2).unwrap();
    let descriptor = TextureDescriptor {
        extent: Extent2D::new(16, 16).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let write = |target: TextureId, operation| RenderPass {
        id: PassId::new(target.get()).unwrap(),
        output: target,
        descriptor,
        operation,
    };
    let plan = |operation, size: usize| RenderPlan {
        passes: vec![
            write(
                view,
                RenderOperation::ProcedureView {
                    source: owner,
                    parameters: RasterParameters::new(&vec![[1.; 4]; size]).unwrap(),
                },
            ),
            write(owner, operation),
        ],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source: view,
        }],
        ..Default::default()
    };
    let limits = PlanLimits {
        max_passes: 8,
        max_external_textures: 4,
        max_outputs: 4,
        max_dependencies: 4,
        max_texture_dimension: 16,
        max_texture_bytes: 4096,
    };
    let procedure = Procedure::new(
        ProcedureProgram::compile_hlsl(FIXTURE).unwrap(),
        ProcedureLayout::new(64, 16, 3).unwrap(),
        [[0.; 4]; PROCEDURE_PARAMETERS],
    )
    .unwrap();
    let compiled = plan(RenderOperation::Procedure(procedure.clone()), 4)
        .compile(&limits)
        .unwrap();
    assert_eq!(
        compiled.passes().iter().map(|pass| pass.output).collect::<Vec<_>>(),
        [owner, view]
    );
    for rejected in [
        plan(RenderOperation::Clear(LinearColor::TRANSPARENT), 4),
        plan(RenderOperation::Procedure(procedure), 9),
    ] {
        assert!(matches!(
            rejected.compile(&limits),
            Err(PlanError::InvalidProcedureView { .. })
        ));
    }
}

impl Clock for TestClock {
    fn now(&self) -> std::result::Result<MonotonicTime, TimeError> {
        Ok(MonotonicTime::from_nanos(self.0.load(Ordering::Relaxed)))
    }
}

#[test]
fn procedure_clock_fences_seeks_and_deduplicates_content_without_backfilling_pause() {
    use clock::Work::*;
    let ticks = Arc::new(TestClock::default());
    let mut time = TimeAuthority::new(ticks.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
    let mut pool = clock::ProcedureClock::default();
    let mut other = clock::ProcedureClock::default();
    let advance = |ms: u64| {
        ticks.0.store(ms * 1_000_000, Ordering::Relaxed);
    };

    assert!(!pool.ready());
    assert_eq!(pool.sample(time.sample().unwrap(), false, 0), Reset);
    advance(20);
    let tick = time.sample().unwrap();
    assert_eq!(pool.sample(tick, false, 0), Step(20_000_000));
    assert_eq!(pool.sample(tick, false, 0), Hold);
    assert_eq!(
        other.sample(tick, false, 0),
        Reset,
        "distinct pools see their own first tick"
    );
    advance(40);
    let tick = time.sample().unwrap();
    assert_eq!(pool.sample(tick, true, 0), Hold);
    assert_eq!(other.sample(tick, false, 0), Step(20_000_000));
    advance(4040);
    assert_eq!(pool.sample(time.sample().unwrap(), false, 0), Hold);
    assert_eq!(pool.elapsed_ns(), 20_000_000);
    advance(4060);
    assert_eq!(pool.sample(time.sample().unwrap(), false, 0), Step(20_000_000));
    advance(5000);
    assert_eq!(pool.sample(time.sample().unwrap(), false, 0), Step(100_000_000));
    advance(5020);
    assert_eq!(pool.sample(time.sample().unwrap(), true, 1), Reset);
    advance(5040);
    assert_eq!(pool.sample(time.sample().unwrap(), true, 1), Hold);
    time.discontinuity(ShowPosition::from_nanos(50_000_000_000), PlaybackRate::NORMAL)
        .unwrap();
    assert_eq!(
        pool.sample(time.sample().unwrap(), false, 1),
        Reset,
        "seek does not integrate a gap"
    );
    advance(5060);
    assert_eq!(pool.sample(time.sample().unwrap(), false, 1), Step(20_000_000));
    time.discontinuity(ShowPosition::from_nanos(100), PlaybackRate::PAUSED)
        .unwrap();
    assert_eq!(pool.sample(time.sample().unwrap(), false, 1), Reset);
    advance(5080);
    assert_eq!(pool.sample(time.sample().unwrap(), false, 1), Hold);
}
