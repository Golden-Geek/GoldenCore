//! Bounded native compute and instanced raster work on the existing video device.
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use golden_time::TimeSnapshot;
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, D3D_SRV_DIMENSION_BUFFER,
    Fxc::D3DCompile, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::core::{PCSTR, Result, s};

use super::{Pipeline, Texture, missing_output};
use crate::PassId;
use crate::native::timing::{DiagnosticEvent, ProcedureStorageTrace, ProcedureTrace, Recorder};
use crate::runtime::{CompletionToken, ProjectEpoch};

use crate::procedure::{Bytecode, Code, MAX_PROCEDURE_TEXTURES, ProcedureBlend, WORKGROUP, clock};
pub use crate::procedure::{
    MAX_PROCEDURE_PARAMETERS, PROCEDURE_PARAMETERS, Procedure, ProcedureLayout, ProcedureProgram,
};

mod attachment;
mod cache;
use crate::plan::RasterPhase;
use attachment::Attachment;
#[cfg(test)]
mod tests;
mod weighted;

const MAX_STAGE_BYTES: usize = 256 * 1024;

fn stage(bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
    if bytes.starts_with(b"DXBC") && bytes.len() <= MAX_STAGE_BYTES {
        Ok(bytes.to_vec())
    } else {
        Err("Invalid or oversized D3D11 procedure shader".to_owned())
    }
}

impl ProcedureProgram {
    /// Compile trusted HLSL, not raw user text. The application supplies `advance`, `vertex`,
    /// and `pixel` entry points. `advance` uses [numthreads(64,1,1)], ignores padded lanes,
    /// and writes each element without reading it on reset. It accesses the structured buffer
    /// at u0. `vertex` reads the same layout at t0. `pixel` writes linear premultiplied RGBA.
    /// Compute may load plan textures from t1 through t16.
    /// All stages may read b0: float4(width, height, step seconds, reset flag), then
    /// float4(element count, show seconds, procedure elapsed seconds, 0), then the app values.
    pub fn compile_hlsl(source: &str) -> std::result::Result<Self, String> {
        Self::compile(source, false)
    }

    /// Compile the same trusted program with an extra `setup` compute entry point. Its one
    /// workgroup runs before `advance` on a simulation tick, with the same constants and UAV.
    pub fn compile_hlsl_with_setup(source: &str) -> std::result::Result<Self, String> {
        Self::compile(source, true)
    }

    /// Load precompiled Shader Model 5 stages implementing the Golden procedure ABI.
    /// Only pass compiler output embedded in the app or read from an app-owned trusted cache.
    pub fn from_d3d11_bytecode(
        advance: &[u8],
        vertex: &[u8],
        pixel: &[u8],
        setup: Option<&[u8]>,
    ) -> std::result::Result<Self, String> {
        Ok(Self(Arc::new(Code::D3d11(Bytecode {
            setup: setup.map(stage).transpose()?,
            counters: None,
            compute: stage(advance)?,
            vertex: stage(vertex)?,
            pixel: stage(pixel)?,
        }))))
    }

    /// Pair an existing structured-buffer compute program with trusted, precompiled
    /// raster stages using the same constants and storage layout.
    pub fn with_d3d11_raster(&self, vertex: &[u8], pixel: &[u8]) -> std::result::Result<Self, String> {
        let Code::D3d11(code) = self.0.as_ref() else {
            return Err("Raster replacement requires a native D3D11 procedure".to_owned());
        };
        Ok(Self(Arc::new(Code::D3d11(Bytecode {
            vertex: stage(vertex)?,
            pixel: stage(pixel)?,
            compute: code.compute.clone(),
            setup: code.setup.clone(),
            counters: code.counters.clone(),
        }))))
    }

