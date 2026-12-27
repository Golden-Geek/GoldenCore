use std::ffi::CString;
use std::fmt;
use std::sync::Arc;

use naga::{AddressSpace, Binding, BuiltIn, ResourceBinding, ShaderStage, TypeInner, back::hlsl, front::glsl, valid};
use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob};
use windows::core::{PCSTR, s};

use super::{
    CompileError, FragmentFormat, FragmentUniform, MAX_SOURCE_BYTES, TEXTURE_BINDINGS, TEXTURE_INPUTS, UniformValue,
    adapter,
};

const MAX_BYTECODE_BYTES: usize = 256 * 1024;
const FRAME_BINDING: ResourceBinding = ResourceBinding { group: 0, binding: 0 };
const UNIFORM_BINDING: ResourceBinding = ResourceBinding {
    group: 0,
    binding: super::uniforms::BUFFER_BINDING,
};

/// A validated device-independent fragment program. Cloning shares its bytecode.
#[derive(Clone)]
pub struct FragmentProgram {
    bytecode: Arc<[u8]>,
    vertex: Option<Arc<[u8]>>,
    sampled_bindings: [bool; TEXTURE_BINDINGS],
    effect: uuid::Uuid,
    buffers: adapter::ShaderToyBuffers,
    uniforms: Arc<[FragmentUniform]>,
    values: Arc<[[u32; 4]]>,
}

impl fmt::Debug for FragmentProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FragmentProgram")
            .field("bytecode_bytes", &self.bytecode.len())
            .field("sampled_bindings", &self.sampled_bindings)
            .finish()
    }
}

impl FragmentProgram {
    /// Compile a GLSL 450 fragment body away from the render and engine threads.
    ///
    /// Define `void main()` and write straight linear RGBA to the supplied `fragColor`.
    /// `iResolution` supplies (width, height, 1) and `iTime` is show time in seconds.
    /// `gl_FragCoord` and sampled media coordinates follow the upper-left origin.
    pub fn compile_glsl(source: &str) -> Result<Self, CompileError> {
        Self::compile(FragmentFormat::Glsl, source)
    }

    /// Compile a standalone draw. Use [super::FragmentEffect] for a multi-pass source.
    pub fn compile(format: FragmentFormat, source: &str) -> Result<Self, CompileError> {
        if source.trim().is_empty() || source.len() > MAX_SOURCE_BYTES {
            return Err(CompileError::Size);
        }
        let adapted = adapter::fragment_source(format, source)?;
        if adapted.stages.len() != 1 || adapted.stages[0].inputs[TEXTURE_INPUTS..].iter().any(Option::is_some) {
            return Err(CompileError::Invalid(
                "Use a FragmentEffect for a multi-pass or feedback shader".into(),
            ));
        }
        Self::compile_source(
            &adapted.glsl,
            adapted.vertex.as_deref(),
            uuid::Uuid::new_v4(),
            Default::default(),
            adapted.uniforms,
        )
    }

    pub(super) fn compile_source(
        glsl: &str,
        vertex_glsl: Option<&str>,
        effect: uuid::Uuid,
        buffers: adapter::ShaderToyBuffers,
        uniforms: Vec<FragmentUniform>,
    ) -> Result<Self, CompileError> {
        let (bytecode, mut sampled_bindings) =
            Self::compile_stage(glsl, ShaderStage::Fragment, !uniforms.is_empty(), vertex_glsl.is_some())?;
        let vertex = if let Some(glsl) = vertex_glsl {
            let (bytecode, used) = Self::compile_stage(glsl, ShaderStage::Vertex, !uniforms.is_empty(), true)
                .map_err(|error| CompileError::Invalid(format!("ISF vertex shader:\n{error}")))?;
            for (fragment, vertex) in sampled_bindings.iter_mut().zip(used) {
                *fragment |= vertex;
            }
            Some(bytecode)
        } else {
            None
        };
        Ok(Self {
            bytecode,
            vertex,
            sampled_bindings,
            effect,
            buffers,
            values: uniforms.iter().map(|uniform| uniform.default.pack()).collect(),
            uniforms: uniforms.into(),
        })
    }

