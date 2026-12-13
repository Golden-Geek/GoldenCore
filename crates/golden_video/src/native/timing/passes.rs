//! Optional command brackets use the enclosing frame's clock and completion event.
use std::cell::Cell;

use windows::Win32::Graphics::Direct3D11::{D3D11_QUERY_TIMESTAMP, ID3D11Device, ID3D11DeviceContext, ID3D11Query};
use windows::Win32::Graphics::Direct3D11::{ID3D11Buffer, ID3D11ComputeShader, ID3D11ShaderResourceView};

use super::{DiagnosticEvent, GpuPassCoverage, GpuPassTrace, GpuSampleStatus, GpuTrace, GpuWork, Recorder, gpu};
use super::{GpuStage, counters::Counters};

// Per in-flight renderer submission. Excess passes keep rendering and count as missing.
pub(super) const CAPACITY: usize = 96;

struct Pair {
    begin: ID3D11Query,
    end: ID3D11Query,
    work: Cell<Option<GpuWork>>,
}

pub(crate) struct PassQueries {
    pairs: Box<[Pair]>,
    counters: Result<Counters, GpuSampleStatus>,
    unavailable: Cell<Option<(u32, GpuSampleStatus)>>,
    failure: Option<GpuSampleStatus>,
    requested: Cell<u32>,
}

pub(crate) struct Span<'a> {
    context: &'a ID3D11DeviceContext,
    end: &'a ID3D11Query,
}

impl Drop for Span<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard owns the end marker for the unique slot selected at entry.
        unsafe { self.context.End(self.end) };
    }
}

impl PassQueries {
    pub(super) fn new(device: &ID3D11Device) -> Self {
        let mut pairs = Vec::with_capacity(CAPACITY);
        let mut failure = None;
        for _ in 0..CAPACITY {
            let pair = || -> windows::core::Result<Pair> {
                Ok(Pair {
                    begin: gpu::query(device, D3D11_QUERY_TIMESTAMP)?,
                    end: gpu::query(device, D3D11_QUERY_TIMESTAMP)?,
                    work: Cell::new(None),
                })
            };
            match pair() {
                Ok(pair) => pairs.push(pair),
                Err(error) => {
                    failure = Some(GpuSampleStatus::Failed {
                        hresult: error.code().0,
                    });
                    break;
                }
            }
        }
        Self {
            pairs: pairs.into_boxed_slice(),
            counters: Counters::new(device).map_err(|error| GpuSampleStatus::Failed {
                hresult: error.code().0,
            }),
            failure,
            unavailable: Cell::new(None),
            requested: Cell::new(0),
        }
    }

    pub(super) fn reset(&mut self) {
        self.requested.set(0);
        self.unavailable.set(None);
        if let Ok(counters) = &mut self.counters {
            counters.reset();
        }
    }

    // A failed kernel has no timestamp or readback slot. Track the missing
    // request separately so later valid pairs still use contiguous indices.
    pub(crate) fn counter_unavailable(&self, hresult: i32) {
        let (count, status) = self
            .unavailable
            .get()
            .unwrap_or((0, GpuSampleStatus::Failed { hresult }));
        self.unavailable.set(Some((count.saturating_add(1), status)));
    }

    pub(crate) fn counters(
        &self,
        context: &ID3D11DeviceContext,
        work: GpuWork,
        kernel: &ID3D11ComputeShader,
        instances: &ID3D11ShaderResourceView,
        constants: &ID3D11Buffer,
        elements: u32,
    ) {
        if let Some(_span) = self.span(context, work)
            && let Ok(batch) = &self.counters
        {
            batch.dispatch(context, kernel, instances, constants, elements);
        }
    }

    pub(crate) fn span<'a>(&'a self, context: &'a ID3D11DeviceContext, work: GpuWork) -> Option<Span<'a>> {
        let index = self.requested.get();
        self.requested.set(index.saturating_add(1));
        let pair = self.pairs.get(index as usize)?;
        pair.work.set(Some(work));
        // SAFETY: queries are unique within this renderer batch and reused only after completion.
        unsafe { context.End(&pair.begin) };
        Some(Span {
            context,
            end: &pair.end,
        })
    }