    /// Attach a trusted cs_5_0 diagnostic kernel to a native structured-buffer program.
    /// With GPU pass tracing enabled it runs once per source just after the first phase
    /// of each single-tile geometry or sprite camera. Read the camera constants at b0
    /// and the instance buffer at t0. Accumulate four application-defined unsigned
    /// counters in a cleared RWStructuredBuffer<uint> at u1. The dispatch uses 64 lanes
    /// per group and rounds up, so guard padded lanes. No synchronous result is exposed.
    pub fn with_d3d11_counters(&self, shader: &[u8]) -> std::result::Result<Self, String> {
        let Code::D3d11(code) = self.0.as_ref() else {
            return Err("Counters require a native D3D11 procedure".to_owned());
        };
        Ok(Self(Arc::new(Code::D3d11(Bytecode {
            counters: Some(stage(shader)?),
            ..code.clone()
        }))))
    }

    fn compile(source: &str, setup: bool) -> std::result::Result<Self, String> {
        if source.is_empty() || source.len() > crate::shader::MAX_SOURCE_BYTES {
            return Err("GPU procedure source is empty or too large".into());
        }
        Ok(Self(Arc::new(Code::D3d11(Bytecode {
            counters: None,
            setup: setup.then(|| compile(source, s!("setup"), s!("cs_5_0"))).transpose()?,
            compute: compile(source, s!("advance"), s!("cs_5_0"))?,
            vertex: compile(source, s!("vertex"), s!("vs_5_0"))?,
            pixel: compile(source, s!("pixel"), s!("ps_5_0"))?,
        }))))
    }
}

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> std::result::Result<Vec<u8>, String> {
    let mut output = None;
    let mut messages = None;
    fn bytes(blob: &ID3DBlob) -> &[u8] {
        // SAFETY: the blob owns the nonempty compiler output for the borrow.
        unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
    }
    // SAFETY: source, entry and profile outlive FXC. No include handler is installed.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("golden-procedure"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut output,
            Some(&mut messages),
        )
    }
    .map_err(|error| {
        messages.as_ref().map_or_else(
            || error.to_string(),
            |blob| String::from_utf8_lossy(bytes(blob)).trim_end_matches('\0').to_owned(),
        )
    })?;
    let bytes = output
        .as_ref()
        .map(bytes)
        .filter(|code| !code.is_empty() && code.len() <= MAX_STAGE_BYTES)
        .ok_or("Missing or oversized GPU procedure bytecode")?;
    Ok(bytes.to_vec())
}

struct Program {
    setup: Option<ID3D11ComputeShader>,
    counters: Option<Result<ID3D11ComputeShader>>,
    compute: ID3D11ComputeShader,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    wgsl_textures: Option<u16>,
    _code: ProcedureProgram,
}

struct Storage {
    rw: ID3D11UnorderedAccessView,
    read: ID3D11ShaderResourceView,
    constants: ID3D11Buffer,
    clock: Cell<clock::ProcedureClock>,
    trace: Option<TraceStorage>,
}

struct TraceStorage {
    recorder: Recorder,
    row: ProcedureStorageTrace,
}

impl Drop for TraceStorage {
    fn drop(&mut self) {
        self.row.allocated = false;
        self.recorder.push(DiagnosticEvent::ProcedureStorage(self.row));
    }
}

#[derive(Clone, Copy)]
pub(in crate::native) struct ProcedureFrame {
    pub time: TimeSnapshot,
    pub token: CompletionToken,
    pub presentation_only: bool,
}

pub(in crate::native) struct ProcedureDraw {
    stages: Rc<Program>,
    storage: Rc<Storage>,
}

impl ProcedureDraw {
    pub(in crate::native) fn has_counters(&self) -> bool {
        self.storage.clock.get().ready() && self.stages.counters.is_some()
    }

    pub(in crate::native) fn count(
        &self,
        context: &ID3D11DeviceContext,
        queries: &crate::native::timing::PassQueries,
        work: crate::native::timing::GpuWork,
        procedure: &Procedure,
    ) {
        match &self.stages.counters {
            Some(Ok(kernel)) => queries.counters(
                context,
                work,
                kernel,
                &self.storage.read,
                &self.storage.constants,
                procedure.layout.elements,
            ),
            Some(Err(error)) => queries.counter_unavailable(error.code().0),
            None => {}
        }
    }
}

