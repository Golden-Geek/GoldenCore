//! Shader Model 5 compute dispatches on the native video worker's device and context.

use std::ffi::CString;

use golden_time::TimeSnapshot;
use naga::{ResourceBinding, ShaderStage, back::hlsl};
use windows::{
    Win32::Graphics::{
        Direct3D::{D3D_SRV_DIMENSION_BUFFEREX, Fxc::D3DCompile, ID3DBlob},
        Direct3D11::*,
        Dxgi::Common::*,
    },
    core::{PCSTR, s},
};

use super::{
    Access, Binding, ComputeError, ComputeFormat, ComputeInvocation, ComputeProgram, ComputeProgress, ComputeResource,
    PreparedPass, UniformState,
};
use crate::procedure::clock::{ProcedureClock, Work};

pub(super) fn compile_entry(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    entry: &str,
    bindings: &[(ResourceBinding, Binding)],
) -> Result<Box<[u8]>, ComputeError> {
    let invalid = |message: &str| ComputeError::Backend(format!("{entry} (D3D11): {message}"));
    let mut options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_0,
        fake_missing_bindings: false,
        ..Default::default()
    };
    options.binding_map.extend(bindings.iter().map(|(key, binding)| {
        (
            *key,
            hlsl::BindTarget {
                register: binding.register as u32,
                ..Default::default()
            },
        )
    }));
    let options_entry = hlsl::PipelineOptions {
        entry_point: Some((ShaderStage::Compute, entry.to_owned())),
    };
    let mut source = String::new();
    let reflection = hlsl::Writer::new(&mut source, &options, &options_entry)
        .write(module, info, None)
        .map_err(|error| invalid(&error.to_string()))?;
    let name = reflection
        .entry_point_names
        .iter()
        .find_map(|name| name.as_ref().ok())
        .ok_or_else(|| invalid("missing HLSL entry point"))?;
    let name = CString::new(name.as_str()).map_err(|error| invalid(&error.to_string()))?;
    let mut bytecode = None;
    let mut diagnostics = None;
    // SAFETY: the source and nul-terminated entry outlive the call. FXC returns owned blobs.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("golden-compute"),
            None,
            None,
            PCSTR(name.as_ptr().cast()),
            s!("cs_5_0"),
            0,
            0,
            &mut bytecode,
            Some(&mut diagnostics),
        )
    }
    .map_err(|error| {
        diagnostics.as_ref().map_or_else(
            || invalid(&error.to_string()),
            |blob| invalid(String::from_utf8_lossy(blob_bytes(blob)).trim_end_matches('\0')),
        )
    })?;
    let bytecode = bytecode
        .as_ref()
        .map(blob_bytes)
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= 256 * 1024)
        .ok_or_else(|| invalid("invalid compute shader bytecode size"))?;
    Ok(bytecode.into())
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the returned bytes borrow the live, immutable compiler blob.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

/// Device-owned state for one native compute instance.
pub struct NativeCompute {
    program: ComputeProgram,
    resources: Vec<Resource>,
    reset: Vec<Dispatch>,
    step: Vec<Dispatch>,
    clock: ProcedureClock,
    initialized: bool,
    uniforms: UniformState,
}

enum Resource {
    Uniform(ID3D11Buffer),
    Buffer(Views),
    Texture { texture: ID3D11Texture2D, views: Views },
}

struct Views {
    read: ID3D11ShaderResourceView,
    write: ID3D11UnorderedAccessView,
}

struct Dispatch {
    shader: ID3D11ComputeShader,
    constants: Vec<Option<ID3D11Buffer>>,
    reads: Vec<Option<ID3D11ShaderResourceView>>,
    writes: Vec<Option<ID3D11UnorderedAccessView>>,
    workgroups: [u32; 3],
}

