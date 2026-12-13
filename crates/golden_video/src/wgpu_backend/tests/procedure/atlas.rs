use super::*;
use crate::plan::{ProcedureRasterMode, ProcedureRasterTile};

fn tile(green: f32) -> ProcedureRasterTile {
    ProcedureRasterTile::new(RasterParameters::new(&[[green, 0., 0., 0.]]).unwrap())
}

fn grid(tiles: &[ProcedureRasterTile], columns: u32, mode: ProcedureRasterMode) -> Option<ProcedureRaster> {
    ProcedureRaster::tiled(
        &[TextureId::new(1).unwrap()],
        tiles,
        columns,
        3,
        [None; crate::procedure::MAX_PROCEDURE_TEXTURES],
        mode,
    )
}

fn atlas(draw: ProcedureRaster) -> Result<CompiledPlan, PlanError> {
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

    let shader = FIXTURE.replace(
        "display[0].x, uniforms[2].x, display[0].y",
        "uniforms[0].x / 8.0, uniforms[2].x, uniforms[0].y / 8.0",
    );
    let owner = invocation(ProcedureProgram::compile_wgsl(&shader).unwrap(), false, 0).without_raster();
    RenderPlan {
        passes: vec![
            pass(1, RenderOperation::Procedure(owner)),
            pass(2, RenderOperation::ProcedureRaster(draw)),
        ],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source: id(2),
        }],
        ..Default::default()
    }
    .compile(&PlanLimits {
        max_passes: 2,
        max_external_textures: 0,
        max_outputs: 1,
        max_dependencies: 8,
        max_texture_dimension: 16,
        max_texture_bytes: 4096,
    })
}

#[test]
fn fullscreen_uses_a_single_read_only_view_and_rejects_deferred_shading() {
    let draw = ProcedureRaster::fullscreen(
        TextureId::new(1).unwrap(),
        RasterParameters::new(&[]).unwrap(),
        [None; crate::procedure::MAX_PROCEDURE_TEXTURES],
    );
    assert!(draw.is_fullscreen());
    assert_eq!(draw.sources().len(), 1);
    assert_eq!(draw.tile_count(), 1);
    assert_eq!(draw.vertices, 3);
    assert!(draw.clone().with_deferred_shading().is_none());
    atlas(draw).unwrap();
}

#[test]
fn depth_atlas_validates_grid_and_each_tile_before_preparation() {
    let depth = ProcedureRasterMode::DepthTriangles;
    let mut tiles = vec![tile(0.5); 4];
    assert!(grid(&[], 1, depth).is_none());
    assert!(grid(&vec![tile(0.5); 33], 4, depth).is_none());
    assert!(grid(&tiles, 0, depth).is_none());
    assert!(grid(&tiles, 2, ProcedureRasterMode::WeightedStrip).is_none());
    assert!(grid(&tiles, 2, ProcedureRasterMode::BlendedStrip).is_none());
    let draw = grid(&tiles, 2, depth).unwrap();
    assert!(draw.clone().with_deferred_shading().is_none());
    assert_eq!(draw.tile_count(), 4);
    assert_eq!(draw.viewport(extent(), 3), [4, 4, 4, 4]);
    atlas(draw).unwrap();
    assert!(matches!(
        atlas(grid(&tiles, 3, depth).unwrap()),
        Err(PlanError::InvalidProcedureView { .. })
    ));
    tiles[3] = ProcedureRasterTile::new(RasterParameters::new(&[[0.; 4]; 2]).unwrap());
    assert!(matches!(
        atlas(grid(&tiles, 2, depth).unwrap()),
        Err(PlanError::InvalidProcedureView { .. })
    ));
}

#[test]
#[ignore = "requires a compute-capable portable adapter"]
fn depth_atlas_uses_local_extents_independent_uniforms_and_one_clear() {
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

    let serial = 1;
    let draw = grid(
        &[tile(0.25), tile(0.5), tile(0.75)],
        2,
        ProcedureRasterMode::DepthTriangles,
    )
    .unwrap()
    .with_clear(LinearColor::from_straight(0., 0., 0., 1.).unwrap());
    let plan = atlas(draw).unwrap();
    let bytes = backend.resource_bytes(&plan).unwrap();
    // Two colors, one D32, one pool, one compute block and three view blocks.
    assert_eq!(bytes, 8 * 8 * 12 + 16 + 4 * 48 + Capture::resource_bytes(extent()));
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

    for (i, pixel) in frame.pixels.chunks_exact(4).enumerate() {
        let quadrant = i % 8 / 4 + 2 * (i / 32);
        let expected = [
            [188u8, 137, 188, 255],
            [188, 188, 188, 255],
            [188, 225, 188, 255],
            [0, 0, 0, 255],
        ][quadrant];
        assert!(
            pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2),
            "pixel {i} {pixel:?} != {expected:?}"
        );
    }
}
