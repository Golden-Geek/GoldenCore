//! Bounded native compute and instanced raster work on the existing video device.
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use golden_time::TimeSnapshot;
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_BUFFER, Fxc::D3DCompile, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::core::{PCSTR, Result, s};

use super::{Pipeline, Texture, missing_output};
use crate::PassId;
use crate::native::timing::{DiagnosticEvent, ProcedureStorageTrace, ProcedureTrace, Recorder};
use crate::runtime::{CompletionToken, ProjectEpoch};

use crate::procedure::{Bytecode, Code, MAX_PROCEDURE_TEXTURES, ProcedureBlend, WORKGROUP, clock};
pub use crate::procedure::{
    MAX_PROCEDURE_PARAMETERS, PROCEDURE_PARAMETERS, Procedure, ProcedureLayout, ProcedureProgram,
};

#[cfg(test)]
mod tests;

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

    fn compile(source: &str, setup: bool) -> std::result::Result<Self, String> {
        if source.is_empty() || source.len() > crate::shader::MAX_SOURCE_BYTES {
            return Err("GPU procedure source is empty or too large".into());
        }
        Ok(Self(Arc::new(Code::D3d11(Bytecode {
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
        .filter(|code| !code.is_empty() && code.len() <= 256 * 1024)
        .ok_or("Missing or oversized GPU procedure bytecode")?;
    Ok(bytes.to_vec())
}

struct Program {
    setup: Option<ID3D11ComputeShader>,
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct StorageKey {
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
}

impl ProcedureCache {
    pub(in crate::native) fn prune(&mut self) {
        self.stages.retain(|_, stages| stages.strong_count() != 0);
        self.storage.retain(|_, storage| storage.strong_count() != 0);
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
            // SAFETY: FXC produced these stage-specific bytecode slices.
            unsafe {
                if let Some(setup_code) = &bytes.setup {
                    device.CreateComputeShader(setup_code, None, Some(&mut setup))?;
                }
                device.CreateComputeShader(&bytes.compute, None, Some(&mut compute))?;
                device.CreateVertexShader(&bytes.vertex, None, Some(&mut vertex))?;
                device.CreatePixelShader(&bytes.pixel, None, Some(&mut pixel))?;
            }
            let program = Rc::new(Program {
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
        raster_only: Option<(crate::TextureId, &crate::plan::RasterParameters)>,
        inputs: &[Option<ID3D11ShaderResourceView>; MAX_PROCEDURE_TEXTURES],
    ) {
        let (draw, procedure) = prepared;
        let storage = &draw.storage;
        let mut clock = storage.clock.get();
        let initialize_raw = !clock.ready() && draw.stages.wgsl_textures.is_some();
        let work = if frame.presentation_only || raster_only.is_some() {
            // A cached publication never initializes or advances an undrawn dependency.
            if !clock.ready() {
                self.clear(context, output, crate::LinearColor::TRANSPARENT);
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
        let (width, height) = (extent.width() as f32, extent.height() as f32);
        let mut constants = [[0.0f32; 4]; 2 + MAX_PROCEDURE_PARAMETERS];
        constants[0] = [width, height, step_ns as f32 * 1.0e-9, u32::from(reset) as f32];
        constants[1] = [
            procedure.layout.elements as f32,
            frame.time.show_position().as_nanos() as f32 * 1.0e-9,
            clock.elapsed_ns() as f32 * 1.0e-9,
            0.0,
        ];
        constants[2..2 + procedure.parameters.len()].copy_from_slice(&procedure.parameters);
        if let Some((_, parameters)) = raster_only {
            parameters.apply(&mut constants[2..]);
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
            context.ClearRenderTargetView(&output.rtv, &[0.0; 4]);
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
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
            context.OMSetDepthStencilState(None, 0);
            let blend = match procedure.blend {
                ProcedureBlend::Alpha => &self.source_over,
                ProcedureBlend::AdditiveLight => &self.additive_light,
                ProcedureBlend::Screen => &self.screen,
            };
            context.OMSetBlendState(blend, None, u32::MAX);
            context.OMSetRenderTargets(Some(&[Some(output.rtv.clone())]), None);
            context.RSSetState(&self.rasterizer);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: width,
                Height: height,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            context.RSSetScissorRects(Some(&[super::RECT {
                left: 0,
                top: 0,
                right: extent.width() as i32,
                bottom: extent.height() as i32,
            }]));
            context.DrawInstanced(procedure.layout.vertices, procedure.layout.elements, 0, 0);
            context.VSSetShaderResources(0, Some(&[None]));
            if draw.stages.wgsl_textures.is_some() {
                context.PSSetShaderResources(0, Some(&[None]));
            }
            context.VSSetConstantBuffers(0, Some(&[None]));
            context.PSSetConstantBuffers(0, Some(&[None]));
            context.VSSetShader(None, None);
            context.PSSetShader(None, None);
            context.OMSetRenderTargets(None, None);
        }
        if let Some(trace) = &storage.trace {
            trace.recorder.push(DiagnosticEvent::Procedure(ProcedureTrace {
                token: frame.token,
                pass: trace.row.pass,
                view_target: raster_only.map(|(target, _)| target),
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
