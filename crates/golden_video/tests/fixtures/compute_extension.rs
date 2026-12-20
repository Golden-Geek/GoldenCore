use super::*;
use golden_extensions::{
    ActiveExtension, ArchiveLimits, GrantSet, PackageArtifact, PackageOrigin, PackageSelection, PermissionKind,
    PermissionScope, WireCounter,
};
use golden_io::RevisionSource;
use golden_video::extension::{PreparedVideoProgram, VideoProgram, VideoProgramError};
use serde_json::json;

const WGSL: &str = include_str!("extension_counter.wgsl");
const BYTES: u64 = 8;

fn definition() -> VideoProgram {
    let pass = |entry| ComputePass {
        entry: String::from(entry),
        workgroups: [1, 1, 1],
        bindings: [(0, 0), (1, 1)].into(),
    };
    VideoProgram {
        shader: "counter.wgsl".parse().unwrap(),
        compute: ComputeDefinition {
            resources: vec![
                ComputeResource::StorageBuffer { bytes: 4 },
                ComputeResource::Texture {
                    width: 1,
                    height: 1,
                    format: ComputeFormat::Rgba8Unorm,
                },
            ],
            reset: vec![pass("initialize")],
            step: vec![pass("advance")],
        },
        output: 1,
        texture_input: None,
        previous_tick: vec![0],
        resolution: None,
        bindings: None,
    }
}

