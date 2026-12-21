use golden_extensions::{
    ActiveExtension, ContentDigest, ExecutionClass, GrantSet, LocalId, PackageArtifact, PackageSelection,
    Participation, PermissionKind, canonical_bytes,
};
use golden_io::RevisionGuard;
use serde::Deserialize;
use thiserror::Error;

use super::{VideoBindings, VideoContribution, VideoProgram, VideoResolution};
use crate::{
    Extent2D, TextureDescriptor, TextureId,
    compute::{ComputeError, ComputeInvocation, ComputeProgram},
};
use std::{collections::HashMap, sync::Mutex};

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
    resolution: Option<VideoResolution>,
    bindings: Option<VideoBindings>,
    budget: u64,
    instances: Mutex<HashMap<Extent2D, ComputeInvocation>>,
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
        let program = VideoProgram::read(artifact, binding.data.as_ref())?;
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
        let budget = budget_bytes.min(MAX_PROGRAM_BYTES);
        let compute = ComputeProgram::compile(source, program.compute, budget)?;
        compute.check_extension_flow(program.output, program.texture_input, &program.previous_tick)?;
        let base = ComputeInvocation::new(compute, program.output)?.on_primary_ticks();
        if let Some(slot) = program.texture_input
            && base.texture_input_descriptor(slot).is_none()
        {
            return Err(invalid("Video texture input requires a renderable color format"));
        }
        if let Some(resolution) = &program.resolution {
            base.at_extent(Extent2D::new(1, 1).unwrap(), resolution, program.texture_input, budget)?;
        }
        Ok(Self {
            selection: PackageSelection::from(artifact),
            digest,
            base,
            texture_input: program.texture_input,
            resolution: program.resolution,
            bindings: program.bindings,
            budget,
            instances: Mutex::default(),
        })
    }

    /// Content identity of the checked descriptor and WGSL bytes.
    pub fn digest(&self) -> ContentDigest {
        self.digest
    }

    /// The input projections declared by the package.
    pub fn bindings(&self) -> Option<&VideoBindings> {
        self.bindings.as_ref()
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

    /// Descriptor of the input texture at the host extent, or at the legacy fixed extent.
    pub fn texture_input_descriptor_at_extent(&self, extent: Extent2D) -> Option<TextureDescriptor> {
        let mut descriptor = self.texture_input_descriptor()?;
        if self.resolution.is_some() {
            descriptor.extent = extent;
        }
        Some(descriptor)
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
        self.bind_at_extent(owner, guard, self.output_descriptor().extent, input, uniforms)
    }

    /// Bind an invocation at the host extent, reusing compiled passes and live program identity.
    pub fn bind_at_extent(
        &self,
        owner: &ActiveExtension,
        guard: RevisionGuard,
        extent: Extent2D,
        input: Option<TextureId>,
        uniforms: &[(usize, &[u8])],
    ) -> Result<ComputeInvocation, VideoProgramError> {
        if owner.selection != self.selection || !guard.is_current() {
            return Err(VideoProgramError::StaleOwner);
        }
        let mut invocation = if let Some(resolution) = &self.resolution {
            let mut instances = self.instances.lock().map_err(|_| VideoProgramError::StaleOwner)?;
            instances.retain(|key, invocation| *key == extent || invocation.program_is_shared());
            match instances.entry(extent) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.get().clone(),
                std::collections::hash_map::Entry::Vacant(entry) => entry
                    .insert(
                        self.base
                            .at_extent(extent, resolution, self.texture_input, self.budget)?,
                    )
                    .clone(),
            }
        } else {
            self.base.clone()
        };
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
            if self
                .resolution
                .as_ref()
                .is_some_and(|resolution| resolution.uniform == slot)
            {
                return Err(VideoProgramError::Declaration(
                    "The extent uniform is managed by the host".into(),
                ));
            }
            invocation.set_uniform(slot, bytes)?;
        }
        invocation.set_owner(owner.generation, guard);
        Ok(invocation)
    }
}

impl VideoContribution {
    pub(super) fn read_program<T: serde::de::DeserializeOwned>(
        artifact: &PackageArtifact,
        data: Option<&serde_json::Value>,
    ) -> Result<T, VideoProgramError> {
        let invalid = |message: &str| VideoProgramError::Declaration(message.into());
        let binding = data.ok_or_else(|| invalid("Missing video contribution data"))?;
        let binding = VideoContribution::deserialize(binding)
            .map_err(|error| invalid(&format!("Invalid video contribution: {error}")))?;
        if !binding.program.as_str().ends_with(".json") {
            return Err(invalid("Video program requires a declared JSON file"));
        }
        artifact
            .json_file(&binding.program, MAX_DECLARATION_BYTES)
            .map_err(|error| invalid(&format!("{}: {}", error.details.path, error.message)))
    }
}

impl VideoProgram {
    /// Reads the declared program and checks the relationship between its bindings and resource layout.
    pub fn read(artifact: &PackageArtifact, data: Option<&serde_json::Value>) -> Result<Self, VideoProgramError> {
        let program: Self = VideoContribution::read_program(artifact, data)?;
        if let Some(bindings) = &program.bindings {
            bindings.validate(&program).map_err(VideoProgramError::Declaration)?;
        }
        Ok(program)
    }
}
