#![cfg(any(all(windows, feature = "video-extensions-d3d11"), feature = "video-extensions-wgpu"))]

use std::{
    num::NonZeroUsize,
    sync::mpsc::Receiver,
    thread,
    time::{Duration, Instant},
};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ContractResult, DiagnosticCode, ExecutionClass, ExtensionChange, ImplementationKey,
        ModuleExtensions, PackageArtifact, PackageSelection, PackageStore, PermissionKind, PermissionScope,
        PreparedContribution, describe_host, register_video_extensions,
    },
    ui_sync::UiProjectFileSpec,
};
use golden_video::{
    OutputId, PassId, TextureId,
    compute::ComputeInvocation,
    extension::PreparedVideoProgram,
    plan::{PlanLimits, PlanOutput, RenderOperation, RenderPass, RenderPlan, SampleFilter},
    readback::{ReadbackFrame, ReadbackSink, readback_channel},
    runtime::{
        GenerationInfo, LatePolicy, NullConfig, OutcomeKind, PlanActivation, PlanIdentity, ResourceLimits,
        RuntimeConfig, VideoRuntime,
    },
};
use serde_json::json;

golden_core::define_node_enum!(
    enum VideoApp {}
);
impl ProjectLifecycle for VideoApp {
    fn register_extension_modules(modules: &mut ModuleExtensions<'_>) -> ContractResult<()> {
        register_video_extensions(modules, 1024 * 1024)
    }
}

golden_core::define_node_enum!(
    enum CoreOnly {}
);
impl ProjectLifecycle for CoreOnly {}

const WGSL: &str = include_str!("../../golden_video/tests/fixtures/extension_counter.wgsl");
#[path = "../../golden_video/tests/fixtures/triangles/mod.rs"]
mod triangles;
const WAIT: Duration = Duration::from_secs(8);

fn key() -> ImplementationKey {
    ImplementationKey {
        contract: "golden.video.compute@1".parse().unwrap(),
        implementation: "studio.counter:program".parse().unwrap(),
    }
}

fn permission() -> PermissionScope {
    PermissionScope {
        kind: PermissionKind::Gpu,
        scope: "compute".parse().unwrap(),
    }
}

