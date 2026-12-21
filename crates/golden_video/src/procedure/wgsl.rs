use std::sync::Arc;

use naga::{AddressSpace, ArraySize, ScalarKind, ShaderStage, StorageAccess, TypeInner, VectorSize};

use super::{Code, MAX_PROCEDURE_PARAMETERS, MAX_PROCEDURE_TEXTURES, ProcedureProgram, WORKGROUP};

pub(crate) const COMPUTE_TEXTURE_START: u32 = 3;
pub(crate) const RASTER_TEXTURE_START: u32 = COMPUTE_TEXTURE_START + MAX_PROCEDURE_TEXTURES as u32;

pub(crate) struct Wgsl {
    #[cfg(feature = "wgpu-backend")]
    pub text: Box<str>,
    #[cfg(feature = "wgpu-backend")]
    pub has_setup: bool,
    #[cfg(all(windows, feature = "d3d11"))]
    pub native: super::Bytecode,
    pub stride: u32,
    pub parameters: usize,
    pub textures: u16,
    pub raster_textures: u16,
}

impl Wgsl {
    pub(super) fn retained_bytes(&self) -> usize {
        #[cfg(feature = "wgpu-backend")]
        let portable_bytes = self.text.len();
        #[cfg(not(feature = "wgpu-backend"))]
        let portable_bytes = 0;
        #[cfg(all(windows, feature = "d3d11"))]
        let native_bytes = self.native.retained_bytes();
        #[cfg(not(all(windows, feature = "d3d11")))]
        let native_bytes = 0;
        portable_bytes + native_bytes
    }
}

impl ProcedureProgram {
    /// Prepare trusted WGSL and validate the resource ABI on the calling thread. The same
    /// program can run on every compiled backend, including native D3D11. The module
    /// exports `advance` (compute, 64×1×1), `vertex`, `pixel`, and optionally `setup` (1×1×1).
    /// Group 0 binding 0 is an array of float4 uniforms, starting with the same two frame
    /// registers as the native backend. Binding 1 is the compute read/write pool, and binding 2
    /// aliases it as a read-only pool for raster. Both are runtime-sized arrays with the same
    /// element stride. For example, compute can use an atomic counter where raster uses a `u32`.
    /// Bindings 3 through 18 optionally declare compute `texture_2d<f32>` loads.
    /// Bindings 19 through 34 independently declare raster `texture_2d<f32>` loads. The caller
    /// owns padded-lane bounds, initial state on reset, and premultiplied RGBA output.
    pub fn compile_wgsl(source: &str) -> Result<Self, String> {
        Self::compile_checked(source, |_, _, _, _, _| Ok(()))
    }

