use golden_extensions::{
    ActiveExtension, ExecutionClass, GrantSet, LocalId, PackageArtifact, PackageSelection, Participation,
    PermissionKind,
};
use golden_io::RevisionGuard;
use std::sync::Arc;

use super::{TriangleProgram, VideoContribution, VideoProgramError};
use crate::{
    TextureId,
    plan::{ProcedureRaster, RasterParameters},
    procedure::{MAX_PROCEDURE_PARAMETERS, MAX_PROCEDURE_TEXTURES, Procedure, ProcedureLayout, ProcedureProgram},
};

/// A checked geometry producer. The shader and record layout belong to the approved package.
pub struct PreparedTriangleProgram {
    selection: PackageSelection,
    definition: TriangleProgram,
    shader: ProcedureProgram,
}

fn invalid(message: impl Into<String>) -> VideoProgramError {
    VideoProgramError::Declaration(message.into())
}

impl TriangleProgram {
    /// Read and validate layout limits before the host resolves its input bindings.
    pub fn read(artifact: &PackageArtifact, data: Option<&serde_json::Value>) -> Result<Self, VideoProgramError> {
        let program: Self = VideoContribution::read_program(artifact, data)?;
        // The owner never draws. Only the depth-tested view uses the full per-instance vertex count.
        if ProcedureLayout::new(program.capacity, program.stride, 3).is_none()
            || !(3..=1536).contains(&program.vertices)
            || !program.vertices.is_multiple_of(3)
            || u64::from(program.capacity) * u64::from(program.vertices) > 12 * 1024 * 1024
            || program.parameters as usize > MAX_PROCEDURE_PARAMETERS
            || program.inputs as usize > MAX_PROCEDURE_TEXTURES
            || program.raster_inputs.unwrap_or_default() as usize >= MAX_PROCEDURE_TEXTURES
        {
            return Err(invalid("Invalid or excessive triangle program layout"));
        }
        Ok(program)
    }
}