    fn compile_stage(
        glsl: &str,
        stage: ShaderStage,
        has_uniforms: bool,
        linked: bool,
    ) -> Result<(Arc<[u8]>, [bool; TEXTURE_BINDINGS]), CompileError> {
        let module = glsl::Frontend::default()
            .parse(&glsl::Options::from(stage), glsl)
            .map_err(|error| CompileError::Invalid(error.emit_to_string(glsl)))?;
        let entry = &module.entry_points[0].function;
        if !valid_interface(&module, entry, stage, linked) {
            return Err(CompileError::Invalid(
                "Unexpected shader stage inputs or outputs".into(),
            ));
        }
        let info = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
            .validate(&module)
            .map_err(|error| CompileError::Invalid(error.emit_to_string(glsl)))?;
        let mut options = hlsl::Options {
            shader_model: hlsl::ShaderModel::V5_0,
            fake_missing_bindings: false,
            ..Default::default()
        };
        options.binding_map.insert(FRAME_BINDING, hlsl::BindTarget::default());
        if has_uniforms {
            options.binding_map.insert(
                UNIFORM_BINDING,
                hlsl::BindTarget {
                    register: 1,
                    ..Default::default()
                },
            );
        }
        let mut sampled_bindings = [false; TEXTURE_BINDINGS];
        for (handle, global) in module.global_variables.iter() {
            if global.space == AddressSpace::Private
                || (global.space == AddressSpace::Uniform
                    && (global.name.as_deref() == Some("goldenFrame") && global.binding == Some(FRAME_BINDING)
                        || has_uniforms
                            && global.name.as_deref() == Some("goldenInputs")
                            && global.binding == Some(UNIFORM_BINDING)))
            {
                continue;
            }
            let Some(slot) = texture_slot(&module, global) else {
                return Err(CompileError::Invalid("Unsupported GLSL resource binding".into()));
            };
            let binding = global.binding.expect("checked texture binding");
            options.binding_map.insert(
                binding,
                hlsl::BindTarget {
                    register: slot as u32,
                    ..Default::default()
                },
            );
            sampled_bindings[slot] = !info.get_entry_point(0)[handle].is_empty();
        }
        let mut hlsl = String::new();
        let reflection = hlsl::Writer::new(&mut hlsl, &options, &Default::default())
            .write(&module, &info, None)
            .map_err(|error| CompileError::Invalid(error.to_string()))?;
        let entry = reflection
            .entry_point_names
            .first()
            .and_then(|name| name.as_ref().ok())
            .ok_or_else(|| CompileError::Invalid("Missing shader entry point".into()))?;
        let target = if stage == ShaderStage::Vertex {
            s!("vs_5_0")
        } else {
            s!("ps_5_0")
        };
        Ok((Self::compile_hlsl(&hlsl, entry, target)?, sampled_bindings))
    }

    fn compile_hlsl(source: &str, entry: &str, target: PCSTR) -> Result<Arc<[u8]>, CompileError> {
        let entry = CString::new(entry).map_err(|error| CompileError::Invalid(error.to_string()))?;
        let mut code = None;
        let mut diagnostics = None;
        // SAFETY: the source and null-terminated entry live through the call. The compiler may
        // populate the owned blobs. No include handler or native device participates.
        unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                s!("golden-fragment"),
                None,
                None,
                PCSTR(entry.as_ptr().cast()),
                target,
                0,
                0,
                &mut code,
                Some(&mut diagnostics),
            )
        }
        .map_err(|error| {
            CompileError::Invalid(diagnostics.as_ref().map_or_else(
                || error.to_string(),
                |blob| {
                    String::from_utf8_lossy(blob_bytes(blob))
                        .trim_end_matches('\0')
                        .to_owned()
                },
            ))
        })?;
        let code = code
            .as_ref()
            .ok_or_else(|| CompileError::Invalid("Missing shader bytecode".into()))?;
        let code = blob_bytes(code);
        if code.is_empty() || code.len() > MAX_BYTECODE_BYTES {
            return Err(CompileError::Size);
        }
        Ok(Arc::from(code))
    }

    /// Which Media input bindings are used by the validated fragment entry point.
    pub fn sampled_inputs(&self) -> [bool; TEXTURE_INPUTS] {
        std::array::from_fn(|index| self.sampled_bindings[index])
    }

    /// Which Media and temporary buffer bindings are used by this program.
    pub fn sampled_bindings(&self) -> [bool; TEXTURE_BINDINGS] {
        self.sampled_bindings
    }

    /// Inputs exposed by the source, in the order of its native constant slots.
    pub fn uniforms(&self) -> &[FragmentUniform] {
        &self.uniforms
    }

    pub(super) fn uniform_layout(&self) -> Arc<[FragmentUniform]> {
        self.uniforms.clone()
    }

    /// Bind values to this draw while sharing the shader bytecode and effect identity.
    /// Unknown names should return `None`; invalid and mismatched values use the source default.
    pub fn with_uniform_values(&self, mut read: impl FnMut(&FragmentUniform) -> Option<UniformValue>) -> Self {
        let mut program = self.clone();
        if !self.uniforms.is_empty() {
            program.values = self
                .uniforms
                .iter()
                .map(|uniform| {
                    read(uniform)
                        .filter(|value| {
                            std::mem::discriminant(value) == std::mem::discriminant(&uniform.default) && value.finite()
                        })
                        .unwrap_or(uniform.default)
                        .pack()
                })
                .collect();
        }
        program
    }

    pub(super) fn uniform_scalar(&self, slot: usize) -> Option<f64> {
        let uniform = self.uniforms.get(slot)?;
        uniform.default.unpack(self.values[slot]).scalar()
    }

    pub(crate) fn uniform_values(&self) -> &[[u32; 4]] {
        &self.values
    }

    pub(crate) fn pointer_pressed(&self) -> Option<bool> {
        self.uniforms
            .iter()
            .zip(self.values.iter())
            .find_map(|(uniform, value)| {
                (uniform.name == "pointerState" && matches!(uniform.default, UniformValue::Int(_)))
                    .then(|| value[0] & 1 != 0)
            })
    }

    pub(crate) fn effect(&self) -> uuid::Uuid {
        self.effect
    }

    pub(crate) fn raw_output(&self) -> bool {
        self.buffers.raw_output
    }

    pub(crate) fn raw_input(&self, slot: usize) -> bool {
        self.buffers.raw_inputs.get(slot).copied().unwrap_or(false)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.bytecode.len()
            + self.vertex.as_ref().map_or(0, |code| code.len())
            + size_of_val(self.uniform_values())
            + size_of_val(self.uniforms())
            + self
                .uniforms
                .iter()
                .map(|uniform| uniform.name.len() + uniform.label.as_ref().map_or(0, String::len))
                .sum::<usize>()
            + 2 * size_of::<usize>()
    }

    pub(crate) fn bytecode(&self) -> &[u8] {
        &self.bytecode
    }

    pub(crate) fn vertex_bytecode(&self) -> Option<&[u8]> {
        self.vertex.as_deref()
    }
}

