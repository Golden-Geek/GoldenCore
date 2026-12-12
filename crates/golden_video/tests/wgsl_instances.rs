#![cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]

use std::num::NonZeroUsize;
use std::time::Duration;

use golden_video::plan::{PlanLimits, PlanOutput, RasterParameters, RenderOperation, RenderPass, RenderPlan};
use golden_video::procedure::{MAX_PROCEDURE_TEXTURES, Procedure, ProcedureLayout, ProcedureProgram};
use golden_video::readback::{ReadbackSink, readback_channel};
use golden_video::runtime::{LatePolicy, PlanActivation, ResourceLimits, RuntimeConfig, VideoRuntime};
use golden_video::{
    AlphaMode, ColorEncoding, Extent2D, LinearColor, OutputId, PassId, PixelFormat, TextureDescriptor, TextureId,
};

const SOURCE: &str = include_str!("fixtures/instanced_procedure.wgsl");

fn extent() -> Extent2D {
    Extent2D::new(32, 32).unwrap()
}

fn invocation(program: ProcedureProgram) -> Procedure {
    let mut sources = [None; MAX_PROCEDURE_TEXTURES];
    sources[0] = TextureId::new(1);
    Procedure::with_parameter_block(
        program,
        ProcedureLayout::new(2, 32, 3).unwrap(),
        [[0.5, 0., 0., 0.]].into(),
    )
    .unwrap()
    .with_transport(true, 0)
    .with_compute_textures(sources)
}

#[test]
fn shared_wgsl_validates_stage_abi_without_a_device() {
    let program = ProcedureProgram::compile_wgsl(SOURCE).unwrap();
    invocation(program.clone());
    assert!(
        Procedure::with_parameter_block(program, ProcedureLayout::new(2, 16, 3).unwrap(), [[0.; 4]].into()).is_none()
    );
    let wrong = SOURCE.replace("@workgroup_size(64)", "@workgroup_size(32)");
    let error = ProcedureProgram::compile_wgsl(&wrong).err().unwrap();
    assert!(error.contains("advance"));
}

fn plan(procedure: Procedure) -> RenderPlan {
    let descriptor = TextureDescriptor {
        extent: extent(),
        format: PixelFormat::Rgba16Float,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let pass = |id, operation| RenderPass {
        id: PassId::new(id).unwrap(),
        output: TextureId::new(id).unwrap(),
        descriptor,
        operation,
    };
    RenderPlan {
        passes: vec![
            pass(
                3,
                RenderOperation::ProcedureView {
                    source: TextureId::new(2).unwrap(),
                    parameters: RasterParameters::new(&[[0.0, 0.25, 0.0, 0.0]]).unwrap(),
                },
            ),
            pass(2, RenderOperation::Procedure(procedure)),
            pass(
                1,
                RenderOperation::Clear(LinearColor::from_straight(0.0, 0.25, 0.0, 1.0).unwrap()),
            ),
        ],
        outputs: (1..=2)
            .map(|id| PlanOutput {
                id: OutputId::new(id).unwrap(),
                source: TextureId::new(id + 1).unwrap(),
            })
            .collect(),
        ..Default::default()
    }
}

fn config() -> RuntimeConfig {
    RuntimeConfig {
        plan_limits: PlanLimits {
            max_passes: 3,
            max_external_textures: 0,
            max_outputs: 2,
            max_dependencies: 6,
            max_texture_dimension: 32,
            max_texture_bytes: 64 * 1024,
        },
        resource_limits: ResourceLimits {
            max_bytes: 2 * 1024 * 1024,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
        additional_frame_rates: vec![],
        frame_rate: golden_time::RationalRate::new(60, 1).unwrap(),
        max_outstanding: NonZeroUsize::new(4).unwrap(),
        max_input_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
        max_retained_input_bytes: NonZeroUsize::new(2 * 1024 * 1024).unwrap(),
        recovery_delay: Duration::from_millis(10),
        max_recovery_delay: Duration::from_millis(100),
        notifier: None,
    }
}

fn verify(start: impl FnOnce([ReadbackSink; 2]) -> VideoRuntime) {
    let (main_sink, main_frames) = readback_channel();
    let (view_sink, view_frames) = readback_channel();
    let mut runtime = start([main_sink, view_sink]);
    let project = runtime.project_epoch();
    let epoch = runtime.read_time().unwrap().epoch();
    let procedure = invocation(ProcedureProgram::compile_wgsl(SOURCE).unwrap());
    runtime
        .submit_plan(
            project,
            plan(procedure),
            PlanActivation::NextFrame(epoch),
            LatePolicy::Activate,
        )
        .unwrap();
    let timeout = Duration::from_secs(10);
    let receive = |frames: &std::sync::mpsc::Receiver<_>| {
        frames.recv_timeout(timeout).unwrap_or_else(|error| {
            let mut outcomes = Vec::new();
            runtime.drain_outcomes(&mut outcomes, NonZeroUsize::new(4).unwrap());
            panic!(
                "instanced runtime returned no pixels: {error}, {outcomes:?}, {:?}",
                runtime.snapshot()
            );
        })
    };
    let main = receive(&main_frames);
    let view = receive(&view_frames);
    let rgb = |frame: &golden_video::readback::ReadbackFrame, x: usize, y: usize| {
        let i = (y * 32 + x) * 4;
        [frame.pixels[i + 2], frame.pixels[i + 1], frame.pixels[i]]
    };
    assert_eq!(main.plan, view.plan);
    assert_eq!(rgb(&main, 8, 24), [0; 3]);
    assert!(rgb(&main, 8, 12)[0].abs_diff(188) <= 1);
    assert_eq!(rgb(&main, 8, 12)[2], 0, "setup read a 1x1 transparent fallback");
    assert!(
        rgb(&main, 24, 20)[1].abs_diff(137) <= 1,
        "compute sampled the plan texture"
    );
    assert!(
        rgb(&view, 8, 12)[0].abs_diff(188) <= 1,
        "the view shares the initialized pool"
    );
    assert!(
        rgb(&view, 8, 12)[2].abs_diff(137) <= 1,
        "fragment uses the view's constant block"
    );
    let retired = runtime.retirement();
    drop(runtime);
    assert!(retired.wait(timeout));
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires a wgpu adapter, including software Vulkan"]
fn shared_wgsl_instances_draw_on_wgpu() {
    use golden_video::wgpu_backend::{ReadbackOutput, WgpuConfig};
    verify(|frames| {
        VideoRuntime::spawn_wgpu(
            config(),
            WgpuConfig {
                outputs: frames
                    .into_iter()
                    .zip(1..)
                    .map(|(frames, id)| ReadbackOutput {
                        id: OutputId::new(id).unwrap(),
                        extent: extent(),
                        frames,
                    })
                    .collect(),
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
fn shared_wgsl_instances_draw_on_d3d11() {
    use golden_video::native::{D3d11Config, OutputBinding, preferred_adapters};
    verify(|frames| {
        VideoRuntime::spawn_d3d11(
            config(),
            D3d11Config {
                adapter: preferred_adapters().unwrap().first().unwrap().id,
                diagnostics: None,
                outputs: frames
                    .into_iter()
                    .zip(1..)
                    .map(|(frames, id)| OutputBinding::Readback {
                        id: OutputId::new(id).unwrap(),
                        extent: extent(),
                        frames,
                    })
                    .collect(),
                output_rates: vec![],
                inputs: Default::default(),
            },
        )
        .unwrap()
    });
}
