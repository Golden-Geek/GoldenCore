use std::{sync::mpsc::Receiver, thread, time::Instant};

use super::*;
use crate::{
    extension::PreparedVideoProgram,
    readback::{ReadbackFrame, ReadbackSink, readback_channel},
    runtime::PlanSubmission,
};
use golden_extensions::{
    ActiveExtension, ArchiveLimits, GrantSet, PackageArtifact, PackageOrigin, PermissionScope, WireCounter,
};
use golden_io::RevisionSource;
use serde_json::json;

fn approved_plan(limits: &PlanLimits, owner: &RevisionSource) -> CompiledPlan {
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":"studio.counter", "name":"Counter", "version":"1.0.0",
        "requires":[{"id":"golden.video.compute","major":1}],
        "permissions":[{"kind":"gpu","scope":"compute","required":true}],
        "contributes":[{
            "id":"program", "contract":"golden.video.compute", "major":1, "kind":"contribute",
            "execution":"video", "permissions":[{"kind":"gpu","scope":"compute"}],
            "data":{"program":"counter.json"}
        }]
    }))
    .unwrap();
    let description = serde_json::to_vec(&json!({
        "shader":"counter.wgsl",
        "compute":{
            "resources":[{"kind":"storageBuffer","bytes":4},{"kind":"texture","width":1,"height":1,"format":"rgba8Unorm"}],
            "reset":[{"entry":"initialize","workgroups":[1,1,1],"bindings":{"0":0,"1":1}}],
            "step":[{"entry":"advance","workgroups":[1,1,1],"bindings":{"0":0,"1":1}}]
        },
        "previousTick":[0], "output":1
    })).unwrap();
    let archive = PackageArtifact::pack(
        manifest,
        [
            ("counter.json".parse().unwrap(), description),
            (
                "counter.wgsl".parse().unwrap(),
                include_bytes!("../../../../tests/fixtures/extension_counter.wgsl").to_vec(),
            ),
        ]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let mut grants = GrantSet::default();
    let scope = PermissionScope::from(&archive.manifest().permissions[0]);
    grants.set(&archive, &scope, true).unwrap();
    let program = PreparedVideoProgram::prepare(&archive, &"program".parse().unwrap(), &grants, 1024).unwrap();
    let generation = ActiveExtension {
        selection: (&archive).into(),
        origin: PackageOrigin::Installed,
        generation: WireCounter::new(1),
    };
    let invocation = program
        .bind(&generation, owner.reader().guard_at(0), None, &[])
        .unwrap();
    let source = TextureId::new(1).unwrap();
    let mut submission = PlanSubmission::new(RenderPlan {
        passes: vec![RenderPass {
            id: PassId::new(1).unwrap(),
            output: source,
            descriptor: invocation.output_descriptor(),
            operation: RenderOperation::Compute(invocation),
        }],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source,
        }],
        ..Default::default()
    });
    submission.attach_source_guards(limits.max_dependencies).unwrap();
    submission.compile(limits).unwrap()
}

fn verify_recovery<B: Backend>(start: impl FnOnce(DeviceGeneration, ReadbackSink) -> B) {
    let runtime = Uuid::new_v4();
    let device = DeviceGeneration::new(runtime, 1);
    let (screen, frames) = readback_channel();
    let mut core = RenderCore::admit(
        start(device, screen),
        device,
        ResourceLimits {
            max_bytes: 64 * 1024 * 1024,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
    )
    .unwrap();
    core.initialize().unwrap();
    let limits = PlanLimits {
        max_passes: 1,
        max_external_textures: 0,
        max_outputs: 1,
        max_dependencies: 4,
        max_texture_dimension: 2,
        max_texture_bytes: 16,
    };
    let identity = PlanIdentity {
        project: ProjectEpoch::new(runtime, 0),
        revision: PlanRevision::new(1),
    };
    let owner = RevisionSource::default();
    let plan = core.prepare(identity, approved_plan(&limits, &owner)).unwrap();
    let installed = core.install(plan).unwrap();
    let mut clock = TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
    let first = completed(&mut core, &frames, clock.sample().unwrap());
    thread::sleep(Duration::from_millis(20));
    let advanced = completed(&mut core, &frames, clock.sample().unwrap());
    assert!(advanced.pixels[2] > first.pixels[2]);

    // Both readbacks completed. Inject the loss status and rebuild real native allocations
    // without forcing the machine's display driver to reset.
    core.backend_error(BackendError::DeviceLost);
    let replacement = device.next().unwrap();
    let (saved_identity, saved_plan) = core.reset_after_loss(replacement).unwrap().unwrap();
    assert_eq!(saved_identity, identity);
    let recovered = core.prepare(saved_identity, saved_plan).unwrap();
    let recovered = core.install(recovered).unwrap();
    assert_ne!(installed.generation, recovered.generation);
    assert_eq!(recovered.device, replacement);
    let time = clock.sample().unwrap();
    core.reset_output_cadence(time);
    let recovered_frame = completed(&mut core, &frames, time);
    assert_eq!(recovered_frame.plan, first.plan);
    assert_eq!(recovered_frame.submission.device, replacement);
    assert_eq!(recovered_frame.pixels, first.pixels);

    owner.advance();
    core.backend_error(BackendError::DeviceLost);
    let (saved_identity, saved_plan) = core.reset_after_loss(replacement.next().unwrap()).unwrap().unwrap();
    assert!(matches!(
        core.prepare(saved_identity, saved_plan),
        Err(CoreError::StaleSource)
    ));
    assert!(core.snapshot().active.is_none());
}

fn completed<B: Backend>(
    core: &mut RenderCore<B>,
    frames: &Receiver<ReadbackFrame>,
    time: TimeSnapshot,
) -> ReadbackFrame {
    let token = core.submit(time).unwrap().unwrap().token;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        core.poll_completion().unwrap();
        if let Ok(frame) = frames.try_recv() {
            assert_eq!(frame.submission, token);
            return frame;
        }
        assert!(Instant::now() < deadline, "package readback timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires an offscreen wgpu adapter"]
fn wgpu_rebuilds_an_approved_package_without_reusing_old_device_state() {
    use crate::wgpu_backend::{ReadbackOutput, WgpuBackend, WgpuConfig};
    use golden_io::WorkerNotifier;
    verify_recovery(|device, frames| {
        WgpuBackend::new(
            WgpuConfig {
                outputs: vec![ReadbackOutput {
                    id: OutputId::new(1).unwrap(),
                    extent: Extent2D::new(1, 1).unwrap(),
                    frames,
                }],
                ..Default::default()
            },
            Vec::new(),
            device,
            WorkerNotifier::new(|| {}),
            NonZeroUsize::new(2).unwrap(),
        )
    });
}

#[cfg(all(windows, feature = "d3d11"))]
#[test]
#[ignore = "requires an offscreen D3D11 adapter"]
fn d3d11_rebuilds_an_approved_package_without_reusing_old_device_state() {
    use crate::native::{D3d11Backend, D3d11Config, D3d11Control, OutputBinding, preferred_adapters};
    verify_recovery(|device, frames| {
        D3d11Backend::new(
            D3d11Config {
                adapter: preferred_adapters().unwrap().into_iter().next().unwrap().id,
                outputs: vec![OutputBinding::Readback {
                    id: OutputId::new(1).unwrap(),
                    extent: Extent2D::new(1, 1).unwrap(),
                    frames,
                }],
                diagnostics: None,
                output_rates: Vec::new(),
                inputs: Default::default(),
            },
            D3d11Control::default(),
            device,
        )
    });
}