impl PreparedTriangleProgram {
    /// Check the exact archive grant, declared resource budget, stage ABI and portable shader.
    /// No native objects are published until render-plan admission.
    pub fn prepare(
        artifact: &PackageArtifact,
        contribution: &LocalId,
        grants: &GrantSet,
        budget_bytes: u64,
    ) -> Result<Self, VideoProgramError> {
        let binding = artifact
            .manifest()
            .contributes
            .iter()
            .find(|entry| {
                entry.id == *contribution
                    && entry.contract.as_str() == "golden.video.triangles"
                    && entry.major.get() == 1
                    && entry.kind == Participation::Contribute
                    && entry.execution_class() == Some(ExecutionClass::Video)
                    && entry.handler.is_none()
                    && entry.variant.is_none()
            })
            .ok_or_else(|| invalid("Expected a triangle program contribution"))?;
        let [permission] = binding.permissions.as_slice() else {
            return Err(invalid("Expected one GPU triangles permission"));
        };
        if permission.kind != PermissionKind::Gpu || permission.scope.as_str() != "triangles" {
            return Err(invalid("Expected the GPU triangles permission"));
        }
        if !grants.allows(artifact, permission) {
            return Err(VideoProgramError::Permission(permission.scope.clone()));
        }
        let definition = TriangleProgram::read(artifact, binding.data.as_ref())?;
        let bytes =
            u64::from(definition.capacity) * u64::from(definition.stride) + 16 * (2 + u64::from(definition.parameters));
        if bytes > budget_bytes {
            return Err(invalid("Triangle storage and uniforms exceed the host program budget"));
        }
        let source = artifact
            .file(definition.shader.as_str())
            .filter(|_| definition.shader.as_str().ends_with(".wgsl"))
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| invalid("Triangle program requires a declared UTF-8 WGSL file"))?;
        let shader = ProcedureProgram::compile_checked(source, |module, stride, parameters, inputs, raster| {
            let image_mask = ((1u32 << definition.raster_inputs.unwrap_or_default()) - 1) << 1;
            if stride != definition.stride
                || parameters != definition.parameters as usize
                || u32::from(inputs) != (1u32 << definition.inputs) - 1
                || u32::from(raster) != (image_mask | u32::from(definition.resolve.unwrap_or_default()))
            {
                return Err("Triangle shader bindings must match its declared layout".into());
            }
            validate_stages(module)
        })
        .map_err(invalid)?;
        Ok(Self {
            selection: artifact.into(),
            definition,
            shader,
        })
    }

    /// The admitted geometry limits and input requirements.
    pub fn definition(&self) -> &TriangleProgram {
        &self.definition
    }

    /// Create a compute-only owner for the active instances. Texture IDs refer to earlier
    /// producers in this plan. The consumer supplies exactly the declared number of inputs.
    pub fn bind(
        &self,
        owner: &ActiveExtension,
        guard: RevisionGuard,
        instances: u32,
        parameters: Arc<[[f32; 4]]>,
        inputs: &[TextureId],
    ) -> Result<Procedure, VideoProgramError> {
        if owner.selection != self.selection || !guard.is_current() {
            return Err(VideoProgramError::StaleOwner);
        }
        if instances > self.definition.capacity || inputs.len() != self.definition.inputs as usize {
            return Err(invalid(
                "Triangle instance count or texture binding count exceeds the declaration",
            ));
        }
        let layout = ProcedureLayout::new(instances, self.definition.stride, 3)
            .ok_or_else(|| invalid("A triangle draw needs at least one active instance"))?;
        let mut invocation = Procedure::with_parameter_block(self.shader.clone(), layout, parameters)
            .ok_or_else(|| invalid("Triangle uniforms must be finite and match the shader"))?
            .with_compute_textures(std::array::from_fn(|i| inputs.get(i).copied()))
            .without_raster();
        invocation.owner = Some(crate::procedure::PackageOwner {
            generation: owner.generation,
            guard,
            vertices: self.definition.vertices,
            resolve: self.definition.resolve.unwrap_or_default(),
            raster_inputs: self.definition.raster_inputs.unwrap_or_default() as usize,
        });
        Ok(invocation)
    }

    /// Draw a depth-tested view from the given owner pass. A view can override leading
    /// uniforms for its camera or pass selector without recomputing the shared geometry.
    pub fn view(&self, source: TextureId, prefix: RasterParameters) -> Result<ProcedureRaster, VideoProgramError> {
        self.view_with_inputs(source, prefix, &[])
    }

    /// Draw a view with the declared linear premultiplied images from this render plan.
    pub fn view_with_inputs(
        &self,
        source: TextureId,
        prefix: RasterParameters,
        inputs: &[TextureId],
    ) -> Result<ProcedureRaster, VideoProgramError> {
        if prefix.len() > self.definition.parameters as usize {
            return Err(invalid("Triangle view overrides exceed the parameter block"));
        }
        ProcedureRaster::new(
            &[source],
            prefix,
            self.definition.vertices,
            self.raster_textures(None, inputs)?,
        )
        .ok_or_else(|| invalid("Invalid triangle view"))
    }

    /// Run the package's fullscreen pixel stage with its earlier raster target in slot zero.
    pub fn resolve(
        &self,
        source: TextureId,
        surface: TextureId,
        prefix: RasterParameters,
    ) -> Result<ProcedureRaster, VideoProgramError> {
        self.resolve_with_inputs(source, surface, prefix, &[])
    }

    /// Resolve a view with the same image bindings as its earlier raster target.
    pub fn resolve_with_inputs(
        &self,
        source: TextureId,
        surface: TextureId,
        prefix: RasterParameters,
        inputs: &[TextureId],
    ) -> Result<ProcedureRaster, VideoProgramError> {
        if !self.definition.resolve.unwrap_or_default() || prefix.len() > self.definition.parameters as usize {
            return Err(invalid("Invalid triangle resolve"));
        }
        Ok(ProcedureRaster::fullscreen(
            source,
            prefix,
            self.raster_textures(Some(surface), inputs)?,
        ))
    }

    fn raster_textures(
        &self,
        surface: Option<TextureId>,
        inputs: &[TextureId],
    ) -> Result<[Option<TextureId>; MAX_PROCEDURE_TEXTURES], VideoProgramError> {
        if inputs.len() != self.definition.raster_inputs.unwrap_or_default() as usize {
            return Err(invalid(
                "Triangle raster texture binding count must match the declaration",
            ));
        }
        let mut textures = [None; MAX_PROCEDURE_TEXTURES];
        textures[0] = surface;
        for (slot, &id) in textures[1..].iter_mut().zip(inputs) {
            *slot = Some(id);
        }
        Ok(textures)
    }
}

// Use the validated IR so nested control flow and helpers get the same restrictions.
fn validate_stages(module: &naga::Module) -> Result<(), String> {
    use naga::{Binding, Scalar, ShaderStage, Statement, TypeInner, VectorSize};
    fn has_loop(block: &naga::Block) -> bool {
        block.iter().any(|statement| match statement {
            Statement::Loop { .. } => true,
            Statement::Block(body) => has_loop(body),
            Statement::If { accept, reject, .. } => has_loop(accept) || has_loop(reject),
            Statement::Switch { cases, .. } => cases.iter().any(|case| has_loop(&case.body)),
            _ => false,
        })
    }
    if module.functions.iter().any(|(_, f)| has_loop(&f.body))
        || module.entry_points.iter().any(|entry| has_loop(&entry.function.body))
    {
        return Err("Package triangle shaders must use loop-free stages and helpers".into());
    }
    for entry in &module.entry_points {
        if entry.stage == ShaderStage::Fragment
            && !entry.function.result.as_ref().is_some_and(|result| {
                matches!(result.binding, Some(Binding::Location { location: 0, .. }))
                    && matches!(
                        module.types[result.ty].inner,
                        TypeInner::Vector {
                            size: VectorSize::Quad,
                            scalar: Scalar::F32
                        }
                    )
            })
        {
            return Err("Triangle pixel must return @location(0) vec4f".into());
        }
        if entry.stage == ShaderStage::Vertex
            && entry.function.arguments.iter().any(|arg| {
                !matches!(
                    arg.binding,
                    Some(Binding::BuiltIn(
                        naga::BuiltIn::VertexIndex | naga::BuiltIn::InstanceIndex
                    ))
                )
            })
        {
            return Err("Triangle vertex inputs must be vertex_index or instance_index".into());
        }
    }
    Ok(())
}
