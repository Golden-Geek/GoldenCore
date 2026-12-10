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
use crate::runtime::ProjectEpoch;

/// Number of float4 values supplied by the app following the two host constants.
pub const PROCEDURE_PARAMETERS: usize = 8;
const WORKGROUP: u32 = 64;
const CONSTANT_BYTES: u32 = (16 * (2 + PROCEDURE_PARAMETERS)) as u32;

#[cfg(test)]
mod tests;

/// Fixed layout of a structured buffer and its instanced triangle draw.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProcedureLayout {
    elements: u32,
    stride: u32,
    vertices: u32,
}

impl ProcedureLayout {
    /// Bounds for one dispatch and draw. Stride is the structured element size in bytes.
    pub fn new(elements: u32, stride: u32, vertices: u32) -> Option<Self> {
        (elements > 0
            && elements <= 262_144
            && (4..=256).contains(&stride)
            && stride.is_multiple_of(4)
            && (3..=24).contains(&vertices)
            && vertices.is_multiple_of(3))
        .then_some(Self {
            elements,
            stride,
            vertices,
        })
    }

    fn bytes(self) -> u32 {
        self.elements * self.stride
    }
}

/// Three compiled D3D11 shader stages for an app-owned trusted GPU procedure.
#[derive(Clone)]
pub struct ProcedureProgram(Arc<Bytecode>);

struct Bytecode {
    compute: Vec<u8>,
    vertex: Vec<u8>,
    pixel: Vec<u8>,
}

impl ProcedureProgram {
    /// Compile bundled HLSL, not raw user text. The application supplies `advance`, `vertex`,
    /// and `pixel` entry points. `advance` uses [numthreads(64,1,1)], ignores padded lanes,
    /// and writes each element without reading it on reset. It accesses the structured buffer
    /// at u0. `vertex` reads the same layout at t0. `pixel` writes linear premultiplied RGBA.
    /// All stages may read b0: float4(width, height, step seconds, reset flag), then
    /// float4(element count, show seconds, 0, 0), then the app float4 values.
    pub fn compile_hlsl(source: &'static str) -> std::result::Result<Self, String> {
        if source.is_empty() || source.len() > crate::shader::MAX_SOURCE_BYTES {
            return Err("GPU procedure source is empty or too large".into());
        }
        Ok(Self(Arc::new(Bytecode {
            compute: compile(source, s!("advance"), s!("cs_5_0"))?,
            vertex: compile(source, s!("vertex"), s!("vs_5_0"))?,
            pixel: compile(source, s!("pixel"), s!("ps_5_0"))?,
        })))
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

/// Render-plan invocation. Buffer ownership is scoped to the current project, pass and device.
#[derive(Clone)]
pub struct Procedure {
    program: ProcedureProgram,
    layout: ProcedureLayout,
    parameters: [[f32; 4]; PROCEDURE_PARAMETERS],
}

impl Procedure {
    /// Bind the fixed GPU layout and finite app constants to a compiled program.
    pub fn new(
        program: ProcedureProgram,
        layout: ProcedureLayout,
        parameters: [[f32; 4]; PROCEDURE_PARAMETERS],
    ) -> Option<Self> {
        parameters
            .iter()
            .flatten()
            .all(|value| value.is_finite())
            .then_some(Self {
                program,
                layout,
                parameters,
            })
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        let code = &self.program.0;
        size_of::<Bytecode>() + code.compute.len() + code.vertex.len() + code.pixel.len()
    }

    pub(crate) fn program_identity(&self) -> usize {
        Arc::as_ptr(&self.program.0) as usize
    }

    pub(crate) fn gpu_bytes(&self) -> u64 {
        u64::from(self.layout.bytes() + CONSTANT_BYTES)
    }
}

impl std::fmt::Debug for Procedure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Procedure")
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

struct Program {
    compute: ID3D11ComputeShader,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    _code: ProcedureProgram,
}

struct Storage {
    rw: ID3D11UnorderedAccessView,
    read: ID3D11ShaderResourceView,
    constants: ID3D11Buffer,
    time: Cell<Option<TimeSnapshot>>,
}

pub(in crate::native) struct ProcedureDraw {
    stages: Rc<Program>,
    storage: Rc<Storage>,
}

/// Index weak references only, so no pool can outlive its admitted plan generations.
#[derive(Default)]
pub(in crate::native) struct ProcedureCache {
    stages: HashMap<usize, Weak<Program>>,
    storage: HashMap<(ProjectEpoch, PassId, u32, u32), Weak<Storage>>,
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
    ) -> Result<ProcedureDraw> {
        let bytes = &procedure.program.0;
        let identity = procedure.program_identity();
        let stages = if let Some(program) = self.stages.get(&identity).and_then(Weak::upgrade) {
            program
        } else {
            let (mut compute, mut vertex, mut pixel) = (None, None, None);
            // SAFETY: FXC produced these stage-specific bytecode slices.
            unsafe {
                device.CreateComputeShader(&bytes.compute, None, Some(&mut compute))?;
                device.CreateVertexShader(&bytes.vertex, None, Some(&mut vertex))?;
                device.CreatePixelShader(&bytes.pixel, None, Some(&mut pixel))?;
            }
            let program = Rc::new(Program {
                compute: compute.ok_or_else(missing_output)?,
                vertex: vertex.ok_or_else(missing_output)?,
                pixel: pixel.ok_or_else(missing_output)?,
                _code: procedure.program.clone(),
            });
            self.stages.insert(identity, Rc::downgrade(&program));
            program
        };
        let layout = procedure.layout;
        let key = (project, pass, layout.elements, layout.stride);
        let storage = if let Some(storage) = self.storage.get(&key).and_then(Weak::upgrade) {
            storage
        } else {
            let storage = Rc::new(Storage::new(device, layout)?);
            self.storage.insert(key, Rc::downgrade(&storage));
            storage
        };
        Ok(ProcedureDraw { stages, storage })
    }
}

impl Storage {
    fn new(device: &ID3D11Device, layout: ProcedureLayout) -> Result<Self> {
        let (mut buffer, mut rw, mut read, mut constants) = (None, None, None, None);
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
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: CONSTANT_BYTES,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
        }
        Ok(Self {
            rw: rw.ok_or_else(missing_output)?,
            read: read.ok_or_else(missing_output)?,
            constants: constants.ok_or_else(missing_output)?,
            time: Cell::new(None),
        })
    }
}

