use std::{sync::mpsc::Receiver, thread, time::Instant};

use super::*;
use crate::{
    compute::{ComputeDefinition, ComputeFormat, ComputeInvocation, ComputePass, ComputeProgram, ComputeResource},
    native::{D3d11Backend, D3d11Config, D3d11Control, InputLimits, OutputAttachment, OutputBinding, adapters},
    readback::{ReadbackFrame, readback_channel},
};
use golden_time::RationalRate;

#[test]
#[ignore = "requires a hardware D3D11 adapter"]
fn native_extension_rebuild_reseeds_compute_and_reconnects_readbacks() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let extent = Extent2D::new(1, 1).unwrap();
    let (screen, screen_frames) = readback_channel();
    let (recording, recording_frames) = readback_channel();
    let screen_id = OutputId::new(1).unwrap();
    let recording_id = OutputId::new(2).unwrap();
    let rate = RationalRate::new(60, 1).unwrap();
    let cfg = crate::runtime::RuntimeConfig {
        plan_limits: PlanLimits {
            max_passes: 2,
            max_external_textures: 2,
            max_outputs: 2,
            max_dependencies: 4,
            max_texture_dimension: 1024,
            max_texture_bytes: 4096,
        },
        resource_limits: ResourceLimits {
            max_bytes: 64 * 1024 * 1024,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
        max_input_bytes: NonZeroUsize::new(65536).unwrap(),
        max_retained_input_bytes: NonZeroUsize::new(131072).unwrap(),
        frame_rate: rate,
        additional_frame_rates: vec![],
        max_outstanding: NonZeroUsize::new(4).unwrap(),
        recovery_delay: Duration::from_millis(10),
        max_recovery_delay: Duration::from_millis(100),
        notifier: None,
    };
    let runtime = Uuid::new_v4();
    let device = DeviceGeneration::new(runtime, 1);
    let identity = PlanIdentity {
        project: ProjectEpoch::new(runtime, 0),
        revision: PlanRevision::new(1),
    };
    let control = D3d11Control::default();
    let backend = D3d11Backend::new(
        D3d11Config {
            adapter: adapter.id,
            diagnostics: None,
            inputs: InputLimits::default(),
            outputs: vec![OutputBinding::Readback {
                id: screen_id,
                extent,
                frames: screen,
            }],
            output_rates: vec![],
        },
        control.clone(),
        device,
    );
    let mut core = RenderCore::admit(backend, device, cfg.resource_limits.clone()).unwrap();
    core.initialize().unwrap();
    let receipt = control
        .topology
        .enqueue(
            vec![OutputAttachment::new(
                OutputBinding::Readback {
                    id: recording_id,
                    extent,
                    frames: recording,
                },
                rate,
            )],
            cfg.clone(),
        )
        .unwrap();
    let mut authority =
        TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
    let first = authority.sample().unwrap();
    assert_eq!(core.service_outputs(first, first.monotonic()), Some(vec![rate]));
    receipt.recv().unwrap().unwrap();
    let prepared = core.prepare(identity, compute_plan(&cfg.plan_limits)).unwrap();
    core.install(prepared).unwrap();
    let submit = |core: &mut RenderCore<D3d11Backend>, time| {
        let token = core.submit(time).unwrap().unwrap().token;
        let screen = completed_frame(core, &screen_frames);
        let recording = completed_frame(core, &recording_frames);
        assert_eq!(screen.submission, token);
        assert_eq!(recording.submission, token);
        assert_eq!(recording.plan, screen.plan);
        assert_eq!(recording.pixels, screen.pixels);
        screen
    };
    let seed = submit(&mut core, first);
    thread::sleep(Duration::from_millis(20));
    let advanced = submit(&mut core, authority.sample().unwrap());
    assert_ne!(advanced.pixels, seed.pixels);

    // Both endpoints have finished. Inject the loss status instead of resetting
    // the machine's driver, and run the real backend and plan rebuild path.
    core.backend_error(BackendError::DeviceLost);
    let replacement = device.next().unwrap();
    let (rebuilt_identity, plan) = core.reset_after_loss(replacement).unwrap().unwrap();
    assert_eq!(rebuilt_identity, identity);
    let prepared = core.prepare(rebuilt_identity, plan).unwrap();
    core.install(prepared).unwrap();
    let time = authority.sample().unwrap();
    core.reset_output_cadence(time);
    let recovered = submit(&mut core, time);
    assert_eq!(recovered.submission.device, replacement);
    assert_eq!(recovered.plan, seed.plan);
    assert_eq!(recovered.pixels, seed.pixels);
}

fn completed_frame(core: &mut RenderCore<D3d11Backend>, frames: &Receiver<ReadbackFrame>) -> ReadbackFrame {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        core.poll_completion().unwrap();
        if let Ok(frame) = frames.try_recv() {
            return frame;
        }
        assert!(Instant::now() < deadline, "native readback timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

fn compute_plan(limits: &PlanLimits) -> CompiledPlan {
    let source = r#"
        @group(0) @binding(0) var picture: texture_storage_2d<rgba8unorm, write>;
        @compute @workgroup_size(1) fn seed() {
            textureStore(picture, vec2i(0, 0), vec4f(0.5, 0.1, 0.0, 1.0));
        }
        @compute @workgroup_size(1) fn advance() {
            textureStore(picture, vec2i(0, 0), vec4f(0.2, 0.8, 0.0, 1.0));
        }
    "#;
    let pass = |entry: &str| ComputePass {
        entry: entry.into(),
        workgroups: [1, 1, 1],
        bindings: [(0, 0)].into(),
    };
    let program = ComputeProgram::compile(
        source,
        ComputeDefinition {
            resources: vec![ComputeResource::Texture {
                width: 1,
                height: 1,
                format: ComputeFormat::Rgba8Unorm,
            }],
            reset: vec![pass("seed")],
            step: vec![pass("advance")],
        },
        4,
    )
    .unwrap();
    let invocation = ComputeInvocation::new(program, 0).unwrap();
    let picture = TextureId::new(1).unwrap();
    RenderPlan {
        passes: vec![RenderPass {
            id: PassId::new(1).unwrap(),
            output: picture,
            descriptor: invocation.output_descriptor(),
            operation: RenderOperation::Compute(invocation),
        }],
        outputs: (1..=2)
            .map(|id| PlanOutput {
                id: OutputId::new(id).unwrap(),
                source: picture,
            })
            .collect(),
        ..Default::default()
    }
    .compile(limits)
    .unwrap()
}
