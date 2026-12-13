//! A scratch UAV and one tightly packed staging buffer per in-flight timing slot.
//! Commands never map the instance pool. Read once after the frame completion event.

use std::cell::Cell;

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{Common::DXGI_FORMAT_UNKNOWN, DXGI_ERROR_WAS_STILL_DRAWING};
use windows::core::{Error, Result};

use super::{GpuSampleStatus, passes::CAPACITY};

type Values = [u32; 4];
const BYTES: u32 = size_of::<Values>() as u32;

pub(super) struct Counters {
    scratch: ID3D11Buffer,
    view: ID3D11UnorderedAccessView,
    staging: ID3D11Buffer,
    issued: Cell<usize>,
}

pub(super) struct Results {
    rows: [Values; CAPACITY],
    count: usize,
}

impl Results {
    pub(super) fn get(&self, index: usize) -> Option<Values> {
        (index < self.count).then(|| self.rows[index])
    }
}

impl Counters {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        let missing = || Error::from(E_FAIL);
        let mut scratch = None;
        let mut view = None;
        let mut staging = None;
        // SAFETY: the four structured elements exactly cover the scratch buffer.
        unsafe {
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: BYTES,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                    MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
                    StructureByteStride: 4,
                    ..Default::default()
                },
                None,
                Some(&mut scratch),
            )?;
            let scratch = scratch.ok_or_else(missing)?;
            device.CreateUnorderedAccessView(
                &scratch,
                Some(&D3D11_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_UNKNOWN,
                    ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D11_BUFFER_UAV {
                            FirstElement: 0,
                            NumElements: 4,
                            Flags: 0,
                        },
                    },
                }),
                Some(&mut view),
            )?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: BYTES * CAPACITY as u32,
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut staging),
            )?;
            Ok(Self {
                scratch,
                view: view.ok_or_else(missing)?,
                staging: staging.ok_or_else(missing)?,
                issued: Cell::new(0),
            })
        }
    }

    pub(super) fn reset(&mut self) {
        self.issued.set(0);
    }

    pub(super) fn dispatch(
        &self,
        context: &ID3D11DeviceContext,
        kernel: &ID3D11ComputeShader,
        instances: &ID3D11ShaderResourceView,
        constants: &ID3D11Buffer,
        elements: u32,
    ) {
        let index = self.issued.get();
        if index >= CAPACITY {
            return;
        }
        // SAFETY: the raster draw has released t0. Only the diagnostic buffer is
        // writable. The worker records the copy before the next clear on this context.
        unsafe {
            context.ClearUnorderedAccessViewUint(&self.view, &[0; 4]);
            context.CSSetConstantBuffers(0, Some(&[Some(constants.clone())]));
            context.CSSetShaderResources(0, Some(&[Some(instances.clone())]));
            context.CSSetUnorderedAccessViews(1, 1, Some([Some(self.view.clone())].as_ptr()), None);
            context.CSSetShader(kernel, None);
            context.Dispatch(elements.div_ceil(crate::procedure::WORKGROUP), 1, 1);
            context.CSSetShader(None, None);
            context.CSSetUnorderedAccessViews(1, 1, Some([None].as_ptr()), None);
            context.CSSetShaderResources(0, Some(&[None]));
            context.CSSetConstantBuffers(0, Some(&[None]));
            context.CopySubresourceRegion(&self.staging, 0, index as u32 * BYTES, 0, 0, &self.scratch, 0, None);
        }
        self.issued.set(index + 1);
    }

    pub(super) fn collect(&self, context: &ID3D11DeviceContext) -> std::result::Result<Results, GpuSampleStatus> {
        let count = self.issued.get();
        let mut result = Results {
            rows: [[0; 4]; CAPACITY],
            count,
        };
        if count == 0 {
            return Ok(result);
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: called only for a completed batch on the owning immediate context.
        // Only the contiguous prefix initialized by this batch is read.
        unsafe {
            context
                .Map(
                    &self.staging,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&mut mapped),
                )
                .map_err(|error| {
                    if error.code() == DXGI_ERROR_WAS_STILL_DRAWING {
                        GpuSampleStatus::Uncollected
                    } else {
                        GpuSampleStatus::Failed {
                            hresult: error.code().0,
                        }
                    }
                })?;
            std::ptr::copy_nonoverlapping(mapped.pData.cast::<Values>(), result.rows.as_mut_ptr(), count);
            context.Unmap(&self.staging, 0);
        }
        Ok(result)
    }
}