impl Pipeline {
    pub(in crate::native) fn draw_procedure(
        &self,
        context: &ID3D11DeviceContext,
        output: &Texture,
        draw: &ProcedureDraw,
        procedure: &Procedure,
        time: TimeSnapshot,
    ) {
        let storage = &draw.storage;
        let previous = storage.time.get();
        let now = time.show_position().as_nanos();
        let reset = previous.is_none_or(|old| old.epoch() != time.epoch() || old.show_position().as_nanos() > now);
        let dt = if reset {
            0.0
        } else {
            (now.saturating_sub(previous.expect("initialized clock").show_position().as_nanos()) as f32 * 1.0e-9)
                .min(0.1)
        };
        let extent = output.descriptor.extent;
        let (width, height) = (extent.width() as f32, extent.height() as f32);
        let mut constants = [[0.0f32; 4]; 2 + PROCEDURE_PARAMETERS];
        constants[0] = [width, height, dt, u32::from(reset) as f32];
        constants[1] = [procedure.layout.elements as f32, now as f32 * 1.0e-9, 0.0, 0.0];
        constants[2..].copy_from_slice(&procedure.parameters);
        let binding = [Some(storage.constants.clone())];
        // SAFETY: all resources belong to this worker's immediate context. The buffer is
        // explicitly unbound for write/read transitions. The submission fence owns GPU use.
        unsafe {
            context.UpdateSubresource(&storage.constants, 0, None, constants.as_ptr().cast(), 0, 0);
            if reset || dt > 0.0 {
                context.CSSetShader(&draw.stages.compute, None);
                context.CSSetConstantBuffers(0, Some(&binding));
                context.CSSetUnorderedAccessViews(0, 1, Some([Some(storage.rw.clone())].as_ptr()), None);
                context.Dispatch(procedure.layout.elements.div_ceil(WORKGROUP), 1, 1);
                context.CSSetUnorderedAccessViews(0, 1, Some([None].as_ptr()), None);
                context.CSSetConstantBuffers(0, Some(&[None]));
                context.CSSetShader(None, None);
                storage.time.set(Some(time));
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
            context.PSSetConstantBuffers(0, Some(&binding));
            context.OMSetDepthStencilState(None, 0);
            context.OMSetBlendState(&self.source_over, None, u32::MAX);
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
            context.VSSetConstantBuffers(0, Some(&[None]));
            context.PSSetConstantBuffers(0, Some(&[None]));
            context.OMSetRenderTargets(None, None);
        }
    }
}