impl NativeCompute {
    /// Prepare one physical instance on a device with support for Shader Model 5 compute.
    pub fn new(device: &ID3D11Device, program: ComputeProgram) -> Result<Self, ComputeError> {
        let resources = program
            .0
            .resources
            .iter()
            .map(|spec| Resource::allocate(device, *spec))
            .collect::<Result<Vec<_>, _>>()?;
        let prepare = |passes: &[PreparedPass]| {
            passes
                .iter()
                .map(|pass| Dispatch::new(device, pass, &resources))
                .collect::<Result<Vec<_>, _>>()
        };
        let reset = prepare(&program.0.reset)?;
        let step = prepare(&program.0.step)?;
        Ok(Self {
            program,
            resources,
            reset,
            step,
            clock: ProcedureClock::default(),
            initialized: false,
            uniforms: UniformState::default(),
        })
    }

    pub(crate) fn for_invocation(device: &ID3D11Device, invocation: &ComputeInvocation) -> Result<Self, ComputeError> {
        Self::new(device, invocation.program.clone())
    }

    pub(crate) fn output(&self, invocation: &ComputeInvocation) -> &ID3D11Texture2D {
        self.texture(invocation.output).expect("validated compute output")
    }

    /// The caller owns the worker context and has unbound all uses of these resources.
    pub(crate) unsafe fn record_invocation(
        &mut self,
        context: &ID3D11DeviceContext,
        invocation: &ComputeInvocation,
        time: TimeSnapshot,
    ) -> ComputeProgress {
        let resources = &self.resources;
        self.uniforms.update(invocation, |index, bytes| {
            let Resource::Uniform(buffer) = &resources[index] else {
                unreachable!("validated uniform index")
            };
            // SAFETY: this block matches the retained constant buffer size and the caller owns the context.
            unsafe { context.UpdateSubresource(buffer, 0, None, bytes.as_ptr().cast(), 0, 0) };
        });
        // SAFETY: the caller supplied the context of these resources and reserved its slots.
        unsafe { self.record(context, time, invocation.paused, invocation.reset_revision) }
    }

    /// Upload one full uniform block before recording the next timestamp.
    ///
    /// # Safety
    /// `context` belongs to this instance's device and the caller owns its use on the render thread.
    pub unsafe fn write_uniform(
        &self,
        context: &ID3D11DeviceContext,
        index: usize,
        data: &[u8],
    ) -> Result<(), ComputeError> {
        self.program.validate_uniform(index, data.len())?;
        let Resource::Uniform(buffer) = &self.resources[index] else {
            unreachable!("uniform resource")
        };
        // SAFETY: the caller owns this context. The checked slice covers the entire resource.
        unsafe { context.UpdateSubresource(buffer, 0, None, data.as_ptr().cast(), 0, 0) };
        Ok(())
    }

    /// Record zero or more ordered passes in the render worker's context.
    ///
    /// # Safety
    /// The caller owns `context` on the device used to prepare this instance. Its compute slots
    /// are available and no other stage still binds these resources during the dispatches.
    pub unsafe fn record(
        &mut self,
        context: &ID3D11DeviceContext,
        time: TimeSnapshot,
        paused: bool,
        reset_revision: u64,
    ) -> ComputeProgress {
        let work = self.clock.sample(time, paused, reset_revision);
        let passes = match work {
            Work::Reset => &self.reset,
            Work::Step(_) => &self.step,
            Work::Hold => return work.into(),
        };
        if !self.initialized {
            for resource in &self.resources {
                // SAFETY: the caller owns this context and these views are free for writing.
                unsafe {
                    match resource {
                        Resource::Buffer(views) => context.ClearUnorderedAccessViewUint(&views.write, &[0; 4]),
                        Resource::Texture { views, .. } => {
                            context.ClearUnorderedAccessViewFloat(&views.write, &[0.0; 4]);
                        }
                        Resource::Uniform(_) => {}
                    }
                }
            }
            self.initialized = true;
        }
        for dispatch in passes {
            // SAFETY: the caller supplied the context of these resources and reserved its slots.
            unsafe { dispatch.record(context) };
        }
        work.into()
    }