pub(in crate::native) struct ProcedureDepth {
    view: ID3D11DepthStencilView,
    weighted: Option<weighted::Weighted>,
    surfaces: Option<[Attachment; 2]>,
}

impl ProcedureDepth {
    fn new(device: &ID3D11Device, extent: crate::Extent2D, weighted: bool, deferred: bool) -> Result<Self> {
        let mut texture = None;
        let mut depth = None;
        // SAFETY: the attachment is restricted to this device and its checked plan extent.
        unsafe {
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: extent.width(),
                    Height: extent.height(),
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_D32_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut texture),
            )?;
            device.CreateDepthStencilView(&texture.ok_or_else(missing_output)?, None, Some(&mut depth))?;
        }
        let surface = || Attachment::new(device, extent, DXGI_FORMAT_R32G32B32A32_FLOAT);
        Ok(Self {
            view: depth.ok_or_else(missing_output)?,
            weighted: weighted.then(|| weighted::Weighted::new(device, extent)).transpose()?,
            surfaces: if deferred { Some([surface()?, surface()?]) } else { None },
        })
    }

    pub fn clear(&self, context: &ID3D11DeviceContext) {
        // SAFETY: the context and attachment belong to the same worker's device.
        unsafe {
            context.ClearDepthStencilView(&self.view, D3D11_CLEAR_DEPTH.0 as u32, 1.0, 0);
            if let Some(surfaces) = &self.surfaces {
                for surface in surfaces {
                    context.ClearRenderTargetView(&surface.target, &[0.0; 4]);
                }
            }
        }
        if let Some(weighted) = &self.weighted {
            weighted.clear(context);
        }
    }

    pub fn resolve(&self, context: &ID3D11DeviceContext, pipeline: &Pipeline, output: &Texture) {
        if let Some(weighted) = &self.weighted {
            weighted.resolve(context, pipeline, output);
        }
    }
}

pub(in crate::native) struct ProcedureView<'a> {
    pub target: crate::TextureId,
    pub viewport: Option<[u32; 4]>,
    pub phase: RasterPhase,
    pub parameters: &'a crate::plan::RasterParameters,
    pub batch: Option<(&'a crate::plan::ProcedureRaster, Option<&'a ProcedureDepth>)>,
    pub frame_parameters: Option<&'a dyn crate::procedure::ProcedureFrameParameters>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct StorageKey {
    owner: Option<(usize, u64)>,
    project: ProjectEpoch,
    pass: PassId,
    elements: u32,
    stride: u32,
    constant_bytes: u32,
    raw_pool: bool,
}

/// Index weak references only, so no pool can outlive its admitted plan generations.
#[derive(Default)]
pub(in crate::native) struct ProcedureCache {
    stages: HashMap<usize, Weak<Program>>,
    storage: HashMap<StorageKey, Weak<Storage>>,
    depth: HashMap<(crate::Extent2D, bool, bool), Weak<ProcedureDepth>>,
}

impl ProcedureCache {
    pub(in crate::native) fn prune(&mut self) {
        self.stages.retain(|_, stages| stages.strong_count() != 0);
        self.storage.retain(|_, storage| storage.strong_count() != 0);
        self.depth.retain(|_, depth| depth.strong_count() != 0);
    }

    pub(in crate::native) fn depth(
        &mut self,
        device: &ID3D11Device,
        extent: crate::Extent2D,
        weighted: bool,
        deferred: bool,
    ) -> Result<Rc<ProcedureDepth>> {
        let key = (extent, weighted, deferred);
        if let Some(depth) = self.depth.get(&key).and_then(Weak::upgrade) {
            return Ok(depth);
        }
        // A draw clears its attachment before use. Ordered draws can share it across passes.
        let depth = Rc::new(ProcedureDepth::new(device, extent, weighted, deferred)?);
        self.depth.insert(key, Rc::downgrade(&depth));
        Ok(depth)
    }

