use super::*;
use crate::{
    extension::{PreparedTriangleProgram, VideoProgramError},
    plan::{ExternalTexture, RasterParameters},
    readback::{ReadbackFrame, ReadbackSink, readback_channel},
    runtime::PlanSubmission,
};
use golden_extensions::{
    ActiveExtension, ArchiveLimits, GrantSet, PackageArtifact, PackageOrigin, PermissionScope, WireCounter,
};
use golden_io::RevisionSource;
use serde_json::json;
use std::{sync::mpsc::Receiver, thread, time::Instant};

#[path = "../../../../tests/fixtures/triangles/mod.rs"]
mod fixtures;
use fixtures::*;

fn prepare(artifact: &PackageArtifact, bytes: u64) -> Result<PreparedTriangleProgram, VideoProgramError> {
    let mut grants = GrantSet::default();
    let scope = PermissionScope::from(&artifact.manifest().permissions[0]);
    grants.set(artifact, &scope, true).unwrap();
    PreparedTriangleProgram::prepare(artifact, &"program".parse().unwrap(), &grants, bytes)
}

fn active(artifact: &PackageArtifact, generation: u64) -> ActiveExtension {
    ActiveExtension {
        selection: artifact.into(),
        origin: PackageOrigin::Installed,
        generation: WireCounter::new(generation),
    }
}

#[test]
fn rejects_unapproved_oversized_and_incompatible_packages() {
    let package = archive("studio.planes", planes(), PLANES);
    assert!(matches!(
        PreparedTriangleProgram::prepare(&package, &"program".parse().unwrap(), &GrantSet::default(), 80),
        Err(VideoProgramError::Permission(_))
    ));
    // 2 * 16 storage plus three vec4f uniforms (including both host registers).
    prepare(&package, 80).unwrap();
    assert!(prepare(&package, 79).is_err());
    for (field, invalid) in [
        ("stride", 32),
        ("capacity", 0),
        ("capacity", 1_048_577),
        ("vertices", 7),
        ("vertices", 1539),
        ("inputs", 1),
        ("inputs", 32),
        ("parameters", 257),
        ("parameters", 2),
    ] {
        let mut data = planes();
        data[field] = json!(invalid);
        assert!(
            prepare(&archive("studio.bad", data, PLANES), u64::MAX).is_err(),
            "{field}={invalid}"
        );
    }
    let mut data = planes();
    data["capacity"] = json!(1_048_576);
    data["vertices"] = json!(1536);
    assert!(prepare(&archive("studio.bad", data, PLANES), u64::MAX).is_err());
    for (count, shader) in [
        (0, IMAGE.to_owned()),
        (2, IMAGE.to_owned()),
        (16, IMAGE.to_owned()),
        (1, IMAGE.replace("@binding(20)", "@binding(19)")),
        (1, IMAGE.replace("@binding(20)", "@binding(21)")),
    ] {
        let mut data = image();
        data["rasterInputs"] = json!(count);
        assert!(prepare(&archive("studio.bad", data, &shader), 1024).is_err());
    }
    for shader in [
        PLANES.replace("@location(0) vec4f", "@location(1) vec4f"),
        PLANES.replace(
            "let plane =",
            "if index > 2u { loop { if index == 3u { break; } } } let plane =",
        ),
        PLANES.replace("workgroup_size(64)", "workgroup_size(32)"),
        PLANES.replace("fn advance", "fn invalid"),
    ] {
        assert!(prepare(&archive("studio.bad", planes(), &shader), 1024).is_err());
    }
}

#[test]
fn rejects_foreign_and_retired_owners_and_checks_each_binding() {
    let package = archive("studio.planes", planes(), PLANES);
    let program = prepare(&package, 80).unwrap();
    let lease = RevisionSource::default();
    let owner = active(&package, 1);
    let guard = lease.reader().guard_at(0);
    let bind = |owner: &ActiveExtension, count, value: f32, textures: &[TextureId]| {
        program.bind(owner, guard.clone(), count, [[value; 4]].into(), textures)
    };
    let other = archive("studio.tiles", tiles(), TILES);
    let source = TextureId::new(1).unwrap();
    assert!(bind(&active(&other, 1), 2, 0., &[]).is_err());
    assert!(bind(&owner, 0, 0., &[]).is_err());
    assert!(bind(&owner, 3, 0., &[]).is_err());
    assert!(bind(&owner, 2, f32::NAN, &[]).is_err());
    assert!(bind(&owner, 2, 0., &[source]).is_err());
    assert!(program.bind(&owner, guard.clone(), 1, [].into(), &[]).is_err());
    assert!(
        program
            .view(source, RasterParameters::new(&[[0.; 4]; 2]).unwrap())
            .is_err()
    );
    let first = bind(&owner, 1, 0., &[]).unwrap();
    let second = bind(&active(&package, 2), 1, 0., &[]).unwrap();
    assert_ne!(first.storage_owner(), second.storage_owner());
    lease.advance();
    assert!(!first.current());
    assert!(matches!(bind(&owner, 1, 0., &[]), Err(VideoProgramError::StaleOwner)));
}