    /// Borrow the native texture for the next operation on the same device without advancing it.
    /// Record the initial reset before sampling it.
    pub fn texture(&self, index: usize) -> Option<&ID3D11Texture2D> {
        match self.resources.get(index)? {
            Resource::Texture { texture, .. } => Some(texture),
            _ => None,
        }
    }
}

fn backend(error: windows::core::Error) -> ComputeError {
    ComputeError::Backend(error.to_string())
}

fn output<T>(object: Option<T>) -> Result<T, ComputeError> {
    object.ok_or_else(|| ComputeError::Backend("D3D11 did not return a compute object".into()))
}

impl Resource {
    fn allocate(device: &ID3D11Device, spec: ComputeResource) -> Result<Self, ComputeError> {
        match spec {
            ComputeResource::StorageBuffer { bytes } => {
                let mut buffer = None;
                let mut read = None;
                let mut write = None;
                // SAFETY: the resource dimensions were admitted and the view descriptors match
                // a raw buffer on this device. The reset dispatch initializes authored state.
                unsafe {
                    device
                        .CreateBuffer(
                            &D3D11_BUFFER_DESC {
                                ByteWidth: bytes,
                                Usage: D3D11_USAGE_DEFAULT,
                                BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS).0 as u32,
                                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32,
                                ..Default::default()
                            },
                            None,
                            Some(&mut buffer),
                        )
                        .map_err(backend)?;
                    let buffer = output(buffer)?;
                    device
                        .CreateShaderResourceView(
                            &buffer,
                            Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
                                Format: DXGI_FORMAT_R32_TYPELESS,
                                ViewDimension: D3D_SRV_DIMENSION_BUFFEREX,
                                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                                    BufferEx: D3D11_BUFFEREX_SRV {
                                        FirstElement: 0,
                                        NumElements: bytes / 4,
                                        Flags: D3D11_BUFFEREX_SRV_FLAG_RAW.0 as u32,
                                    },
                                },
                            }),
                            Some(&mut read),
                        )
                        .map_err(backend)?;
                    device
                        .CreateUnorderedAccessView(
                            &buffer,
                            Some(&D3D11_UNORDERED_ACCESS_VIEW_DESC {
                                Format: DXGI_FORMAT_R32_TYPELESS,
                                ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                                    Buffer: D3D11_BUFFER_UAV {
                                        FirstElement: 0,
                                        NumElements: bytes / 4,
                                        Flags: D3D11_BUFFER_UAV_FLAG_RAW.0 as u32,
                                    },
                                },
                            }),
                            Some(&mut write),
                        )
                        .map_err(backend)?;
                }
                Ok(Self::Buffer(Views {
                    read: output(read)?,
                    write: output(write)?,
                }))
            }
            ComputeResource::UniformBuffer { bytes } => {
                let mut buffer = None;
                let zeros = vec![0u8; bytes as usize];
                // SAFETY: constant-buffer size and alignment are validated. The initial bytes
                // remain readable until CreateBuffer returns.
                unsafe {
                    device
                        .CreateBuffer(
                            &D3D11_BUFFER_DESC {
                                ByteWidth: bytes,
                                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                                Usage: D3D11_USAGE_DEFAULT,
                                ..Default::default()
                            },
                            Some(&D3D11_SUBRESOURCE_DATA {
                                pSysMem: zeros.as_ptr().cast(),
                                ..Default::default()
                            }),
                            Some(&mut buffer),
                        )
                        .map_err(backend)?;
                }
                Ok(Self::Uniform(output(buffer)?))
            }
            ComputeResource::Texture { width, height, format } => {
                let mut texture = None;
                let mut read = None;
                let mut write = None;
                // SAFETY: the one-level texture and its views are created on this device with
                // validated dimensions. Initial simulation state is authored by the reset passes.
                let texture = unsafe {
                    device
                        .CreateTexture2D(
                            &D3D11_TEXTURE2D_DESC {
                                Width: width,
                                Height: height,
                                MipLevels: 1,
                                ArraySize: 1,
                                Format: format.dxgi(),
                                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                                Usage: D3D11_USAGE_DEFAULT,
                                BindFlags: (D3D11_BIND_SHADER_RESOURCE
                                    | D3D11_BIND_UNORDERED_ACCESS
                                    | D3D11_BIND_RENDER_TARGET)
                                    .0 as u32,
                                ..Default::default()
                            },
                            None,
                            Some(&mut texture),
                        )
                        .map_err(backend)?;
                    let texture = output(texture)?;
                    device
                        .CreateShaderResourceView(&texture, None, Some(&mut read))
                        .map_err(backend)?;
                    device
                        .CreateUnorderedAccessView(&texture, None, Some(&mut write))
                        .map_err(backend)?;
                    texture
                };
                Ok(Self::Texture {
                    texture,
                    views: Views {
                        read: output(read)?,
                        write: output(write)?,
                    },
                })
            }
        }
    }
}