    pub(in crate::native) fn prepare(
        &mut self,
        device: &ID3D11Device,
        project: ProjectEpoch,
        pass: PassId,
        procedure: &Procedure,
        recorder: Option<&Recorder>,
    ) -> Result<ProcedureDraw> {
        let bytes = procedure
            .d3d11()
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
        let identity = procedure.program_identity();
        let stages = if let Some(program) = self.stages.get(&identity).and_then(Weak::upgrade) {
            program
        } else {
            let (mut setup, mut compute, mut vertex, mut pixel) = (None, None, None, None);
            let mut counters = None;
            // SAFETY: FXC produced these stage-specific bytecode slices.
            unsafe {
                if let Some(setup_code) = &bytes.setup {
                    device.CreateComputeShader(setup_code, None, Some(&mut setup))?;
                }
                if recorder.is_some()
                    && let Some(code) = &bytes.counters
                {
                    // A missing diagnostic stage must never reject a working render plan.
                    let mut kernel = None;
                    counters = Some(
                        device
                            .CreateComputeShader(code, None, Some(&mut kernel))
                            .and_then(|()| kernel.ok_or_else(missing_output)),
                    );
                }
                device.CreateComputeShader(&bytes.compute, None, Some(&mut compute))?;
                device.CreateVertexShader(&bytes.vertex, None, Some(&mut vertex))?;
                device.CreatePixelShader(&bytes.pixel, None, Some(&mut pixel))?;
            }
            let program = Rc::new(Program {
                counters,
                setup: if bytes.setup.is_some() {
                    Some(setup.ok_or_else(missing_output)?)
                } else {
                    None
                },
                compute: compute.ok_or_else(missing_output)?,
                vertex: vertex.ok_or_else(missing_output)?,
                pixel: pixel.ok_or_else(missing_output)?,
                wgsl_textures: procedure.wgsl_texture_mask(),
                _code: procedure.program.clone(),
            });
            self.stages.insert(identity, Rc::downgrade(&program));
            program
        };
        let layout = procedure.layout;
        let constant_bytes = procedure.constant_bytes();
        let raw_pool = stages.wgsl_textures.is_some();
        let key = StorageKey {
            owner: procedure.storage_owner(),
            project,
            pass,
            elements: layout.elements,
            stride: layout.stride,
            constant_bytes,
            raw_pool,
        };
        let storage = if let Some(storage) = self.storage.get(&key).and_then(Weak::upgrade) {
            storage
        } else {
            let mut storage = Storage::new(device, layout, constant_bytes, raw_pool)?;
            if let Some(recorder) = recorder {
                let row = ProcedureStorageTrace {
                    storage: uuid::Uuid::new_v4(),
                    pass,
                    allocated: true,
                    bytes: procedure.gpu_bytes(),
                };
                recorder.push(DiagnosticEvent::ProcedureStorage(row));
                storage.trace = Some(TraceStorage {
                    recorder: recorder.clone(),
                    row,
                });
            }
            let storage = Rc::new(storage);
            self.storage.insert(key, Rc::downgrade(&storage));
            storage
        };
        Ok(ProcedureDraw { stages, storage })
    }
}

impl Storage {
    fn new(device: &ID3D11Device, layout: ProcedureLayout, constant_bytes: u32, raw_pool: bool) -> Result<Self> {
        let (read, rw) = if raw_pool {
            crate::native::raw_buffer::views(device, layout.bytes())?
        } else {
            structured_views(device, layout)?
        };
        let mut constants = None;
        // SAFETY: admission bounds the aligned constant block and its buffer is device-owned.
        unsafe {
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: constant_bytes,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
        }
        Ok(Self {
            rw,
            read,
            constants: constants.ok_or_else(missing_output)?,
            clock: Cell::new(clock::ProcedureClock::default()),
            trace: None,
        })
    }
}