fn artifact(program: &VideoProgram, source: &str) -> PackageArtifact {
    let manifest = serde_json::from_value(json!({
        "format": "golden.package/1", "sdkAbi": 1, "id": "studio.counter", "name": "Counter", "version": "1.0.0",
        "requires": [{"id":"golden.video.compute","major":1}],
        "permissions": [{"kind":"gpu","scope":"counter","required":true}],
        "contributes": [{
            "id":"program", "contract":"golden.video.compute", "major":1, "kind":"contribute",
            "execution":"video", "permissions":[{"kind":"gpu","scope":"counter"}],
            "data":{"program":"counter.json"}
        }]
    }))
    .unwrap();
    PackageArtifact::pack(
        manifest,
        [
            ("counter.json".parse().unwrap(), serde_json::to_vec(program).unwrap()),
            ("counter.wgsl".parse().unwrap(), source.as_bytes().to_vec()),
        ]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn approve(artifact: &PackageArtifact) -> GrantSet {
    let mut grants = GrantSet::default();
    grants
        .set(
            artifact,
            &PermissionScope {
                kind: PermissionKind::Gpu,
                scope: "counter".parse().unwrap(),
            },
            true,
        )
        .unwrap();
    grants
}

fn prepare(
    artifact: &PackageArtifact,
    grants: &GrantSet,
    bytes: u64,
) -> Result<PreparedVideoProgram, VideoProgramError> {
    PreparedVideoProgram::prepare(artifact, &"program".parse().unwrap(), grants, bytes)
}

fn owner(artifact: &PackageArtifact, generation: u64) -> ActiveExtension {
    ActiveExtension {
        selection: PackageSelection::from(artifact),
        generation: WireCounter::new(generation),
        origin: PackageOrigin::Installed,
    }
}

#[test]
fn video_binding_paths_pack_typed_values_and_reject_resource_conflicts() {
    use golden_parameters::ParamValue;
    let mut definition = definition();
    definition
        .compute
        .resources
        .push(ComputeResource::UniformBuffer { bytes: 16 });
    definition.bindings = Some(
        serde_json::from_value(json!({
            "uniforms": [{ "resource": 2, "values": [
                { "kind": "scalar", "field": "settings/enabled" },
                { "kind": "choice", "field": "mode", "values": { "pulse": 2.5 } },
                { "kind": "constant", "value": 0.0 },
                { "kind": "constant", "value": 0.0 }
            ] }]
        }))
        .unwrap(),
    );
    let data = json!({ "program": "counter.json" });
    let valid = artifact(&definition, WGSL);
    let loaded = VideoProgram::read(&valid, Some(&data)).unwrap();
    let bindings = loaded.bindings.unwrap();
    let packed = bindings
        .pack_uniforms(|path| match path {
            "settings/enabled" => Some(ParamValue::Bool(true)),
            "mode" => Some(ParamValue::Enum("pulse".into())),
            _ => None,
        })
        .unwrap();
    let expected: Vec<_> = [1.0_f32, 2.5, 0.0, 0.0]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    assert_eq!(packed, vec![(2, expected)]);
    assert!(
        bindings
            .pack_uniforms(|_| None)
            .unwrap_err()
            .contains("settings/enabled")
    );

    definition.bindings.as_mut().unwrap().pointer =
        Some(serde_json::from_value(json!({ "resource": 2, "tool": "input" })).unwrap());
    let conflicting = artifact(&definition, WGSL);
    assert!(
        VideoProgram::read(&conflicting, Some(&data))
            .unwrap_err()
            .to_string()
            .contains("multiple bindings")
    );
}

#[test]
fn video_archive_requires_exact_gpu_approval_explicit_feedback_and_bounded_dispatch() {
    let definition = definition();
    let package = artifact(&definition, WGSL);
    let grant = approve(&package);
    assert!(matches!(
        prepare(&package, &GrantSet::default(), BYTES),
        Err(VideoProgramError::Permission(_))
    ));
    let live = prepare(&package, &grant, BYTES).unwrap();
    assert_eq!(live.digest(), prepare(&package, &grant, BYTES).unwrap().digest());
    assert_eq!(live.output_descriptor().extent.width(), 1);
    let changed = artifact(&definition, &format!("{WGSL}\n// different archive revision"));
    assert!(matches!(
        prepare(&changed, &grant, BYTES),
        Err(VideoProgramError::Permission(_))
    ));
    assert_ne!(
        live.digest(),
        prepare(&changed, &approve(&changed), BYTES).unwrap().digest()
    );
    assert!(matches!(
        prepare(&package, &grant, BYTES - 1),
        Err(VideoProgramError::Compute(_))
    ));
    let source = RevisionSource::default();
    assert!(matches!(
        live.bind(&owner(&changed, 1), source.reader().guard_at(0), None, &[]),
        Err(VideoProgramError::StaleOwner)
    ));

    let mut without_feedback = definition.clone();
    without_feedback.previous_tick.clear();
    let undeclared = artifact(&without_feedback, WGSL);
    let error = prepare(&undeclared, &approve(&undeclared), BYTES).err().unwrap();
    assert!(error.to_string().contains("before its producer"), "{error}");

    let mut misordered = definition.clone();
    misordered.compute.reset[0].entry = "advance".into();
    let misordered = artifact(&misordered, WGSL);
    let error = prepare(&misordered, &approve(&misordered), BYTES).err().unwrap();
    assert!(
        error.to_string().contains("reset dispatch 0 reads resource 0"),
        "{error}"
    );

    let mut no_binding = definition.clone();
    no_binding.compute.step[0].bindings.remove(&0);
    let unbound = artifact(&no_binding, WGSL);
    let error = prepare(&unbound, &approve(&unbound), BYTES).err().unwrap();
    assert!(error.to_string().contains("missing binding 0"), "{error}");

    let mut too_many = definition.clone();
    too_many.compute.step[0].workgroups = [65_535, 65_535, 2];
    let excessive = artifact(&too_many, WGSL);
    let error = prepare(&excessive, &approve(&excessive), BYTES).err().unwrap();
    assert!(error.to_string().contains("invocation budget"), "{error}");

    let invalid = artifact(&definition, "invalid WGSL");
    assert!(matches!(
        prepare(&invalid, &approve(&invalid), BYTES),
        Err(VideoProgramError::Compute(_))
    ));
}

#[test]
fn a_revoked_candidate_never_installs_and_an_in_flight_plan_retires_at_completion() {
    let package = artifact(&definition(), WGSL);
    let prepared = prepare(&package, &approve(&package), BYTES).unwrap();
    let lifetime = RevisionSource::default();
    let guard = lifetime.reader().guard_at(0);
    let invocation = prepared.bind(&owner(&package, 1), guard.clone(), None, &[]).unwrap();
    let mut runtime = VideoRuntime::spawn_null(
        runtime_config(1024),
        NullConfig {
            auto_complete: false,
            ..Default::default()
        },
    )
    .unwrap();
    let control = runtime.null_control().unwrap();
    let first = submit(&mut runtime, compute_plan(invocation.clone(), false));
    let first = installed(&runtime, first);
    wait_for(|| control.snapshot().last_submitted.filter(|token| token.serial > 0));
    assert_eq!(first.bytes, BYTES);

    control.fail_next_prepare_after(1);
    let failed = submit(&mut runtime, compute_plan(invocation.clone(), true));
    assert!(matches!(outcome(&runtime, failed), OutcomeKind::Rejected(_)));
    let snapshot = runtime.snapshot().resources.unwrap();
    assert_eq!(snapshot.active, Some(first));
    assert_eq!(snapshot.bytes_used, BYTES);
    assert_eq!(control.snapshot().live, 1);

    lifetime.advance();
    let stale = submit(&mut runtime, compute_plan(invocation, true));
    assert!(
        matches!(outcome(&runtime, stale), OutcomeKind::Rejected(error) if error.code() == FailureCode::StaleSource)
    );
    assert!(matches!(
        prepared.bind(&owner(&package, 1), guard, None, &[]),
        Err(VideoProgramError::StaleOwner)
    ));

    let (replace, project) = runtime.replace_project().unwrap();
    let snapshot = wait_for(|| {
        runtime
            .snapshot()
            .resources
            .filter(|resources| resources.retiring_generations == 1)
    });
    assert_eq!(snapshot.bytes_used, BYTES);
    assert!(control.complete_through(control.snapshot().last_submitted.unwrap()));
    assert!(matches!(outcome(&runtime, replace), OutcomeKind::ProjectChanged(actual) if actual == project));
    assert_eq!(runtime.snapshot().resources.unwrap().bytes_used, 0);
}

#[test]
fn extension_frames_pin_their_plan_and_device_loss_fences_old_completions() {
    let package = artifact(&definition(), WGSL);
    let prepared = prepare(&package, &approve(&package), BYTES).unwrap();
    let first = RevisionSource::default();
    let second = RevisionSource::default();
    let bind = |generation, source: &RevisionSource| {
        prepared
            .bind(&owner(&package, generation), source.reader().guard_at(0), None, &[])
            .unwrap()
    };
    let mut runtime = VideoRuntime::spawn_null(
        runtime_config(1024),
        NullConfig {
            auto_complete: false,
            ..Default::default()
        },
    )
    .unwrap();
    let control = runtime.null_control().unwrap();
    let clock = Arc::new(TestClock::default());
    let epoch = runtime.read_time().unwrap().epoch();
    runtime
        .replace_clock(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL)
        .unwrap();
    wait_for(|| (runtime.read_time().unwrap().epoch() != epoch).then_some(()));

    let request = submit(&mut runtime, compute_plan(bind(1, &first), false));
    let old = installed(&runtime, request);
    let a = wait_for(|| control.snapshot().last_submitted.filter(|token| token.serial > 0));
    let request = submit(&mut runtime, compute_plan(bind(2, &second), true));
    wait_for(|| runtime.snapshot().prepared.then_some(()));
    first.advance();
    clock.0.store(16_666_667, Ordering::Relaxed);
    let live = installed(&runtime, request);
    let b = wait_for(|| {
        control
            .snapshot()
            .last_submitted
            .filter(|token| token.serial > a.serial)
    });
    assert_eq!(a.device, b.device);
    assert_ne!(old.identity, live.identity);
    assert_eq!((old.bytes, live.bytes), (BYTES, BYTES + 4));
    // The backend records a submitted token before the worker publishes the
    // corresponding resource snapshot. Observe the same generation in both.
    let overlap = wait_for(|| runtime.snapshot().resources.filter(|r| r.active == Some(live)));
    assert_eq!(overlap.retiring_generations, 1);
    assert_eq!(overlap.bytes_used, old.bytes + live.bytes);
    assert_eq!(control.snapshot().live, 3);
    assert!(control.complete_through(a));
    let drained = wait_for(|| runtime.snapshot().resources.filter(|r| r.retiring_generations == 0));
    assert_eq!(drained.bytes_used, live.bytes);
    assert_eq!(control.snapshot().live, 2);

    // Fail the first recreation while the replacement still has a submitted frame.
    control.fail_next_resets(1);
    control.lose_device();
    clock.0.store(33_333_334, Ordering::Relaxed);
    let rebuilt = wait_for(|| {
        let current = runtime.snapshot().resources?.active?;
        (current.device != live.device).then_some(current)
    });
    assert_eq!(control.snapshot().reset_attempts, 2);
    assert_eq!(rebuilt.identity, live.identity);
    assert_ne!(rebuilt.generation, live.generation);
    assert_eq!(rebuilt.bytes, live.bytes);
    let c = wait_for(|| {
        control
            .snapshot()
            .last_submitted
            .filter(|token| token.device == rebuilt.device && token.serial > 0)
    });
    runtime.close();
    assert!(!control.complete_through(b));
    assert_eq!(control.snapshot().live, 2);
    assert!(control.complete_through(c));
    assert!(runtime.retirement().wait(WAIT));
    let final_state = control.snapshot();
    assert_eq!(final_state.created, final_state.dropped);
    assert_eq!((final_state.live, final_state.live_bytes), (0, 0));
}

fn verify_offscreen(start: impl FnOnce([ReadbackSink; 2]) -> VideoRuntime) {
    let package = artifact(&definition(), WGSL);
    let program = prepare(&package, &approve(&package), BYTES).unwrap();
    let lifetime = RevisionSource::default();
    let invocation = program
        .bind(&owner(&package, 1), lifetime.reader().guard_at(0), None, &[])
        .unwrap();
    let (direct, direct_frames) = readback_channel();
    let (sample, sample_frames) = readback_channel();
    let mut runtime = start([direct, sample]);
    let clock = Arc::new(TestClock::default());
    let epoch = runtime.read_time().unwrap().epoch();
    runtime
        .replace_clock(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL)
        .unwrap();
    wait_for(|| (runtime.read_time().unwrap().epoch() != epoch).then_some(()));

    let request = submit(&mut runtime, compute_plan(invocation.clone(), true));
    let live = installed(&runtime, request).identity;
    let seed = read_output(&direct_frames, live, |frame| frame[3] == 255);
    let initial = seed.pixels[2];
    assert!(
        initial.abs_diff(71) <= 3,
        "the initial linear red is 1/16, got {initial}"
    );
    assert_eq!(
        read_output(&sample_frames, live, |frame| frame[3] == 255).pixels[2],
        initial
    );

    let mut rejected = compute_plan(invocation, true);
    rejected.passes[1].descriptor.alpha_mode = golden_video::AlphaMode::Straight;
    let candidate = submit(&mut runtime, rejected);
    clock.0.store(16_666_667, Ordering::Relaxed);
    assert!(matches!(outcome(&runtime, candidate), OutcomeKind::Rejected(_)));
    let stepped = read_output(&direct_frames, live, |frame| frame[2] > initial);
    let sampled = read_output(&sample_frames, live, |frame| frame[2] > initial);
    assert_eq!(stepped.pixels[2], sampled.pixels[2]);
    assert!(
        stepped.pixels[2].abs_diff(99) <= 3,
        "two consumers share the single step"
    );
    assert_eq!(stepped.submission, sampled.submission);

    lifetime.advance();
    clock.0.store(33_333_334, Ordering::Relaxed);
    for receiver in [&direct_frames, &sample_frames] {
        let frame = read_output(receiver, live, |frame| frame[2] == 0);
        assert!(frame.pixels.chunks_exact(4).all(|pixel| pixel[..3] == [0, 0, 0]));
    }
    let next_lifetime = RevisionSource::default();
    let replacement = program
        .bind(&owner(&package, 2), next_lifetime.reader().guard_at(0), None, &[])
        .unwrap();
    let request = submit(&mut runtime, compute_plan(replacement, true));
    wait_for(|| runtime.snapshot().prepared.then_some(()));
    clock.0.store(50_000_001, Ordering::Relaxed);
    let fresh = installed(&runtime, request).identity;
    for receiver in [&direct_frames, &sample_frames] {
        assert_eq!(read_output(receiver, fresh, |frame| frame[3] == 255).pixels[2], initial);
    }
    let retirement = runtime.retirement();
    drop(runtime);
    assert!(retirement.wait(WAIT));
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires a portable GPU adapter, including software Vulkan"]
fn approved_extension_renders_and_revokes_at_the_wgpu_boundary() {
    use golden_video::wgpu_backend::{ReadbackOutput, WgpuConfig};
    verify_offscreen(|sinks| {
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
            runtime_config(4 * 1024 * 1024),
            WgpuConfig {
                outputs,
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
#[ignore = "requires the Windows D3D11 adapter"]
fn approved_extension_renders_and_revokes_at_the_d3d11_boundary() {
    use golden_video::native::{D3d11Config, OutputBinding, preferred_adapters};
    verify_offscreen(|sinks| {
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
            runtime_config(4 * 1024 * 1024),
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
