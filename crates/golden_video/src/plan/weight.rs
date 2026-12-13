use std::mem::size_of;

use super::{BlitRegion, ExternalTexture, Layer, PlanOutput, RenderOperation, RenderPass, RenderPlan};

impl RenderPlan {
    /// Counts actual retained vector capacity, not just active graph values.
    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        let mut canvases = std::collections::HashSet::new();
        let mut meshes = std::collections::HashSet::new();
        let mut images = std::collections::HashSet::new();
        #[cfg(all(windows, feature = "d3d11"))]
        let mut shaders = std::collections::HashSet::new();
        #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
        let mut procedures = std::collections::HashSet::new();
        #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
        let mut computes = std::collections::HashSet::new();
        let mut bytes = size_of::<Self>()
            .checked_add(
                self.external_textures
                    .capacity()
                    .checked_mul(size_of::<ExternalTexture>())?,
            )?
            .checked_add(self.passes.capacity().checked_mul(size_of::<RenderPass>())?)?
            .checked_add(self.outputs.capacity().checked_mul(size_of::<PlanOutput>())?)?;
        for pass in &self.passes {
            for image in pass.operation.canvas_images() {
                if images.insert(std::sync::Arc::as_ptr(image) as usize) {
                    bytes = bytes
                        .checked_add(image.retained_bytes())?
                        .checked_add(2 * size_of::<usize>())?;
                }
            }
            match &pass.operation {
                #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
                RenderOperation::Procedure(procedure) => {
                    bytes = bytes.checked_add(procedure.parameter_bytes())?;
                    if procedures.insert(procedure.program_identity()) {
                        bytes = bytes.checked_add(procedure.retained_bytes())?;
                    }
                }
                #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
                RenderOperation::ProcedureView { parameters, .. } => {
                    bytes = bytes.checked_add(parameters.retained_bytes())?;
                }
                #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
                RenderOperation::ProcedureRaster(draw) => {
                    bytes = bytes.checked_add(draw.retained_bytes())?;
                }
                #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
                RenderOperation::Compute(invocation) => {
                    bytes = bytes.checked_add(invocation.metadata_bytes()?)?;
                    if computes.insert(invocation.program_identity()) {
                        bytes = bytes.checked_add(invocation.program_metadata_bytes()?)?;
                    }
                }
                #[cfg(all(windows, feature = "d3d11"))]
                RenderOperation::Shader { program: shader, .. } => {
                    if shaders.insert(shader.bytecode().as_ptr()) {
                        bytes = bytes.checked_add(shader.retained_bytes())?;
                    }
                }
                RenderOperation::Composite { layers } => {
                    bytes = bytes.checked_add(layers.capacity().checked_mul(size_of::<Layer>())?)?;
                    for layer in layers {
                        if let Some(mesh) = layer.mapping.as_ref().and_then(super::ProjectiveMapping::mesh)
                            && meshes.insert(mesh.storage_identity())
                        {
                            bytes = bytes
                                .checked_add(mesh.byte_len() as usize)?
                                .checked_add(2 * size_of::<usize>())?;
                        }
                        if let super::LayerSource::Pattern(super::Pattern::Canvas(canvas)) = &layer.source
                            && canvases.insert(canvas.storage_identity())
                        {
                            bytes = bytes.checked_add(canvas.retained_bytes())?;
                        }
                    }
                }
                RenderOperation::Regions { regions, visibility } => {
                    bytes = bytes.checked_add(regions.capacity().checked_mul(size_of::<BlitRegion>())?)?;
                    for region in regions {
                        if let Some(placement) = &region.placement {
                            bytes = bytes.checked_add(placement.retained_heap_bytes())?;
                        }
                        if let Some(visibility) = &region.visibility {
                            bytes = bytes.checked_add(visibility.retained_heap_bytes())?;
                        }
                    }
                    if let Some(visibility) = visibility {
                        bytes = bytes.checked_add(visibility.retained_heap_bytes())?;
                    }
                }
                _ => {}
            }
        }
        for texture in &self.external_textures {
            if let Some(source) = &texture.source {
                bytes = bytes.checked_add(source.retained_bytes())?;
            }
        }
        Some(bytes)
    }
}