fn structured_views(
    device: &ID3D11Device,
    layout: ProcedureLayout,
) -> Result<(ID3D11ShaderResourceView, ID3D11UnorderedAccessView)> {
    let (mut buffer, mut rw, mut read) = (None, None, None);
    // SAFETY: layout bounds ensure valid storage sizes. Both views span the same buffer.
    unsafe {
        device.CreateBuffer(
            &D3D11_BUFFER_DESC {
                ByteWidth: layout.bytes(),
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_UNORDERED_ACCESS | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
                StructureByteStride: layout.stride,
                ..Default::default()
            },
            None,
            Some(&mut buffer),
        )?;
        let buffer = buffer.ok_or_else(missing_output)?;
        device.CreateUnorderedAccessView(
            &buffer,
            Some(&D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: layout.elements,
                        Flags: 0,
                    },
                },
            }),
            Some(&mut rw),
        )?;
        device.CreateShaderResourceView(
            &buffer,
            Some(&D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D_SRV_DIMENSION_BUFFER,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_SRV {
                        Anonymous1: D3D11_BUFFER_SRV_0 { FirstElement: 0 },
                        Anonymous2: D3D11_BUFFER_SRV_1 {
                            NumElements: layout.elements,
                        },
                    },
                },
            }),
            Some(&mut read),
        )?;
    }
    Ok((read.ok_or_else(missing_output)?, rw.ok_or_else(missing_output)?))
}