fn valid_interface(module: &naga::Module, entry: &naga::Function, stage: ShaderStage, linked: bool) -> bool {
    let varying = |name: Option<&str>| {
        name.is_some_and(|name| name == "isf_FragNormCoord" || name.starts_with("goldenIsfVarying"))
    };
    let args_valid = entry.arguments.iter().all(|arg| match (&arg.binding, stage) {
        (Some(Binding::BuiltIn(BuiltIn::Position { .. } | BuiltIn::FrontFacing)), ShaderStage::Fragment)
        | (Some(Binding::BuiltIn(BuiltIn::VertexIndex)), ShaderStage::Vertex) => true,
        (Some(Binding::Location { .. }), ShaderStage::Fragment) => linked && varying(arg.name.as_deref()),
        _ => false,
    });
    args_valid
        && entry.result.as_ref().is_some_and(|result| {
            let TypeInner::Struct { members, .. } = &module.types[result.ty].inner else {
                return false;
            };
            if stage == ShaderStage::Vertex {
                members
                    .iter()
                    .any(|member| matches!(member.binding, Some(Binding::BuiltIn(BuiltIn::Position { .. }))))
                    && members.iter().all(|member| match member.binding {
                        Some(Binding::BuiltIn(BuiltIn::Position { .. })) => true,
                        Some(Binding::Location { .. }) => varying(member.name.as_deref()),
                        _ => false,
                    })
            } else {
                members.len() == 1 && matches!(members[0].binding, Some(Binding::Location { location: 0, .. }))
            }
        })
}

fn texture_slot(module: &naga::Module, global: &naga::GlobalVariable) -> Option<usize> {
    let ResourceBinding { group: 0, binding } = global.binding? else {
        return None;
    };
    let slot = binding.checked_sub(1)? as usize;
    if global.space != AddressSpace::Handle
        || global.name.as_deref()? != *adapter::TEXTURE_NAMES.get(slot)?
        || !matches!(
            module.types[global.ty].inner,
            TypeInner::Image {
                dim: naga::ImageDimension::D2,
                arrayed: false,
                class: naga::ImageClass::Sampled {
                    kind: naga::ScalarKind::Float,
                    multi: false
                },
            }
        )
    {
        return None;
    }
    Some(slot)
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    let size = unsafe { blob.GetBufferSize() };
    if size == 0 {
        return &[];
    }
    // SAFETY: an owned, non-empty compiler blob supplies that many initialized bytes.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), size) }
}
