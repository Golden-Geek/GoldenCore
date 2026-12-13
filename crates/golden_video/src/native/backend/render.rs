//! Execute demanded passes, retaining unchanged targets without changing presentation cadence.
use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext;

use crate::LinearColor;
use crate::plan::{BlendMode, CompiledPlan, RasterPhase, RasterPurpose, RenderOperation, ShaderTexture};

use super::D3d11Resources;
use super::presentation::Presentation;
use crate::native::pipeline::{Backdrop, Pipeline, ProcedureFrame, ProcedureView};
use crate::native::timing::{GpuStage, GpuWork, PassQueries};

fn first_stage(operation: &RenderOperation) -> GpuStage {
    match operation {
        RenderOperation::Clear(_) | RenderOperation::Retain => GpuStage::Clear,
        RenderOperation::Compute(_) => GpuStage::Compute,
        RenderOperation::Procedure(_) => GpuStage::Procedure,
        RenderOperation::ProcedureView { .. } => GpuStage::Raster(Default::default()),
        RenderOperation::ProcedureRaster(draw) => GpuStage::Raster(draw.purpose),
        RenderOperation::Shader { .. } => GpuStage::Shader,
        RenderOperation::Sample { .. } => GpuStage::Sample,
        RenderOperation::Composite { .. } => GpuStage::Composite,
        RenderOperation::Regions { .. } => GpuStage::Regions,
    }
}

#[derive(Default)]
pub(super) struct Work {
    pub rendered: u64,
    pub reused: u64,
}

