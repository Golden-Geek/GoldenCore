use std::num::NonZeroUsize;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use uuid::Uuid;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, ID3D11Buffer, ID3D11ComputeShader,
};

use super::super::*;
use crate::native::{adapters, completion::EventCompletion, device::Device, texture::Texture};
use crate::runtime::{CompletionToken, DeviceGeneration};
use crate::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};

struct Drain<'a> {
    device: &'a Device,
    completion: &'a mut EventCompletion,
    timing: &'a mut GpuTiming,
    generation: DeviceGeneration,
    submitted: u64,
}

// Each dispatch adds 16 to each counter per workgroup. Unequal dispatches catch
// stale UAV contents or a staging offset associated with the wrong pass.
fn counter_fixture(device: &Device) -> (ID3D11ComputeShader, ID3D11Buffer, Texture) {
    let program = crate::procedure::ProcedureProgram::compile_hlsl(
        r#"
        RWStructuredBuffer<uint> counts : register(u1);
        [numthreads(64,1,1)] void advance(uint index : SV_GroupIndex) {
            InterlockedAdd(counts[index & 3], 1);
        }
        float4 vertex() : SV_Position { return float4(0, 0, 0, 1); }
        float4 pixel() : SV_Target { return 0; }
    "#,
    )
    .unwrap();
    let mut shader = None;
    let mut constants = None;
    // SAFETY: the test kernel is compiled above. Its unused b0 has the minimum aligned size.
    unsafe {
        device
            .device
            .CreateComputeShader(&program.d3d11().unwrap().compute, None, Some(&mut shader))
            .unwrap();
        device
            .device
            .CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )
            .unwrap();
    }
    let source = Texture::new(
        &device.device,
        TextureDescriptor {
            extent: Extent2D::new(1, 1).unwrap(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
    )
    .unwrap();
    (shader.unwrap(), constants.unwrap(), source)
}

#[test]
#[ignore = "requires hardware D3D11"]
fn hardware_pass_queries_bound_work_and_reset_only_on_completed_submissions() {
    let adapter = adapters().unwrap().into_iter().find(|a| !a.software).unwrap().id;
    let device = Device::new(adapter).unwrap();
    let recorder = Recorder::new(DiagnosticsConfig {
        capacity: NonZeroUsize::new(256).unwrap(),
    });
    let mut timing = GpuTiming::new(&device.device, recorder.clone(), DiagnosticContext::Renderer);
    timing.enable_passes(&device.device);
    let mut completion = EventCompletion::new(&device).unwrap();
    let generation = DeviceGeneration::new(Uuid::new_v4(), 1);
    let mut drain = Drain {
        device: &device,
        completion: &mut completion,
        timing: &mut timing,
        generation,
        submitted: 0,
    };
    let target = crate::TextureId::new(7).unwrap();
    let capacity = passes::CAPACITY as u32;
    let (shader, constants, source) = counter_fixture(&device);
    for (serial, requested) in [(1, capacity + 9), (2, 2), (3, 6), (4, 0)] {
        let token = CompletionToken {
            device: generation,
            serial,
        };
        drain.submitted = serial;
        {
            let _completion = drain.completion.begin(&device, token);
            let mut scope = drain.timing.begin(&device.context, token);
            scope.inputs_complete();
            if serial == 3 {
                scope.passes().unwrap().counter_unavailable(-7);
                scope.passes().unwrap().counter_unavailable(-8);
            }
            for index in 1..requested {
                let work = GpuWork::Render {
                    pass: crate::PassId::new(index as u64).unwrap(),
                    target,
                    width: 8,
                    height: 8,
                    stage: if index % 2 == 1 {
                        GpuStage::Counters(target)
                    } else {
                        GpuStage::Lighting
                    },
                };
                let queries = scope.passes().unwrap();
                if index % 2 == 1 {
                    queries.counters(&device.context, work, &shader, &source.srv, &constants, index * 64);
                } else {
                    let span = queries.span(&device.context, work);
                    assert_eq!(span.is_some(), index <= capacity);
                }
            }
            scope.render_complete();
            if requested > 0 {
                let work = GpuWork::Convert(crate::OutputId::new(2).unwrap(), target);
                let _span = scope.passes().unwrap().span(&device.context, work);
            }
        }
        drain.timing.poll(
            &device.context,
            CompletionToken {
                device: DeviceGeneration::new(Uuid::new_v4(), 1),
                serial,
            },
        );
        assert_eq!(recorder.snapshot().queued, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while recorder.snapshot().queued == 0 {
            let completed = drain.completion.completed(&device, generation).unwrap();
            drain.timing.poll(&device.context, completed);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut rows = Vec::new();
        recorder.drain(&mut rows, NonZeroUsize::new(256).unwrap());
        let DiagnosticEvent::Gpu(frame) = rows.pop().unwrap() else {
            panic!("missing frame")
        };
        assert_eq!(frame.token, token);
        assert_eq!(frame.status, GpuSampleStatus::Valid);
        let recorded = requested.min(capacity);
        assert_eq!(
            frame.passes,
            Some(GpuPassCoverage {
                requested: if serial == 3 { requested + 2 } else { requested },
                recorded,
                status: if serial == 3 {
                    GpuSampleStatus::Failed { hresult: -7 }
                } else {
                    GpuSampleStatus::Valid
                }
            })
        );
        assert_eq!(rows.len(), recorded as usize);
        for (index, row) in rows.into_iter().enumerate() {
            let DiagnosticEvent::GpuPass(pass) = row else {
                panic!("missing interval")
            };
            assert_eq!(pass.token, token);
            assert_eq!(pass.ordinal as usize, index);
            let expected = (index % 2 == 0 && index + 1 < requested as usize).then_some([16 * (index as u32 + 1); 4]);
            assert_eq!(pass.counters, expected);
            assert!(pass.begin <= pass.end);
            assert_eq!(
                matches!(pass.work, GpuWork::Convert(..)),
                index + 1 == requested as usize
            );
        }
    }
    assert_eq!(recorder.snapshot().dropped_full, 0);
}

impl Drop for Drain<'_> {
    fn drop(&mut self) {
        while !self.device.removed() {
            if let Ok(done) = self.completion.completed(self.device, self.generation) {
                self.timing.poll(&self.device.context, done);
                if done.serial >= self.submitted {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
#[ignore = "requires hardware D3D11"]
fn hardware_diagnostics_queries_keep_two_slots_and_collect_exact_completed_context_tokens() {
    let (done, stop) = mpsc::channel();
    std::thread::spawn(move || {
        if matches!(
            stop.recv_timeout(Duration::from_secs(60)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            eprintln!("owned diagnostic query test exceeded 60 seconds");
            std::process::exit(1);
        }
    });
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap()
        .id;
    let device = Device::new(adapter).unwrap();
    let texture = Texture::new(
        &device.device,
        TextureDescriptor {
            extent: Extent2D::new(8, 8).unwrap(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
    )
    .unwrap();
    let recorder = Recorder::new(DiagnosticsConfig {
        capacity: NonZeroUsize::new(16).unwrap(),
    });
    let mut timing = GpuTiming::new(
        &device.device,
        recorder.clone(),
        DiagnosticContext::FixtureProducer { id: Uuid::nil() },
    );
    let mut completion = EventCompletion::new(&device).unwrap();
    let generation = DeviceGeneration::new(Uuid::new_v4(), 1);
    let mut drain = Drain {
        device: &device,
        completion: &mut completion,
        timing: &mut timing,
        generation,
        submitted: 0,
    };
    let cpu = CpuScope::new(&recorder);
    for serial in 1..=2 {
        drain.submitted = serial;
        let token = CompletionToken {
            device: generation,
            serial,
        };
        let _completion = drain.completion.begin(&device, token);
        let _timing = drain.timing.begin(&device.context, token);
        // SAFETY: this test owns the context and target; no pixel readback is performed.
        unsafe {
            device
                .context
                .ClearRenderTargetView(&texture.rtv, &[0.0, 1.0, 0.0, 1.0]);
        }
    }
    drop(drain.timing.begin(
        &device.context,
        CompletionToken {
            device: generation,
            serial: 3,
        },
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let completed = drain.completion.completed(&device, generation).unwrap();
        drain.timing.poll(&device.context, completed);
        if completed.serial == 2 && recorder.snapshot().written >= 3 {
            break;
        }
        assert!(Instant::now() < deadline, "finite diagnostic query drain");
        std::thread::sleep(Duration::from_millis(1));
    }
    let measured = cpu.finish();
    assert!(measured.wall.is_some_and(|wall| wall.end >= wall.begin));
    assert!(measured.thread_cpu.is_some());
    let mut rows = Vec::new();
    recorder.drain(&mut rows, NonZeroUsize::new(16).unwrap());
    let gpu = rows
        .iter()
        .map(|row| match row {
            DiagnosticEvent::Gpu(row) => *row,
            _ => unreachable!(),
        })
        .collect::<Vec<_>>();
    assert_eq!(gpu.len(), 3);
    assert!(
        gpu.iter()
            .any(|row| row.token.serial == 3 && row.status == GpuSampleStatus::PoolBusy)
    );
    for serial in 1..=2 {
        let row = gpu.iter().find(|row| row.token.serial == serial).unwrap();
        assert_eq!(row.token.device, generation);
        assert_eq!(row.context, DiagnosticContext::FixtureProducer { id: Uuid::nil() });
        assert_eq!(row.status, GpuSampleStatus::Valid);
        assert!(row.frequency.is_some_and(|frequency| frequency > 0));
        assert!(row.begin.zip(row.end).is_some_and(|(begin, end)| end >= begin));
        assert_eq!((row.renderer_inputs_end, row.renderer_render_end), (None, None));
    }
    assert_eq!(recorder.snapshot().dropped_full, 0);
    drop(drain);
    done.send(()).unwrap();
}

#[test]
#[ignore = "requires hardware D3D11"]
fn hardware_renderer_stage_markers_require_ordered_complete_scopes_and_reset_on_reuse() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap()
        .id;
    let device = Device::new(adapter).unwrap();
    let texture = Texture::new(
        &device.device,
        TextureDescriptor {
            extent: Extent2D::new(8, 8).unwrap(),
            format: PixelFormat::Rgba8Unorm,
            color_encoding: ColorEncoding::Linear,
            alpha_mode: AlphaMode::Premultiplied,
        },
    )
    .unwrap();
    let recorder = Recorder::new(DiagnosticsConfig {
        capacity: NonZeroUsize::new(8).unwrap(),
    });
    let mut timing = GpuTiming::new(&device.device, recorder.clone(), DiagnosticContext::Renderer);
    let mut completion = EventCompletion::new(&device).unwrap();
    let generation = DeviceGeneration::new(Uuid::new_v4(), 1);
    let mut drain = Drain {
        device: &device,
        completion: &mut completion,
        timing: &mut timing,
        generation,
        submitted: 0,
    };
    for serial in 1..=5 {
        let token = CompletionToken {
            device: generation,
            serial,
        };
        drain.submitted = serial;
        {
            let _completion = drain.completion.begin(&device, token);
            let mut scope = drain.timing.begin(&device.context, token);
            // SAFETY: finite owned texture on this same context, between prepared timestamps.
            unsafe {
                device
                    .context
                    .ClearRenderTargetView(&texture.rtv, &[0.1, 0.2, 0.3, 1.0])
            };
            match serial {
                1 | 5 => {
                    scope.inputs_complete();
                    scope.render_complete();
                }
                2 => scope.inputs_complete(),
                3 => {
                    scope.render_complete();
                    scope.inputs_complete();
                }
                4 => {
                    scope.inputs_complete();
                    scope.inputs_complete();
                    scope.render_complete();
                }
                _ => unreachable!(),
            }
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let completed = drain.completion.completed(&device, generation).unwrap();
            drain.timing.poll(&device.context, completed);
            if completed.serial == serial && recorder.snapshot().written == serial {
                break;
            }
            assert!(Instant::now() < deadline, "finite stage query completion");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let mut rows = Vec::new();
    recorder.drain(&mut rows, NonZeroUsize::new(8).unwrap());
    assert_eq!(rows.len(), 5);
    for event in rows {
        let DiagnosticEvent::Gpu(row) = event else {
            panic!("expected GPU row")
        };
        assert_eq!(row.status, GpuSampleStatus::Valid);
        assert_eq!(row.token.device, generation);
        if matches!(row.token.serial, 1 | 5) {
            let inputs = row.renderer_inputs_end.expect("complete input stage");
            let render = row.renderer_render_end.expect("complete rendering stage");
            assert!(row.begin.unwrap() <= inputs && inputs <= render && render <= row.end.unwrap());
            assert_eq!(
                (inputs - row.begin.unwrap()) + (render - inputs) + (row.end.unwrap() - render),
                row.end.unwrap() - row.begin.unwrap()
            );
        } else {
            assert_eq!((row.renderer_inputs_end, row.renderer_render_end), (None, None));
        }
    }
    assert_eq!(recorder.snapshot().dropped_full, 0);
}