    pub(crate) fn compile_checked(
        source: &str,
        check: impl FnOnce(&naga::Module, u32, usize, u16, u16) -> Result<(), String>,
    ) -> Result<Self, String> {
        if source.trim().is_empty() || source.len() > crate::shader::MAX_SOURCE_BYTES {
            return Err("GPU procedure source is empty or too large".into());
        }
        let module = naga::front::wgsl::parse_str(source).map_err(|error| error.emit_to_string(source))?;
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .map_err(|error| error.emit_to_string(source))?;
        let mut advance = false;
        let mut setup = false;
        let mut vertex = false;
        let mut pixel = false;
        for entry in &module.entry_points {
            match (entry.name.as_str(), entry.stage, entry.workgroup_size) {
                ("advance", ShaderStage::Compute, [WORKGROUP, 1, 1]) if entry.workgroup_size_overrides.is_none() => {
                    advance = true
                }
                ("setup", ShaderStage::Compute, [1, 1, 1]) if entry.workgroup_size_overrides.is_none() => setup = true,
                ("vertex", ShaderStage::Vertex, _) => vertex = true,
                ("pixel", ShaderStage::Fragment, _) => pixel = true,
                _ => return Err(format!("Unexpected GPU procedure entry point: {}", entry.name)),
            }
        }
        if !(advance && vertex && pixel) || !module.overrides.is_empty() {
            return Err("GPU procedure needs advance, vertex and pixel without specialization overrides".into());
        }
        let mut constants = None;
        let mut rw = None;
        let mut ro = None;
        let mut textures = 0u16;
        let mut raster_textures = 0u16;
        for (handle, global) in module.global_variables.iter() {
            use naga::Scalar;
            let Some(binding) = global.binding else { continue };
            let visibility = |predicate: fn(ShaderStage) -> bool| {
                module
                    .entry_points
                    .iter()
                    .enumerate()
                    .all(|(index, entry)| predicate(entry.stage) || info.get_entry_point(index)[handle].is_empty())
            };
            let array = &module.types[global.ty].inner;
            match (binding.group, binding.binding, global.space, array) {
                (
                    0,
                    0,
                    AddressSpace::Uniform,
                    TypeInner::Array {
                        base,
                        size: ArraySize::Constant(count),
                        stride: 16,
                    },
                ) if matches!(
                    module.types[*base].inner,
                    TypeInner::Vector {
                        size: VectorSize::Quad,
                        scalar: Scalar {
                            kind: ScalarKind::Float,
                            width: 4
                        }
                    }
                ) && (2..=2 + MAX_PROCEDURE_PARAMETERS).contains(&(count.get() as usize))
                    && constants.is_none() =>
                {
                    constants = Some(count.get() as usize - 2);
                }
                (
                    0,
                    1,
                    AddressSpace::Storage { access },
                    TypeInner::Array {
                        size: ArraySize::Dynamic,
                        stride,
                        ..
                    },
                ) if rw.is_none()
                    && access == StorageAccess::LOAD | StorageAccess::STORE
                    && visibility(|stage| stage == ShaderStage::Compute) =>
                {
                    rw = Some(*stride);
                }
                (
                    0,
                    2,
                    AddressSpace::Storage {
                        access: StorageAccess::LOAD,
                    },
                    TypeInner::Array {
                        size: ArraySize::Dynamic,
                        stride,
                        ..
                    },
                ) if ro.is_none()
                    && visibility(|stage| matches!(stage, ShaderStage::Vertex | ShaderStage::Fragment)) =>
                {
                    ro = Some(*stride);
                }
                (
                    0,
                    slot,
                    AddressSpace::Handle,
                    TypeInner::Image {
                        dim: naga::ImageDimension::D2,
                        arrayed: false,
                        class:
                            naga::ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false,
                            },
                    },
                ) if (COMPUTE_TEXTURE_START..RASTER_TEXTURE_START + MAX_PROCEDURE_TEXTURES as u32).contains(&slot) => {
                    if slot < RASTER_TEXTURE_START && visibility(|stage| stage == ShaderStage::Compute) {
                        textures |= 1 << (slot - COMPUTE_TEXTURE_START);
                    } else if slot >= RASTER_TEXTURE_START && visibility(|stage| stage != ShaderStage::Compute) {
                        raster_textures |= 1 << (slot - RASTER_TEXTURE_START);
                    } else {
                        return Err(format!(
                            "GPU procedure texture has incorrect stage access at binding {slot}"
                        ));
                    }
                }
                _ => {
                    return Err(format!(
                        "GPU procedure resource ABI mismatch at group {} binding {}",
                        binding.group, binding.binding
                    ));
                }
            }
        }
        let (Some(parameters), Some(stride), Some(read)) = (constants, rw, ro) else {
            return Err("GPU procedure needs a float4 uniform block and two pool aliases".into());
        };
        if read != stride || !(4..=256).contains(&stride) || !stride.is_multiple_of(4) {
            return Err("GPU procedure pool aliases must share one bounded element stride".into());
        }
        check(&module, stride, parameters, textures, raster_textures)?;
        Ok(Self(Arc::new(Code::Wgsl(Wgsl {
            #[cfg(feature = "wgpu-backend")]
            text: source.into(),
            #[cfg(feature = "wgpu-backend")]
            has_setup: setup,
            #[cfg(all(windows, feature = "d3d11"))]
            native: compile_native(&module, &info, setup)?,
            stride,
            parameters,
            textures,
            raster_textures,
        }))))
    }
}

#[cfg(all(windows, feature = "d3d11"))]
fn compile_native(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    setup: bool,
) -> Result<super::Bytecode, String> {
    use naga::back::hlsl;
    let bindings: hlsl::BindingMap = module
        .global_variables
        .iter()
        .filter_map(|(_, variable)| variable.binding)
        .map(|binding| {
            // Group zero uses b0 for uniforms, u0 for the writable pool, and t0
            // for the raster alias. Plan textures follow the pool in t1..t16.
            let register = if binding.binding >= RASTER_TEXTURE_START {
                binding.binding - RASTER_TEXTURE_START + 1
            } else {
                binding.binding.saturating_sub(2)
            };
            (
                binding,
                hlsl::BindTarget {
                    register,
                    ..Default::default()
                },
            )
        })
        .collect();
    let compile =
        |stage, entry| crate::shader::native_wgsl::compile(module, info, stage, entry, bindings.clone()).map(Vec::from);
    Ok(super::Bytecode {
        counters: None,
        setup: setup.then(|| compile(ShaderStage::Compute, "setup")).transpose()?,
        compute: compile(ShaderStage::Compute, "advance")?,
        vertex: compile(ShaderStage::Vertex, "vertex")?,
        pixel: compile(ShaderStage::Fragment, "pixel")?,
    })
}