    pub(super) fn missing(&self, status: GpuSampleStatus) -> GpuPassCoverage {
        GpuPassCoverage {
            requested: self
                .requested
                .get()
                .saturating_add(self.unavailable.get().map_or(0, |(count, _)| count)),
            recorded: 0,
            status,
        }
    }

    // Only called after actual completion and after the frame timestamps are available.
    // A missing detail result never holds the frame slot open or causes a retry loop.
    pub(super) fn collect(
        &self,
        context: &ID3D11DeviceContext,
        frame: &GpuTrace,
        recorder: &Recorder,
    ) -> GpuPassCoverage {
        if frame.status != GpuSampleStatus::Valid {
            return self.missing(frame.status);
        }
        let status = self
            .failure
            .or_else(|| self.unavailable.get().map(|(_, status)| status));
        let mut coverage = self.missing(status.unwrap_or(GpuSampleStatus::Valid));
        let mut previous = frame.begin.unwrap();
        let counters = self
            .counters
            .as_ref()
            .map_err(|e| *e)
            .and_then(|batch| batch.collect(context));
        let mut next = 0;
        for (index, pair) in self.pairs.iter().take(self.requested.get() as usize).enumerate() {
            let work = pair.work.get().expect("issued query pair");
            // Advance independently of timestamp validity so a bad pair cannot shift
            // later results to the wrong camera or pool.
            let values = if matches!(
                work,
                GpuWork::Render {
                    stage: GpuStage::Counters(_),
                    ..
                }
            ) {
                let i = next;
                next += 1;
                counters
                    .as_ref()
                    .map_err(|e| *e)
                    .and_then(|r| r.get(i).ok_or(GpuSampleStatus::Invalid))
                    .map(Some)
            } else {
                Ok(None)
            };
            // SAFETY: timestamp query payloads are u64. Both reads use DONOTFLUSH.
            let read = |q| match unsafe { gpu::read::<u64>(context, q) } {
                Ok(Some(tick)) => Ok(tick),
                Ok(None) => Err(GpuSampleStatus::Uncollected),
                Err(error) => Err(GpuSampleStatus::Failed {
                    hresult: error.code().0,
                }),
            };
            let result = read(&pair.begin).and_then(|begin| {
                let end = read(&pair.end)?;
                validate(frame, work, previous, begin, end)?;
                Ok((begin, end, values?))
            });
            match result {
                Ok((begin, end, counters)) => {
                    recorder.push(DiagnosticEvent::GpuPass(GpuPassTrace {
                        token: frame.token,
                        counters,
                        ordinal: index as u32,
                        work,
                        begin,
                        end,
                    }));
                    coverage.recorded += 1;
                    previous = end;
                }
                Err(status) if coverage.status == GpuSampleStatus::Valid => coverage.status = status,
                Err(_) => {}
            }
        }
        coverage
    }
}

pub(super) fn validate(
    frame: &GpuTrace,
    work: GpuWork,
    previous: u64,
    begin: u64,
    end: u64,
) -> Result<(), GpuSampleStatus> {
    let (Some(start), Some(inputs), Some(render), Some(finish)) = (
        frame.begin,
        frame.renderer_inputs_end,
        frame.renderer_render_end,
        frame.end,
    ) else {
        return Err(GpuSampleStatus::Invalid);
    };
    let (first, last) = match work {
        GpuWork::Render { .. } => (inputs, render),
        GpuWork::Convert(..) | GpuWork::Deliver(..) => (render, finish),
    };
    if start <= inputs
        && inputs <= render
        && render <= finish
        && first.max(previous) <= begin
        && begin <= end
        && end <= last
    {
        Ok(())
    } else {
        Err(GpuSampleStatus::Invalid)
    }
}
