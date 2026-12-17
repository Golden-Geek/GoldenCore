use golden_extensions::{
    ActiveExtension, ContentDigest, ExecutionClass, GrantSet, LocalId, PackageArtifact, PackageSelection,
    Participation, PermissionKind, canonical_bytes,
};
use golden_io::RevisionGuard;
use thiserror::Error;

use super::{VideoContribution, VideoProgram};
use crate::{
    TextureDescriptor, TextureId,
    compute::{ComputeError, ComputeInvocation, ComputeProgram},
};

const MAX_DECLARATION_BYTES: usize = 64 * 1024;
const MAX_PROGRAM_BYTES: u64 = 128 * 1024 * 1024;

/// A checked declaration or preparation failure.
#[derive(Debug, Error)]
pub enum VideoProgramError {
    /// The archive or declaration does not describe the supported program ABI.
    #[error("{0}")]
    Declaration(String),
    /// Local GPU approval is missing for the exact archive and scoped operation.
    #[error("the selected package revision lacks local GPU approval for {0}")]
    Permission(LocalId),
    /// The supplied live owner cannot publish this artifact's prepared program.
    #[error("the video program's package generation is unavailable")]
    StaleOwner,
    /// The program failed shader, resource or pass admission.
    #[error(transparent)]
    Compute(#[from] ComputeError),
}

/// Immutable checked program. Native resources are created by the selected render backend.
pub struct PreparedVideoProgram {
    selection: PackageSelection,
    digest: ContentDigest,
    base: ComputeInvocation,
    texture_input: Option<usize>,
}

impl PreparedVideoProgram {
    /// Validates one approved package contribution on the preparation path.
    /// The resource budget is per program. The render backend separately admits all live,
    /// candidate and completion-retained generations against its device budget.
    pub fn prepare(
        artifact: &PackageArtifact,
        contribution: &LocalId,
        grants: &GrantSet,
        budget_bytes: u64,
    ) -> Result<Self, VideoProgramError> {
        let invalid = |message: &str| VideoProgramError::Declaration(message.into());
        let binding = artifact
            .manifest()
            .contributes
            .iter()
            .find(|entry| {
                entry.id == *contribution
                    && entry.kind == Participation::Contribute
                    && entry.execution_class() == Some(ExecutionClass::Video)
                    && entry.handler.is_none()
                    && entry.variant.is_none()
            })
            .ok_or_else(|| invalid("Expected a portable video contribution"))?;
        let mut permissions = binding
            .permissions
            .iter()
            .filter(|right| right.kind == PermissionKind::Gpu);
        let Some(permission) = permissions.next().filter(|_| permissions.next().is_none()) else {
            return Err(invalid("The video program requires exactly one scoped GPU approval"));
        };
        if !grants.allows(artifact, permission) {
            return Err(VideoProgramError::Permission(permission.scope.clone()));
        }
        let binding: VideoContribution = serde_json::from_value(
            binding
                .data
                .clone()
                .ok_or_else(|| invalid("Missing video contribution data"))?,
        )
        .map_err(|error| invalid(&format!("Invalid video contribution: {error}")))?;
        if !binding.program.as_str().ends_with(".json") {
            return Err(invalid("Video program requires a declared JSON file"));
        }
        let program: VideoProgram = artifact
            .json_file(&binding.program, MAX_DECLARATION_BYTES)
            .map_err(|error| invalid(&format!("{}: {}", error.details.path, error.message)))?;
        let source = artifact
            .file(program.shader.as_str())
            .filter(|_| program.shader.as_str().ends_with(".wgsl"))
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| invalid("Video program requires a declared UTF-8 WGSL file"))?;
        let value = serde_json::to_value(&program).expect("serializable video declarations");
        let descriptor_hash = ContentDigest::hash(&canonical_bytes(&value).map_err(|error| invalid(&error.message))?);
        let shader_hash = ContentDigest::hash(source.as_bytes());
        let mut digest = [0; 64];
        digest[..32].copy_from_slice(descriptor_hash.as_bytes());
        digest[32..].copy_from_slice(shader_hash.as_bytes());
        let digest = ContentDigest::hash(&digest);
        let compute = ComputeProgram::compile(source, program.compute, budget_bytes.min(MAX_PROGRAM_BYTES))?;
        compute.check_extension_flow(program.output, program.texture_input, &program.previous_tick)?;
        let base = ComputeInvocation::new(compute, program.output)?.on_primary_ticks();
        if let Some(slot) = program.texture_input
            && base.texture_input_descriptor(slot).is_none()
        {
            return Err(invalid("Video texture input requires a renderable color format"));
        }
        Ok(Self {
            selection: PackageSelection::from(artifact),
            digest,
            base,
            texture_input: program.texture_input,
        })
    }

    /// Content identity of the checked descriptor and WGSL bytes.
    pub fn digest(&self) -> ContentDigest {
        self.digest
    }

    /// Exact format and extent offered to downstream render-plan consumers.
    pub fn output_descriptor(&self) -> TextureDescriptor {
        self.base.output_descriptor()
    }

    /// Exact format and extent of the optional texture copied from an upstream pass.
    pub fn texture_input_descriptor(&self) -> Option<TextureDescriptor> {
        self.texture_input
            .and_then(|slot| self.base.texture_input_descriptor(slot))
    }

    /// Binds a prepared program to the host's currently admitted package generation.
    /// Keep a stable render-pass ID for this source instance across parameter changes.
    pub fn bind(
        &self,
        owner: &ActiveExtension,
        guard: RevisionGuard,
        input: Option<TextureId>,
        uniforms: &[(usize, &[u8])],
    ) -> Result<ComputeInvocation, VideoProgramError> {
        if owner.selection != self.selection || !guard.is_current() {
            return Err(VideoProgramError::StaleOwner);
        }
        let mut invocation = self.base.clone();
        match (self.texture_input, input) {
            (Some(slot), Some(texture)) => invocation.set_texture_input(slot, texture)?,
            (None, None) => {}
            _ => {
                return Err(VideoProgramError::Declaration(
                    "Video texture input must match the declared slot".into(),
                ));
            }
        }
        for &(slot, bytes) in uniforms {
            invocation.set_uniform(slot, bytes)?;
        }
        invocation.set_owner(owner.generation, guard);
        Ok(invocation)
    }
}