impl Pipeline {
    pub(in crate::native) fn draw_procedure(
        &self,
        context: &ID3D11DeviceContext,
        output: &Texture,
        prepared: &(ProcedureDraw, Procedure),
        frame: ProcedureFrame,
        view: Option<ProcedureView<'_>>,
        inputs: &[Option<ID3D11ShaderResourceView>; MAX_PROCEDURE_TEXTURES],
    ) {
        let (draw, procedure) = prepared;
        let storage = &draw.storage;
        let mut clock = storage.clock.get();
        let initialize_raw = !clock.ready() && draw.stages.wgsl_textures.is_some();
        let batch = view.as_ref().and_then(|view| view.batch);
        if !procedure.current() {
            // Batches clear once, before visiting their individual sources.
            if batch.is_none() {
                self.clear(context, output, crate::LinearColor::TRANSPARENT);
            }
            return;
        }
        let phase = view.as_ref().map_or(RasterPhase::Direct, |v| v.phase);
        let lighting = phase == RasterPhase::Lighting;
        let instances = if lighting || phase == RasterPhase::Fullscreen {
            1
        } else {
            procedure.layout.elements
        };
        let vertices = if lighting {
            3
        } else if view.is_some() || procedure.raster_enabled {
            batch.map_or(procedure.layout.vertices, |(draw, _)| draw.vertices)
        } else {
            0
        };
        let work = if frame.presentation_only || view.is_some() {
            // A cached publication never initializes or advances an undrawn dependency.
            if !clock.ready() {
                if batch.is_none() {
                    self.clear(context, output, crate::LinearColor::TRANSPARENT);
                }
                return;
            }
            clock::Work::Hold
        } else {
            let work = clock.sample(frame.time, procedure.paused, procedure.reset_revision);
            storage.clock.set(clock);
            work
        };
        let step_ns = if let clock::Work::Step(step) = work { step } else { 0 };
        let reset = work == clock::Work::Reset;
        let extent = output.descriptor.extent;
        let [left, top, tile_width, tile_height] =
            view.as_ref()
                .and_then(|view| view.viewport)
                .unwrap_or([0, 0, extent.width(), extent.height()]);
        let (width, height) = (tile_width as f32, tile_height as f32);
        let mut constants = [[0.0f32; 4]; 2 + MAX_PROCEDURE_PARAMETERS];
        constants[0] = [width, height, step_ns as f32 * 1.0e-9, u32::from(reset) as f32];
        constants[1] = [
            procedure.layout.elements as f32,
            frame.time.show_position().as_nanos() as f32 * 1.0e-9,
            clock.elapsed_ns() as f32 * 1.0e-9,
            phase.register(),
        ];
        constants[2..2 + procedure.parameters.len()].copy_from_slice(&procedure.parameters);
        if let Some(view) = &view {
            view.parameters.apply(&mut constants[2..]);
            if let Some(sampler) = view.frame_parameters {
                sampler.apply(frame.time, &mut constants[2..2 + procedure.parameters.len()]);
            }
        } else if work != clock::Work::Hold
            && let Some(sampler) = &procedure.frame_parameters
        {
            sampler.apply(frame.time, &mut constants[2..2 + procedure.parameters.len()]);
        }
        let binding = [Some(storage.constants.clone())];
        // SAFETY: all resources belong to this worker's immediate context. The buffer is
        // explicitly unbound for write/read transitions. The submission fence owns GPU use.
        unsafe {
            context.UpdateSubresource(&storage.constants, 0, None, constants.as_ptr().cast(), 0, 0);
            if work != clock::Work::Hold {
                if initialize_raw {
                    context.ClearUnorderedAccessViewUint(&storage.rw, &[0; 4]);
                }
                context.CSSetConstantBuffers(0, Some(&binding));
                let wgsl_inputs;
                let inputs = if let Some(mask) = draw.stages.wgsl_textures {
                    wgsl_inputs = std::array::from_fn(|slot| {
                        (mask & (1 << slot) != 0)
                            .then(|| inputs[slot].as_ref().unwrap_or(&self.empty_procedure_input).clone())
                    });
                    &wgsl_inputs
                } else {
                    inputs
                };
                if inputs.iter().any(Option::is_some) {
                    context.CSSetShaderResources(1, Some(inputs));
                }
                let uav = [Some(storage.rw.clone())];
                context.CSSetUnorderedAccessViews(0, 1, Some(uav.as_ptr()), None);
                if let Some(setup) = &draw.stages.setup {
                    context.CSSetShader(setup, None);
                    context.Dispatch(1, 1, 1);
                    context.CSSetUnorderedAccessViews(0, 1, Some([None].as_ptr()), None);
                    context.CSSetUnorderedAccessViews(0, 1, Some(uav.as_ptr()), None);
                }
                context.CSSetShader(&draw.stages.compute, None);
                context.Dispatch(procedure.layout.elements.div_ceil(WORKGROUP), 1, 1);
                context.CSSetUnorderedAccessViews(0, 1, Some([None].as_ptr()), None);
                context.CSSetConstantBuffers(0, Some(&[None]));
                if inputs.iter().any(Option::is_some) {
                    context.CSSetShaderResources(1, Some(&[const { None }; MAX_PROCEDURE_TEXTURES]));
                }
                context.CSSetShader(None, None);
            }
            if batch.is_none() {
                context.ClearRenderTargetView(&output.rtv, &[0.0; 4]);
            }
            if vertices != 0 {
                context.IASetInputLayout(None);
                context.IASetPrimitiveTopology(if batch.is_some_and(|(draw, _)| draw.mode.is_strip()) {
                    D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP
                } else {
                    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST
                });
                context.GSSetShader(None, None);
                context.HSSetShader(None, None);
                context.DSSetShader(None, None);
                context.VSSetShader(&draw.stages.vertex, None);
                context.VSSetConstantBuffers(0, Some(&binding));
                context.VSSetShaderResources(0, Some(&[Some(storage.read.clone())]));
                context.PSSetShader(&draw.stages.pixel, None);
                if draw.stages.wgsl_textures.is_some() {
                    context.PSSetShaderResources(0, Some(&[Some(storage.read.clone())]));
                }
                context.PSSetConstantBuffers(0, Some(&binding));
                let depth = batch.and_then(|(_, depth)| depth);
                if phase == RasterPhase::Transparent {
                    let depth = depth.expect("weighted batch has opaque depth");
                    depth
                        .weighted
                        .as_ref()
                        .expect("weighted attachments prepared")
                        .bind(context, &depth.view);
                } else if phase == RasterPhase::Additive {
                    context.OMSetDepthStencilState(None, 0);
                    context.OMSetBlendState(&self.additive_light, None, u32::MAX);
                    context.OMSetRenderTargets(Some(&[Some(output.rtv.clone())]), None);
                } else if phase == RasterPhase::Surfaces {
                    let depth = depth.expect("deferred depth");
                    let targets = depth
                        .surfaces
                        .as_ref()
                        .expect("deferred attachments")
                        .each_ref()
                        .map(|a| Some(a.target.clone()));
                    context.OMSetDepthStencilState(None, 0);
                    context.OMSetBlendState(None, None, u32::MAX);
                    context.OMSetRenderTargets(Some(&targets), Some(&depth.view));
                } else {
                    context.OMSetDepthStencilState(None, 0);
                    let blend = match procedure.blend {
                        ProcedureBlend::Alpha => &self.source_over,
                        ProcedureBlend::AdditiveLight => &self.additive_light,
                        ProcedureBlend::Screen => &self.screen,
                    };
                    context.OMSetBlendState(depth.is_none().then_some(blend), None, u32::MAX);
                    context.OMSetRenderTargets(
                        Some(&[Some(output.rtv.clone())]),
                        depth.filter(|_| !lighting).map(|depth| &depth.view),
                    );
                }
                context.RSSetState(&self.rasterizer);
                context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: left as f32,
                    TopLeftY: top as f32,
                    Width: width,
                    Height: height,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                context.RSSetScissorRects(Some(&[super::RECT {
                    left: left as i32,
                    top: top as i32,
                    right: (left + tile_width) as i32,
                    bottom: (top + tile_height) as i32,
                }]));
                let textured = batch.is_some() && inputs.iter().any(Option::is_some);
                if textured {
                    context.VSSetShaderResources(1, Some(inputs));
                    context.PSSetShaderResources(1, Some(inputs));
                }
                if lighting {
                    let samples = depth
                        .and_then(|d| d.surfaces.as_ref())
                        .expect("deferred samples")
                        .each_ref()
                        .map(|a| Some(a.read.clone()));
                    context.PSSetShaderResources(2, Some(&samples));
                }
                context.DrawInstanced(vertices, instances, 0, 0);
                if textured || lighting {
                    let empty = [const { None }; MAX_PROCEDURE_TEXTURES];
                    context.VSSetShaderResources(1, Some(&empty));
                    context.PSSetShaderResources(1, Some(&empty));
                }
                context.VSSetShaderResources(0, Some(&[None]));
                if draw.stages.wgsl_textures.is_some() {
                    context.PSSetShaderResources(0, Some(&[None]));
                }
                context.VSSetConstantBuffers(0, Some(&[None]));
                context.PSSetConstantBuffers(0, Some(&[None]));
                context.VSSetShader(None, None);
                context.PSSetShader(None, None);
                context.OMSetRenderTargets(None, None);
                if phase == RasterPhase::Transparent {
                    context.OMSetDepthStencilState(None, 0);
                }
            }
        }
        if let Some(trace) = &storage.trace {
            trace.recorder.push(DiagnosticEvent::Procedure(ProcedureTrace {
                token: frame.token,
                pass: trace.row.pass,
                view_target: view.map(|view| view.target),
                elements: instances,
                vertices_per_instance: vertices,
                storage: trace.row.storage,
                monotonic_ns: frame.time.monotonic().as_nanos(),
                presentation_only: frame.presentation_only,
                reset,
                step_ns,
                elapsed_ns: clock.elapsed_ns(),
            }));
        }
    }
}