impl Dispatch {
    fn new(device: &ID3D11Device, pass: &PreparedPass, resources: &[Resource]) -> Result<Self, ComputeError> {
        let mut shader = None;
        // SAFETY: the owned bytecode is a validated Compute Shader 5 entry that outlives the call.
        unsafe { device.CreateComputeShader(&pass.bytecode, None, Some(&mut shader)) }.map_err(backend)?;
        let mut dispatch = Self {
            shader: output(shader)?,
            constants: Vec::new(),
            reads: Vec::new(),
            writes: Vec::new(),
            workgroups: pass.workgroups,
        };
        for binding in &pass.bindings {
            match (&resources[binding.resource], binding.access) {
                (Resource::Uniform(buffer), Access::Uniform) => {
                    at(&mut dispatch.constants, binding.register, buffer.clone())
                }
                (
                    Resource::Buffer(views) | Resource::Texture { views, .. },
                    Access::ReadBuffer | Access::ReadTexture,
                ) => at(&mut dispatch.reads, binding.register, views.read.clone()),
                (
                    Resource::Buffer(views) | Resource::Texture { views, .. },
                    Access::WriteBuffer | Access::WriteTexture(_),
                ) => at(&mut dispatch.writes, binding.register, views.write.clone()),
                _ => unreachable!("admitted compute binding"),
            }
        }
        Ok(dispatch)
    }

    unsafe fn record(&self, context: &ID3D11DeviceContext) {
        // Snapshot each pass's bindings and release its views before the next dispatch changes
        // the read/write roles. D3D11 uses ordered submissions on the same context.
        unsafe {
            context.CSSetShader(&self.shader, None);
            context.CSSetConstantBuffers(0, Some(&self.constants));
            context.CSSetShaderResources(0, Some(&self.reads));
            context.CSSetUnorderedAccessViews(0, self.writes.len() as u32, Some(self.writes.as_ptr()), None);
            let [x, y, z] = self.workgroups;
            context.Dispatch(x, y, z);
            context.CSSetUnorderedAccessViews(0, self.writes.len() as u32, Some([const { None }; 8].as_ptr()), None);
            context.CSSetShaderResources(0, Some(&[const { None }; 24][..self.reads.len()]));
            context.CSSetConstantBuffers(0, Some(&[const { None }; 8][..self.constants.len()]));
            context.CSSetShader(None, None);
        }
    }
}

fn at<T>(values: &mut Vec<Option<T>>, index: usize, value: T) {
    if values.len() <= index {
        values.resize_with(index + 1, || None);
    }
    values[index] = Some(value);
}

impl ComputeFormat {
    fn dxgi(self) -> DXGI_FORMAT {
        match self {
            Self::R32Float => DXGI_FORMAT_R32_FLOAT,
            Self::Rgba8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
            Self::Rgba16Float => DXGI_FORMAT_R16G16B16A16_FLOAT,
        }
    }
}