fn extent() -> Extent2D {
    Extent2D::new(37, 23).unwrap()
}

fn submission(lease: &RevisionSource, tiled: bool) -> PlanSubmission {
    let texture = |n| TextureId::new(n).unwrap();
    let pass = |n, operation| RenderPass {
        id: PassId::new(n).unwrap(),
        output: texture(n),
        descriptor: TextureDescriptor {
            extent: extent(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
        operation,
    };
    let mut render = RenderPlan::default();
    let (package, parameters, inputs) = if tiled {
        render.passes.push(pass(
            4,
            RenderOperation::Clear(LinearColor::from_straight(0.5, 0., 1., 1.).unwrap()),
        ));
        (
            archive("studio.tiles", tiles(), TILES),
            vec![[0.; 4], [0., 0., 0.6, 0.6]],
            vec![texture(4)],
        )
    } else {
        (archive("studio.planes", planes(), PLANES), vec![[0.; 4]], vec![])
    };
    let program = prepare(&package, 1024).unwrap();
    let owner = program
        .bind(
            &active(&package, 1),
            lease.reader().guard_at(0),
            program.definition().capacity,
            parameters.into(),
            &inputs,
        )
        .unwrap();
    render.passes.push(pass(1, RenderOperation::Procedure(owner)));
    for index in 0..2 {
        let view = program
            .view(
                texture(1),
                RasterParameters::new(&[[index as f32, 0., 0., 0.]]).unwrap(),
            )
            .unwrap();
        render
            .passes
            .push(pass(index + 2, RenderOperation::ProcedureRaster(view)));
        render.outputs.push(PlanOutput {
            id: OutputId::new(index + 1).unwrap(),
            source: texture(index + 2),
        });
    }
    let mut submission = PlanSubmission::new(render);
    assert!(submission.attach_source_guards(0).is_none());
    submission.attach_source_guards(1).unwrap();
    submission
}

fn limits() -> PlanLimits {
    PlanLimits {
        max_passes: 7,
        max_external_textures: 1,
        max_outputs: 2,
        max_dependencies: 16,
        max_texture_dimension: 64,
        max_texture_bytes: 1024 * 1024,
    }
}

fn image_submission(leases: &[RevisionSource; 2]) -> PlanSubmission {
    let texture = |n| TextureId::new(n).unwrap();
    let pass = |n, extent, operation| RenderPass {
        id: PassId::new(n).unwrap(),
        output: texture(n),
        descriptor: TextureDescriptor {
            extent,
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
        operation,
    };
    let mut render = RenderPlan::default();
    render.passes.extend([
        pass(
            1,
            Extent2D::new(7, 5).unwrap(),
            RenderOperation::Clear(LinearColor::from_straight(1., 0., 0., 1.).unwrap()),
        ),
        pass(
            2,
            Extent2D::new(13, 3).unwrap(),
            RenderOperation::Clear(LinearColor::from_straight(0., 0., 1., 1.).unwrap()),
        ),
    ]);
    let picture = archive("studio.image", image(), IMAGE);
    let composite = archive("studio.image-composite", image_composite(), IMAGE_COMPOSITE);
    for (i, (archive, inputs, parameters)) in [
        (picture, vec![texture(2)], vec![]),
        (composite, vec![texture(1), texture(2)], vec![[0.5, 0., 0., 0.]]),
    ]
    .into_iter()
    .enumerate()
    {
        let program = prepare(&archive, 1024).unwrap();
        let owner = 3 + 2 * i as u64;
        let view = owner + 1;
        let invocation = program
            .bind(
                &active(&archive, i as u64 + 1),
                leases[i].reader().guard_at(0),
                1,
                parameters.into(),
                &[],
            )
            .unwrap();
        render
            .passes
            .push(pass(owner, extent(), RenderOperation::Procedure(invocation)));
        let prefix = RasterParameters::new(&[]).unwrap();
        assert!(program.view(texture(owner), prefix.clone()).is_err());
        let raster = program
            .view_with_inputs(texture(owner), prefix.clone(), &inputs)
            .unwrap();
        render
            .passes
            .push(pass(view, extent(), RenderOperation::ProcedureRaster(raster)));
        let mut output = view;
        if program.definition().resolve == Some(true) {
            assert!(program.resolve(texture(owner), texture(view), prefix.clone()).is_err());
            let resolve = program
                .resolve_with_inputs(texture(owner), texture(view), prefix, &inputs)
                .unwrap();
            output += 1;
            render
                .passes
                .push(pass(output, extent(), RenderOperation::ProcedureRaster(resolve)));
        }
        render.outputs.push(PlanOutput {
            id: OutputId::new(i as u64 + 1).unwrap(),
            source: texture(output),
        });
    }
    let mut submission = PlanSubmission::new(render);
    submission.attach_source_guards(2).unwrap();
    submission
}

#[test]
fn plan_requires_complete_color_images_and_preserves_resolve_inputs() {
    let leases = std::array::from_fn(|_| RevisionSource::default());
    image_submission(&leases).compile(&limits()).unwrap();

    for (index, swap) in [(3, (0, 1)), (3, (1, 2)), (6, (1, 2))] {
        let mut submission = image_submission(&leases);
        let RenderOperation::ProcedureRaster(draw) = &mut submission.plan.passes[index].operation else {
            panic!()
        };
        draw.textures.swap(swap.0, swap.1);
        assert!(matches!(
            submission.compile(&limits()),
            Err(crate::plan::PlanError::InvalidProcedureView { .. })
        ));
    }
    let mut submission = image_submission(&leases);
    let image = submission.plan.passes.remove(1);
    submission.plan.external_textures.push(ExternalTexture {
        id: image.output,
        descriptor: TextureDescriptor {
            alpha_mode: AlphaMode::Straight,
            ..image.descriptor
        },
        source: None,
    });
    assert!(matches!(
        submission.compile(&limits()),
        Err(crate::plan::PlanError::InvalidProcedureView { .. })
    ));
}

fn plan(lease: &RevisionSource, tiled: bool) -> CompiledPlan {
    submission(lease, tiled).compile(&limits()).unwrap()
}

#[test]
fn plan_rejects_rebinding_an_owner_to_a_larger_draw() {
    let lease = RevisionSource::default();
    let mut submission = submission(&lease, false);
    let RenderOperation::ProcedureRaster(draw) = &mut submission.plan.passes[1].operation else {
        panic!()
    };
    draw.vertices = 1536;
    assert!(matches!(
        submission.compile(&limits()),
        Err(crate::plan::PlanError::InvalidProcedureView { .. })
    ));
}

#[test]
fn one_guard_fences_all_views_during_preparation_and_recovery() {
    for tiled in [false, true] {
        let lease = RevisionSource::default();
        let compiled = plan(&lease, tiled);
        assert!(compiled.admission_is_current());
        lease.advance();
        assert!(!compiled.admission_is_current());
    }
}

fn read<B: Backend>(core: &mut RenderCore<B>, frames: &Receiver<ReadbackFrame>) -> ReadbackFrame {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        core.poll_completion().unwrap();
        if let Ok(frame) = frames.try_recv() {
            return frame;
        }
        assert!(Instant::now() < deadline, "triangle readback timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

fn verify<B: Backend>(start: impl FnOnce(DeviceGeneration, [ReadbackSink; 2]) -> B) {
    let runtime = Uuid::new_v4();
    let device = DeviceGeneration::new(runtime, 1);
    let (color_sink, color) = readback_channel();
    let (depth_sink, depth) = readback_channel();
    let mut core = RenderCore::admit(
        start(device, [color_sink, depth_sink]),
        device,
        ResourceLimits {
            max_bytes: 64 * 1024 * 1024,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
    )
    .unwrap();
    core.initialize().unwrap();
    let mut clock = TimeAuthority::new(SystemClock::new(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
    for tiled in [false, true] {
        let lease = RevisionSource::default();
        let identity = PlanIdentity {
            project: ProjectEpoch::new(runtime, 1),
            revision: PlanRevision::new(if tiled { 2 } else { 1 }),
        };
        let prepared = core.prepare(identity, plan(&lease, tiled)).unwrap();
        core.install(prepared).unwrap();
        let mut submit = || {
            let time = clock.sample().unwrap();
            core.reset_output_cadence(time);
            let token = core.submit(time).unwrap().unwrap().token;
            let pair = [read(&mut core, &color), read(&mut core, &depth)];
            for frame in &pair {
                assert_eq!(frame.submission, token);
                assert_eq!(frame.plan, identity);
                assert_eq!(frame.pixels.len(), 37 * 23 * 4);
            }
            pair
        };
        let [color, depth] = submit();
        let pixel =
            |frame: &ReadbackFrame, i: usize| [frame.pixels[i * 4 + 2], frame.pixels[i * 4 + 1], frame.pixels[i * 4]];
        let center = 11 * 37 + 18;
        let rgb = pixel(&color, center);
        let gray = pixel(&depth, center);
        println!(
            "tiled={tiled} center={rgb:?} depth={gray:?} corner={:?} corner_depth={:?}",
            pixel(&color, 0),
            pixel(&depth, 0)
        );
        assert_eq!(rgb, if tiled { [0, 0, 255] } else { [255, 0, 0] });
        assert_eq!(pixel(&color, 0), if tiled { [0; 3] } else { [0, 255, 0] });
        // The CPU preview converts linear 0.25, 0.5 and 0.75 to sRGB.
        assert!(gray.iter().all(|v| v.abs_diff(if tiled { 188 } else { 137 }) <= 1));
        assert!(
            pixel(&depth, 0)
                .iter()
                .all(|v| v.abs_diff(if tiled { 0 } else { 225 }) <= 1)
        );
        lease.advance();
        for frame in submit() {
            assert!(
                frame.pixels.chunks_exact(4).all(|p| p[..3] == [0; 3]),
                "revoked pass still visible"
            );
        }
    }
    let leases = std::array::from_fn(|_| RevisionSource::default());
    let identity = PlanIdentity {
        project: ProjectEpoch::new(runtime, 1),
        revision: PlanRevision::new(3),
    };
    let prepared = core
        .prepare(identity, image_submission(&leases).compile(&limits()).unwrap())
        .unwrap();
    core.install(prepared).unwrap();
    let mut sample = || {
        let time = clock.sample().unwrap();
        core.reset_output_cadence(time);
        let token = core.submit(time).unwrap().unwrap().token;
        [&color, &depth].map(|receiver| {
            let frame = read(&mut core, receiver);
            assert_eq!(frame.submission, token);
            assert_eq!(frame.plan, identity);
            let offset = (11 * 37 + 18) * 4;
            [frame.pixels[offset + 2], frame.pixels[offset + 1], frame.pixels[offset]]
        })
    };
    let [single, mixed] = sample();
    assert_eq!(single, [0, 0, 255]);
    assert!(
        mixed[0].abs_diff(188) <= 1 && mixed[1] == 0 && mixed[2].abs_diff(188) <= 1,
        "{mixed:?}"
    );
    leases[0].advance();
    assert_eq!(sample(), [[0; 3], mixed]);
    leases[1].advance();
    assert_eq!(sample(), [[0; 3]; 2]);
}

#[cfg(all(windows, feature = "d3d11"))]
#[test]
#[ignore = "requires an offscreen D3D11 adapter"]
fn d3d11_renders_depth_tested_package_views_and_revokes_both() {
    use crate::native::{D3d11Backend, D3d11Config, D3d11Control, OutputBinding, preferred_adapters};
    verify(|device, sinks| {
        D3d11Backend::new(
            D3d11Config {
                adapter: preferred_adapters().unwrap().into_iter().next().unwrap().id,
                outputs: sinks
                    .into_iter()
                    .enumerate()
                    .map(|(index, frames)| OutputBinding::Readback {
                        id: OutputId::new(index as u64 + 1).unwrap(),
                        extent: extent(),
                        frames,
                    })
                    .collect(),
                diagnostics: None,
                output_rates: Vec::new(),
                inputs: Default::default(),
            },
            D3d11Control::default(),
            device,
        )
    })
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires an offscreen wgpu adapter"]
fn wgpu_renders_depth_tested_package_views_and_revokes_both() {
    use crate::wgpu_backend::{ReadbackOutput, WgpuBackend, WgpuConfig};
    use golden_io::WorkerNotifier;
    verify(|device, sinks| {
        WgpuBackend::new(
            WgpuConfig {
                outputs: sinks
                    .into_iter()
                    .enumerate()
                    .map(|(index, frames)| ReadbackOutput {
                        id: OutputId::new(index as u64 + 1).unwrap(),
                        extent: extent(),
                        frames,
                    })
                    .collect(),
                ..Default::default()
            },
            Vec::new(),
            device,
            WorkerNotifier::new(|| {}),
            NonZeroUsize::new(2).unwrap(),
        )
    })
}