fn archive(version: &str, wgsl: &str) -> PackageArtifact {
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":"studio.counter", "name":"Counter", "version":version,
        "requires":[{"id":"golden.video.compute","major":1}],
        "permissions":[{"kind":"gpu","scope":"compute","required":true}],
        "contributes":[{
            "id":"program", "contract":"golden.video.compute", "major":1, "kind":"contribute", "execution":"video",
            "permissions":[{"kind":"gpu","scope":"compute"}], "data":{"program":"counter.json"}
        }]
    }))
    .unwrap();
    let program = serde_json::to_vec(&json!({
        "shader":"counter.wgsl",
        "compute":{
            "resources":[{"kind":"storageBuffer","bytes":4},{"kind":"texture","width":1,"height":1,"format":"rgba8Unorm"}],
            "reset":[{"entry":"initialize","workgroups":[1,1,1],"bindings":{"0":0,"1":1}}],
            "step":[{"entry":"advance","workgroups":[1,1,1],"bindings":{"0":0,"1":1}}]
        },
        "output":1, "previousTick":[0]
    })).unwrap();
    PackageArtifact::pack(
        manifest,
        [
            ("counter.json".parse().unwrap(), program),
            ("counter.wgsl".parse().unwrap(), wgsl.as_bytes().to_vec()),
        ]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn host() -> (tempfile::TempDir, ProductionRuntime<VideoApp>) {
    let profile = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<VideoApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    (profile, runtime)
}

fn stage(runtime: &ProductionRuntime<VideoApp>, artifact: PackageArtifact) -> PackageSelection {
    runtime.extensions().stage(artifact.archive_bytes().to_vec()).unwrap()
}

fn activate(runtime: &ProductionRuntime<VideoApp>, selected: &PackageSelection) -> ContractResult<()> {
    let manager = runtime.extensions();
    let review = manager.review_activation(selected)?;
    manager.approve_activation(selected, review.epoch, &[permission()].into())?;
    manager.apply_reviewed(selected, review.epoch)?;
    Ok(())
}

fn checked(runtime: &ProductionRuntime<VideoApp>) -> PreparedContribution<PreparedVideoProgram> {
    runtime.extension_registry().prepared_contribution(&key()).unwrap()
}

fn bound(program: &PreparedContribution<PreparedVideoProgram>) -> ComputeInvocation {
    let mut invocation = program
        .value()
        .unwrap()
        .bind(program.lease().identity(), program.lease().guard(), None, &[])
        .unwrap();
    invocation.paused = true;
    invocation
}

#[test]
fn video_is_explicit_and_registry_preparation_is_atomic() {
    let offline = describe_host::<CoreOnly>().unwrap();
    assert!(!offline.classes.contains(&ExecutionClass::Video));
    assert!(
        offline
            .contracts
            .iter()
            .all(|contract| contract.descriptor.key != key().contract)
    );

    let (_profile, runtime) = host();
    assert!(
        runtime
            .extension_registry()
            .description()
            .classes
            .contains(&ExecutionClass::Video)
    );
    let initial = stage(&runtime, archive("1.0.0", WGSL));
    let manager = runtime.extensions();
    let no_gpu_grant = manager
        .apply(ExtensionChange::Enable {
            selection: initial.clone(),
        })
        .unwrap_err();
    assert_eq!(no_gpu_grant.code, DiagnosticCode::PermissionDenied);
    assert!(
        runtime
            .extension_registry()
            .prepared_contribution::<PreparedVideoProgram>(&key())
            .is_err()
    );
    activate(&runtime, &initial).unwrap();
    let original = checked(&runtime);
    assert_eq!(original.lease().identity().selection, initial);

    let broken = stage(&runtime, archive("1.1.0", "malformed WGSL"));
    let before = runtime.extension_registry();
    let rejected = activate(&runtime, &broken).unwrap_err();
    assert_eq!(rejected.code, DiagnosticCode::InvalidPackage);
    assert_eq!(rejected.declaration.as_deref(), Some("studio.counter:program"));
    assert_eq!(runtime.extension_registry().epoch(), before.epoch());
    assert!(std::ptr::eq(
        original.value().unwrap(),
        checked(&runtime).value().unwrap()
    ));
    assert!(
        runtime
            .extension_registry()
            .prepared_contribution::<String>(&key())
            .is_err()
    );

    let independent = PackageArtifact::pack(
        serde_json::from_value(json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"studio.independent", "name":"Independent", "version":"1.0.0"
        }))
        .unwrap(),
        Default::default(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let independent = stage(&runtime, independent);
    manager
        .apply(ExtensionChange::Enable { selection: independent })
        .unwrap();
    let unchanged = checked(&runtime);
    assert_eq!(
        original.lease().identity().generation,
        unchanged.lease().identity().generation
    );
    assert!(std::ptr::eq(original.value().unwrap(), unchanged.value().unwrap()));

    manager.revoke_grant(&initial, &permission()).unwrap();
    assert!(original.value().is_err());
    assert!(!original.lease().guard().is_current());
    assert!(
        runtime
            .extension_registry()
            .prepared_contribution::<PreparedVideoProgram>(&key())
            .is_err()
    );
}

#[test]
fn independent_triangle_archives_require_distinct_approvals_and_keep_separate_leases() {
    use golden_video::extension::PreparedTriangleProgram;
    let (_profile, runtime) = host();
    let manager = runtime.extensions();
    let gpu = PermissionScope {
        kind: PermissionKind::Gpu,
        scope: "triangles".parse().unwrap(),
    };
    let mut live = Vec::new();
    for (id, description, shader) in [
        ("studio.planes", triangles::planes(), triangles::PLANES),
        ("studio.tiles", triangles::tiles(), triangles::TILES),
        ("studio.image", triangles::image(), triangles::IMAGE),
        (
            "studio.image-composite",
            triangles::image_composite(),
            triangles::IMAGE_COMPOSITE,
        ),
    ] {
        let selection = stage(&runtime, triangles::archive(id, description, shader));
        let denied = manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap_err();
        assert_eq!(denied.code, DiagnosticCode::PermissionDenied);
        let review = manager.review_activation(&selection).unwrap();
        manager
            .approve_activation(&selection, review.epoch, &[gpu.clone()].into())
            .unwrap();
        manager.apply_reviewed(&selection, review.epoch).unwrap();
        let key = ImplementationKey {
            contract: "golden.video.triangles@1".parse().unwrap(),
            implementation: format!("{id}:program").parse().unwrap(),
        };
        let prepared = runtime
            .extension_registry()
            .prepared_contribution::<PreparedTriangleProgram>(&key)
            .unwrap();
        assert_eq!(prepared.lease().identity().selection, selection);
        live.push((selection, prepared));
    }
    assert_eq!(live[0].1.value().unwrap().definition().stride, 16);
    assert_eq!(live[1].1.value().unwrap().definition().stride, 32);
    manager.revoke_grant(&live[0].0, &gpu).unwrap();
    assert!(live[0].1.value().is_err());
    assert!(live[1].1.value().is_ok());
    assert_eq!(live[2].1.value().unwrap().definition().raster_inputs, Some(1));
    assert_eq!(live[3].1.value().unwrap().definition().raster_inputs, Some(2));
    manager.revoke_grant(&live[2].0, &gpu).unwrap();
    assert!(live[2].1.value().is_err());
    assert!(live[3].1.value().is_ok());
}

fn render_config() -> RuntimeConfig {
    RuntimeConfig {
        plan_limits: PlanLimits {
            max_passes: 3,
            max_external_textures: 0,
            max_outputs: 2,
            max_dependencies: 4,
            max_texture_dimension: 16,
            max_texture_bytes: 4096,
        },
        resource_limits: ResourceLimits {
            max_bytes: 4 * 1024 * 1024,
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

fn submit(runtime: &mut VideoRuntime, invocation: ComputeInvocation) -> GenerationInfo {
    let descriptor = invocation.output_descriptor();
    let source = TextureId::new(1).unwrap();
    let sampled = TextureId::new(2).unwrap();
    let plan = RenderPlan {
        passes: vec![
            RenderPass {
                id: PassId::new(1).unwrap(),
                output: source,
                descriptor,
                operation: RenderOperation::Compute(invocation),
            },
            RenderPass {
                id: PassId::new(2).unwrap(),
                output: sampled,
                descriptor,
                operation: RenderOperation::Sample {
                    source,
                    filter: SampleFilter::Nearest,
                },
            },
        ],
        outputs: vec![
            PlanOutput {
                id: OutputId::new(1).unwrap(),
                source,
            },
            PlanOutput {
                id: OutputId::new(2).unwrap(),
                source: sampled,
            },
        ],
        ..Default::default()
    };
    let epoch = runtime.read_time().unwrap().epoch();
    let request = runtime
        .submit_plan(
            runtime.project_epoch(),
            plan,
            PlanActivation::NextFrame(epoch),
            LatePolicy::Activate,
        )
        .unwrap();
    wait(|| {
        let mut outcomes = Vec::new();
        runtime.drain_outcomes(&mut outcomes, NonZeroUsize::new(4).unwrap());
        outcomes
            .into_iter()
            .find(|outcome| outcome.request == request)
            .map(|outcome| match outcome.result {
                OutcomeKind::Installed { generation, .. } => generation,
                other => panic!("the prepared video plan failed to install: {other:?}"),
            })
    })
}

fn wait<T>(mut sample: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = sample() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for registry video plan");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn device_recovery_reuses_only_the_live_registry_program() {
    let (_profile, runtime) = host();
    let selection = stage(&runtime, archive("1.0.0", WGSL));
    activate(&runtime, &selection).unwrap();
    let chosen = checked(&runtime);
    let mut render = VideoRuntime::spawn_null(render_config(), NullConfig::default()).unwrap();
    let initial = submit(&mut render, bound(&chosen));
    let control = render.null_control().unwrap();
    control.fail_next_resets(1);
    control.lose_device();
    let rebuilt = wait(|| {
        render
            .snapshot()
            .resources?
            .active
            .filter(|active| active.device != initial.device)
    });
    assert_eq!(rebuilt.identity, initial.identity);
    assert_ne!(rebuilt.generation, initial.generation);
    assert_eq!(control.snapshot().reset_attempts, 2);
    assert_eq!(rebuilt.bytes, initial.bytes);
    wait(|| {
        render
            .snapshot()
            .last_frame
            .filter(|frame| frame.completion.device == rebuilt.device)
    });
    let current = checked(&runtime);
    assert_eq!(
        current.lease().identity().generation,
        chosen.lease().identity().generation
    );
    assert!(std::ptr::eq(current.value().unwrap(), chosen.value().unwrap()));
    let retirement = render.retirement();
    drop(render);
    assert!(retirement.wait(WAIT));
}

fn frame(receiver: &Receiver<ReadbackFrame>, identity: PlanIdentity, expected: u8) -> ReadbackFrame {
    let deadline = Instant::now() + WAIT;
    loop {
        let frame = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if frame.plan == identity && frame.pixels[2].abs_diff(expected) <= 3 {
            return frame;
        }
    }
}

fn offscreen(start: impl FnOnce([ReadbackSink; 2]) -> VideoRuntime) {
    let (_profile, runtime) = host();
    let original = stage(&runtime, archive("1.0.0", WGSL));
    activate(&runtime, &original).unwrap();
    let first = checked(&runtime);
    let (screen, screen_frames) = readback_channel();
    let (recording, recording_frames) = readback_channel();
    let mut render = start([screen, recording]);
    let first_draw = submit(&mut render, bound(&first));
    frame(&screen_frames, first_draw.identity, 71);
    frame(&recording_frames, first_draw.identity, 71);

    let broken = stage(&runtime, archive("1.1.0", "invalid WGSL"));
    assert!(activate(&runtime, &broken).is_err());
    frame(&screen_frames, first_draw.identity, 71);
    assert!(first.lease().guard().is_current());

    let valid = stage(&runtime, archive("1.2.0", &WGSL.replace("0.0625", "0.25")));
    activate(&runtime, &valid).unwrap();
    assert!(!first.lease().guard().is_current());
    frame(&screen_frames, first_draw.identity, 0);
    frame(&recording_frames, first_draw.identity, 0);
    let replacement = checked(&runtime);
    let next = submit(&mut render, bound(&replacement));
    let preview = frame(&screen_frames, next.identity, 137);
    let recorder = frame(&recording_frames, next.identity, 137);
    assert_eq!(preview.pixels.len(), 8 * 8 * 4);
    assert_eq!(recorder.pixels.len(), 16 * 16 * 4);
    assert_eq!(preview.pixels[2], recorder.pixels[2]);

    runtime.extensions().revoke_grant(&valid, &permission()).unwrap();
    assert!(replacement.value().is_err());
    frame(&screen_frames, next.identity, 0);
    frame(&recording_frames, next.identity, 0);
    let retirement = render.retirement();
    drop(render);
    assert!(retirement.wait(WAIT));
}

#[cfg(feature = "video-extensions-wgpu")]
#[test]
#[ignore = "requires an offscreen wgpu adapter"]
fn registry_video_updates_and_revokes_wgpu() {
    use golden_video::wgpu_backend::{ReadbackOutput, WgpuConfig};
    offscreen(|sinks| {
        let outputs = sinks
            .into_iter()
            .zip([8, 16])
            .enumerate()
            .map(|(index, (frames, side))| ReadbackOutput {
                id: OutputId::new(index as u64 + 1).unwrap(),
                extent: golden_video::Extent2D::new(side, side).unwrap(),
                frames,
            })
            .collect();
        VideoRuntime::spawn_wgpu(
            render_config(),
            WgpuConfig {
                outputs,
                ..Default::default()
            },
        )
        .unwrap()
    });
}

#[cfg(all(windows, feature = "video-extensions-d3d11"))]
#[test]
#[ignore = "requires an offscreen D3D11 adapter"]
fn registry_video_updates_and_revokes_d3d11() {
    use golden_video::native::{D3d11Config, OutputBinding, preferred_adapters};
    offscreen(|sinks| {
        let adapter = preferred_adapters().unwrap().into_iter().next().unwrap();
        let outputs = sinks
            .into_iter()
            .zip([8, 16])
            .enumerate()
            .map(|(index, (frames, side))| OutputBinding::Readback {
                id: OutputId::new(index as u64 + 1).unwrap(),
                extent: golden_video::Extent2D::new(side, side).unwrap(),
                frames,
            })
            .collect();
        VideoRuntime::spawn_d3d11(
            render_config(),
            D3d11Config {
                adapter: adapter.id,
                outputs,
                diagnostics: None,
                output_rates: vec![],
                inputs: Default::default(),
            },
        )
        .unwrap()
    });
}