pub(super) fn execute(
    resources: &D3d11Resources,
    plan: &CompiledPlan,
    frame: ProcedureFrame,
    context: &ID3D11DeviceContext,
    pipeline: &Pipeline,
    presentation: &Presentation,
    raster_origin: golden_time::MonotonicTime,
    passes: Option<&PassQueries>,
    primary: bool,
) -> Work {
    let ProcedureFrame { token, time, .. } = frame;
    let mut cache = resources.render_cache.borrow_mut();
    let mut work = Work::default();
    for (index, history) in resources.history.values() {
        if presentation.pass(*index) {
            history.begin(context, time.monotonic());
        }
    }
    for (index, pass) in plan.passes().iter().enumerate() {
        if !presentation.pass(index) {
            continue;
        }
        let output = &resources.textures[&pass.output];
        let written = |source| resources.textures[&source].last_write.get();
        if matches!(pass.operation, RenderOperation::Retain) && output.last_write.get().is_some() {
            work.reused += 1;
            continue;
        }
        if !cache.raster_due(index, output.last_write.get(), time, raster_origin)
            || !cache.needs_render(index, output.last_write.get(), written)
        {
            work.reused += 1;
            continue;
        }
        let span = |stage| GpuWork::Render {
            pass: pass.id,
            target: pass.output,
            width: pass.descriptor.extent.width(),
            height: pass.descriptor.extent.height(),
            stage,
        };
        let mut current = passes.and_then(|p| p.span(context, span(first_stage(&pass.operation))));
        match &pass.operation {
            RenderOperation::Clear(color) => pipeline.clear(context, output, *color),
            RenderOperation::Compute(invocation) => {
                let mut compute = resources.computes[&pass.id].compute.borrow_mut();
                // SAFETY: this worker owns the device context and draws unbind their textures.
                let input = invocation
                    .texture_input()
                    .map(|(_, id)| &resources.textures[&id].texture);
                let progress = unsafe { compute.record_invocation(context, invocation, time, primary, input) };
                if progress == crate::compute::ComputeProgress::Held {
                    work.reused += 1;
                    continue;
                }
            }
            RenderOperation::Procedure(procedure) => {
                pipeline.draw_procedure(
                    context,
                    output,
                    &resources.procedures[&pass.output],
                    frame,
                    None,
                    &procedure
                        .compute_textures()
                        .map(|id| id.map(|id| resources.textures[&id].srv.clone())),
                );
            }
            RenderOperation::ProcedureView { source, parameters } => {
                pipeline.draw_procedure(
                    context,
                    output,
                    &resources.procedures[source],
                    frame,
                    Some(ProcedureView {
                        target: pass.output,
                        parameters,
                        batch: None,
                        viewport: None,
                        phase: RasterPhase::Direct,
                        frame_parameters: None,
                    }),
                    &[const { None }; crate::procedure::MAX_PROCEDURE_TEXTURES],
                );
            }
            RenderOperation::ProcedureRaster(draw) => {
                let depth = draw
                    .mode
                    .uses_depth()
                    .then(|| resources.procedure_depth[&pass.id].as_ref());
                if let Some(depth) = depth {
                    depth.clear(context);
                }
                pipeline.clear(context, output, draw.clear);
                let inputs = draw.textures.map(|id| id.map(|id| resources.textures[&id].srv.clone()));
                for phase in std::iter::once(draw.first_phase())
                    .chain(draw.deferred.then_some(RasterPhase::Lighting))
                    .chain(draw.mode.weighted().then_some(RasterPhase::Transparent))
                {
                    if let Some(queries) = passes {
                        let stage = match phase {
                            RasterPhase::Lighting => Some(GpuStage::Lighting),
                            RasterPhase::Transparent => Some(GpuStage::Transparency),
                            _ => None,
                        };
                        if let Some(stage) = stage {
                            drop(current.take());
                            current = queries.span(context, span(stage));
                        }
                    }
                    for (tile_index, tile) in draw.tiles.iter().enumerate() {
                        let viewport = draw.viewport(pass.descriptor.extent, tile_index);
                        let sources = if phase == RasterPhase::Lighting {
                            &draw.sources[..1]
                        } else {
                            &draw.sources
                        };
                        for source in sources {
                            pipeline.draw_procedure(
                                context,
                                output,
                                &resources.procedures[source],
                                frame,
                                Some(ProcedureView {
                                    target: pass.output,
                                    parameters: &tile.parameters,
                                    batch: Some((draw, depth)),
                                    viewport: Some(viewport),
                                    phase,
                                    frame_parameters: tile.frame.as_deref(),
                                }),
                                &inputs,
                            );
                        }
                    }
                    // Measure the exact camera uniforms before deferred lighting or
                    // another view can overwrite b0. Each pool owns distinct storage.
                    if let Some(queries) = passes
                        && phase == draw.first_phase()
                        && !draw.fullscreen
                        && draw.tiles.len() == 1
                        && matches!(draw.purpose, RasterPurpose::Geometry | RasterPurpose::Sprites)
                    {
                        for source in draw.sources.iter() {
                            let (prepared, procedure) = &resources.procedures[source];
                            if prepared.has_counters() {
                                drop(current.take());
                                prepared.count(context, queries, span(GpuStage::Counters(*source)), procedure);
                            }
                        }
                    }
                }
                if let Some(depth) = depth {
                    depth.resolve(context, pipeline, output);
                }
            }
            RenderOperation::Shader {
                inputs,
                index,
                show_position,
                ..
            } => pipeline.draw_shader(
                context,
                output,
                &resources.shaders[&pass.id],
                inputs.map(|source| {
                    source.map(|source| match source {
                        ShaderTexture::Current(id) => resources.textures[&id].as_ref(),
                        ShaderTexture::PreviousFrame(id) => resources.history[&id].1.previous.as_ref(),
                    })
                }),
                *index,
                time,
                *show_position,
            ),
            RenderOperation::Retain => pipeline.clear(context, output, LinearColor::TRANSPARENT),
            RenderOperation::Sample { source, filter } => {
                pipeline.draw(
                    context,
                    &resources.textures[source],
                    None,
                    output.as_ref().into(),
                    1.0,
                    BlendMode::Normal,
                    *filter,
                );
            }
            RenderOperation::Composite { layers } => {
                if layers.is_empty() {
                    pipeline.clear(context, output, LinearColor::TRANSPARENT);
                }
                let scratch = resources.scratch.get(&pass.id);
                for (index, layer) in layers.iter().enumerate() {
                    let layer = layer.evaluated(time);
                    let (target, backdrop) = match scratch {
                        Some(scratch) => {
                            let (target, previous) = if (layers.len() - index) % 2 == 1 {
                                (output, scratch)
                            } else {
                                (scratch, output)
                            };
                            let backdrop = if index == 0 {
                                Backdrop::Empty
                            } else {
                                Backdrop::Separate(previous)
                            };
                            (target, backdrop)
                        }
                        // The first draw covers the entire target and initializes its pixels.
                        None if index == 0 => (output, Backdrop::Empty),
                        None => (output, Backdrop::Target),
                    };
                    let mesh = resources.warp_meshes.get(&(pass.id, index));
                    if mesh.is_some() {
                        match backdrop {
                            Backdrop::Empty => pipeline.clear(context, target, LinearColor::TRANSPARENT),
                            Backdrop::Separate(previous) => {
                                // SAFETY: same-device, same-size textures are unbound after each draw.
                                unsafe { context.CopyResource(&target.texture, &previous.texture) };
                            }
                            Backdrop::Target => {}
                        }
                    }
                    pipeline.draw_layer_prepared(
                        context,
                        match &layer.source {
                            crate::plan::LayerSource::Pattern(crate::plan::Pattern::Canvas(canvas)) => {
                                canvas.image().map(|image| {
                                    resources.canvas_images[&(std::sync::Arc::as_ptr(image) as usize)].as_ref()
                                })
                            }
                            source => source.texture().map(|id| resources.textures[&id].as_ref()),
                        },
                        backdrop,
                        target.as_ref().into(),
                        &layer,
                        mesh,
                    );
                }
            }
            RenderOperation::Regions { regions, visibility } => {
                // These live placements/visibility fences are frame-dependent, including
                // presentation-only work. Always reconstruct them to clear stale pixels.
                pipeline.clear(context, output, LinearColor::TRANSPARENT);
                if visibility.as_ref().is_none_or(|guard| guard.is_current()) {
                    for region in regions {
                        if region.visibility.as_ref().is_none_or(|guard| guard.is_current()) {
                            let region = region.for_frame(token);
                            if let Some(placement) = &region.placement
                                && placement.tile_capacity() > 0
                            {
                                let mut repeated = region.clone();
                                for tile in placement.sample(token).tiles.iter() {
                                    let Some(tile) = tile.fitted(
                                        placement.tile_fit(),
                                        resources.textures[&region.source].descriptor.extent,
                                        output.descriptor.extent,
                                    ) else {
                                        continue;
                                    };
                                    repeated.destination = tile.destination;
                                    repeated.source_rect = tile.source_rect;
                                    pipeline.draw_region(
                                        context,
                                        &resources.textures[&region.source],
                                        output,
                                        &repeated,
                                    );
                                }
                            } else {
                                pipeline.draw_region(context, &resources.textures[&region.source], output, &region);
                            }
                            if let Some(placement) = &region.placement {
                                pipeline.draw_overlays(context, output, &placement.sample(token));
                            }
                        }
                    }
                }
            }
        }
        drop(current);
        // Same-context ordering protects these queued writes and all subsequent reads;
        // ordinary submission completion still retains the resources and input leases.
        output.last_write.set(Some(token));
        if let Some((_, history)) = resources.history.get(&pass.output) {
            history.written();
        }
        cache.rendered(index, token, written);
        work.rendered += 1;
    }
    work
}
