use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use golden_io::PayloadPool;
use golden_time::{Clock, MonotonicTime, PlaybackRate, RationalRate, ShowPosition, TimeAuthority, TimeError};

use crate::OutputId;
use crate::native::tests::window::OwnedWindow;
use crate::native::{
    D3d11Config, D3d11Control, DiagnosticDelivery, DiagnosticEvent, DiagnosticsConfig, InputLimits, OutputAttachment,
    OutputBinding, SpoutProbe, adapters,
};
use crate::plan::{RegionPlacement, RenderPlan, UnitRect};
use crate::runtime::backend::Backend;
use crate::runtime::{CompletionToken, DeviceGeneration, LatePolicy, PlanActivation, VideoRuntime};

use super::super::D3d11Backend;

struct Running(Option<VideoRuntime>);
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            let retired = runtime.retirement();
            runtime.close();
            drop(runtime);
            while !retired.wait(Duration::from_millis(20)) {}
        }
    }
}

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "presentation did not advance independently of the minute-long media deadline"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "requires a hardware D3D11 adapter"]
fn hardware_output_attachments_keep_the_device_clock_and_peer_output_alive() {
    let adapter = adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let placement = RegionPlacement::new(UnitRect::FULL, UnitRect::FULL).unwrap();
    let compiled = super::presentation::scene(&placement);
    let extent = compiled.passes()[0].descriptor.extent;
    let (first, first_frames) = crate::readback::readback_channel();
    let (second, second_frames) = crate::readback::readback_channel();
    let primary = compiled.outputs()[0].id;
    let attached = compiled.outputs()[1].id;
    let rate = RationalRate::new(60, 1).unwrap();
    let mut config = super::startup::config();
    config.frame_rate = rate;
    config.plan_limits.max_passes = 4;
    config.plan_limits.max_outputs = 2;
    config.plan_limits.max_dependencies = 8;
    let mut running = Running(Some(
        VideoRuntime::spawn_d3d11(
            config,
            D3d11Config {
                diagnostics: None,
                adapter: adapter.id,
                outputs: vec![OutputBinding::Readback {
                    id: primary,
                    extent,
                    frames: first,
                }],
                output_rates: Vec::new(),
                inputs: InputLimits::default(),
            },
        )
        .unwrap(),
    ));
    let runtime = running.0.as_mut().unwrap();
    let clock = Arc::new(FrameClock(AtomicU64::new(0)));
    let startup_epoch = runtime.read_time().unwrap().epoch();
    runtime
        .replace_clock(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL)
        .unwrap();
    wait(|| runtime.read_time().unwrap().epoch() != startup_epoch);
    let epoch = runtime.read_time().unwrap().epoch();
    let publish = |runtime: &mut VideoRuntime, count| {
        runtime
            .submit_plan(
                runtime.project_epoch(),
                RenderPlan {
                    passes: compiled.passes().to_vec(),
                    outputs: compiled.outputs()[..count].to_vec(),
                    ..Default::default()
                },
                PlanActivation::NextFrame(epoch),
                LatePolicy::Activate,
            )
            .unwrap();
    };
    publish(runtime, 1);
    let first_frame = first_frames.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(runtime.snapshot().frames_submitted, 1);
    let initial_device = runtime.snapshot().resources.unwrap().last_submitted.device;
    let binding = OutputBinding::Readback {
        id: attached,
        extent,
        frames: second,
    };
    runtime
        .replace_d3d11_outputs(vec![OutputAttachment::new(binding, rate)])
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    publish(runtime, 2);
    wait(|| runtime.snapshot().prepared);
    clock.0.store(16_666_667, Ordering::Release);
    runtime.wake();
    let peer = first_frames.recv_timeout(Duration::from_secs(5)).unwrap();
    let new = second_frames.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_ne!(first_frame.plan, peer.plan);
    assert_eq!(peer.plan, new.plan);
    assert_eq!(peer.submission, new.submission);
    runtime
        .replace_d3d11_outputs(Vec::new())
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    clock.0.store(33_333_334, Ordering::Release);
    runtime.wake();
    let still_running = first_frames.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(still_running.plan, peer.plan);
    assert_eq!(runtime.read_time().unwrap().epoch(), epoch);
    assert_eq!(
        runtime.snapshot().resources.unwrap().last_submitted.device,
        initial_device
    );
    assert_eq!(runtime.snapshot().frames_submitted, 3);
}

#[test]
#[ignore = "explicit hardware D3D11 cached-presentation/slow-media pixels and independent-output acceptance on both adapters"]
fn hardware_live_presentation_wakes_between_media_frames_without_resubmitting_an_independent_output() {
    let (done, stop) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if matches!(
            stop.recv_timeout(Duration::from_secs(45)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            eprintln!("owned redraw test watchdog expired");
            std::process::exit(1);
        }
    });
    let hardware: Vec<_> = adapters()
        .unwrap()
        .into_iter()
        .filter(|adapter| !adapter.software)
        .collect();
    assert!(!hardware.is_empty());
    for adapter in hardware {
        let placement = RegionPlacement::new(UnitRect::FULL, UnitRect::FULL).unwrap();
        let compiled = super::presentation::scene(&placement);
        let descriptor = compiled.passes()[0].descriptor;
        let mut config = super::startup::config();
        config.frame_rate = RationalRate::new(1, 60).unwrap();
        config.plan_limits.max_passes = 4;
        config.plan_limits.max_outputs = 2;
        config.plan_limits.max_dependencies = 8;
        let names = [
            format!("GoldenRedraw-{}-view", uuid::Uuid::new_v4()),
            format!("GoldenRedraw-{}-peer", uuid::Uuid::new_v4()),
        ];
        let control = D3d11Control::default();
        let mut running = Running(Some(
            VideoRuntime::spawn_d3d11_with_control(
                config,
                D3d11Config {
                    output_rates: Vec::new(),
                    diagnostics: None,
                    adapter: adapter.id,
                    inputs: InputLimits::default(),
                    outputs: names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| OutputBinding::Spout {
                            id: OutputId::new(i as u64 + 1).unwrap(),
                            name: name.clone(),
                            descriptor,
                        })
                        .collect(),
                },
                control.clone(),
            )
            .unwrap(),
        ));
        let runtime = running.0.as_mut().unwrap();
        runtime
            .submit_plan(
                runtime.project_epoch(),
                RenderPlan {
                    passes: compiled.passes().to_vec(),
                    outputs: compiled.outputs().to_vec(),
                    ..Default::default()
                },
                PlanActivation::NextFrame(runtime.read_time().unwrap().epoch()),
                LatePolicy::Activate,
            )
            .unwrap();
        wait(|| {
            runtime.snapshot().frames_submitted == 1
                && control
                    .output_snapshots()
                    .iter()
                    .all(|output| output.accepted_frames == 1)
                && control.output_snapshots().len() == 2
        });
        let first = runtime.snapshot();
        let allocations = control.snapshot().created_textures;
        let initial = control.output_snapshots();
        for step in 0..24 {
            let columns = if step % 2 == 0 { 2 } else { 3 };
            let before = control.output_snapshots()[0].accepted_frames;
            assert!(placement.update(
                UnitRect {
                    width: columns as f32 / 4.0,
                    ..UnitRect::FULL
                },
                UnitRect::FULL
            ));
            wait(|| control.output_snapshots()[0].accepted_frames > before);
            // Readiness probes capture one image. A fresh bounded probe is required for
            // each expected image; reusing it would keep comparing the first snapshot.
            let mut view = SpoutProbe::new(
                &names[0],
                adapter.id,
                PayloadPool::new("redraw-view", 3, 65536).unwrap(),
            )
            .unwrap();
            let mut peer = SpoutProbe::new(
                &names[1],
                adapter.id,
                PayloadPool::new("redraw-peer", 3, 65536).unwrap(),
            )
            .unwrap();
            wait(|| {
                view.capture_pixels().unwrap().is_some_and(|image| {
                    image
                        .pixels()
                        .iter()
                        .enumerate()
                        .all(|(index, pixel)| *pixel == if index % 4 < columns { [255, 0, 0, 255] } else { [0; 4] })
                })
            });
            wait(|| {
                peer.capture_pixels()
                    .unwrap()
                    .is_some_and(|image| image.pixels() == [[0, 255, 0, 255]; 16])
            });
            assert_eq!(
                runtime.snapshot().frames_submitted,
                1,
                "redraw does not advance the media frame counter"
            );
            assert_eq!(
                control.output_snapshots()[1].accepted_frames,
                initial[1].accepted_frames,
                "independent output is not resubmitted"
            );
            assert_eq!(
                control.snapshot().created_textures,
                allocations,
                "redraw reuses admitted textures"
            );
            assert_eq!(
                runtime.snapshot().resources.unwrap().active,
                first.resources.unwrap().active
            );
            assert_eq!(
                runtime.snapshot().last_frame.unwrap().completion,
                first.last_frame.unwrap().completion
            );
        }
        let deliveries = control.output_snapshots()[0].accepted_frames;
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(
            control.output_snapshots()[0].accepted_frames,
            deliveries,
            "unchanged idle geometry does not keep redrawing"
        );
        eprintln!(
            "presentation adapter {:?} {}:24 cached redraws/pixels, unchanged one media frame/peer, stable allocations",
            adapter.id, adapter.description
        );
        drop(running);
        assert!(control.output_snapshots().is_empty());
    }
    done.send(()).unwrap();
}

#[derive(Default)]
struct FrameClock(AtomicU64);

impl Clock for FrameClock {
    fn now(&self) -> Result<MonotonicTime, TimeError> {
        Ok(MonotonicTime::from_nanos(self.0.load(Ordering::Relaxed)))
    }
}

#[test]
#[ignore = "requires Windows hardware D3D11, Spout and an owned native window"]
fn hardware_output_demand_skips_hidden_and_slower_passes_and_restores_current_pixels() {
    let hardware: Vec<_> = adapters()
        .unwrap()
        .into_iter()
        .filter(|adapter| !adapter.software)
        .collect();
    assert!(!hardware.is_empty());
    for adapter in hardware {
        let window = OwnedWindow::new();
        let placement = RegionPlacement::new(UnitRect::FULL, UnitRect::FULL).unwrap();
        let plan = super::presentation::scene(&placement);
        let slow = plan.outputs()[0].id;
        let fast = plan.outputs()[1].id;
        let descriptor = plan.passes()[0].descriptor;
        let control = D3d11Control::default();
        let generation = DeviceGeneration::new(uuid::Uuid::new_v4(), 1);
        let mut backend = D3d11Backend::new(
            D3d11Config {
                adapter: adapter.id,
                inputs: InputLimits::default(),
                diagnostics: Some(DiagnosticsConfig {
                    capacity: NonZeroUsize::new(128).unwrap(),
                }),
                outputs: vec![
                    OutputBinding::Window {
                        id: slow,
                        window: window.target(),
                        extent: descriptor.extent,
                    },
                    OutputBinding::Spout {
                        id: fast,
                        name: format!("GoldenDemand-{}", uuid::Uuid::new_v4()),
                        descriptor,
                    },
                ],
                output_rates: vec![
                    (slow, RationalRate::new(30, 1).unwrap()),
                    (fast, RationalRate::new(60, 1).unwrap()),
                ],
            },
            control.clone(),
            generation,
        );
        backend.initialize().unwrap();
        let resources = backend
            .prepare(&plan, super::generation(&backend, &plan, generation))
            .unwrap();
        let clock = Arc::new(FrameClock::default());
        let mut authority =
            TimeAuthority::new(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
        let mut frame = |index: u64, presentation: bool, work, expected: &[(OutputId, DiagnosticDelivery)]| {
            clock.0.store(index * 16_666_667, Ordering::Relaxed);
            let time = authority.sample().unwrap();
            let token = CompletionToken {
                device: generation,
                serial: index + 1,
            };
            if presentation {
                backend.present(&resources, &plan, token, time).unwrap();
            } else {
                backend.submit(&resources, &plan, token, time).unwrap();
            }
            wait(|| backend.completion().unwrap().serial >= token.serial);
            let mut rows = Vec::new();
            control.drain_diagnostics(&mut rows, NonZeroUsize::new(128).unwrap());
            let mut delivered = Vec::new();
            let mut done = None;
            for row in rows {
                match row {
                    DiagnosticEvent::Output(row) if row.token == token => delivered.push((row.output, row.outcome)),
                    DiagnosticEvent::FrameCpu(row) if row.token == token => {
                        done = Some((row.rendered_passes, row.reused_passes));
                    }
                    _ => {}
                }
            }
            assert_eq!(done, Some(work), "pass demand at frame {index}");
            assert_eq!(delivered, expected, "output delivery at frame {index}");
        };

        let fast_only = [(fast, DiagnosticDelivery::Accepted)];
        let hidden = [
            (slow, DiagnosticDelivery::Unavailable),
            (fast, DiagnosticDelivery::Accepted),
        ];
        window.set_visible(false);
        frame(0, false, (1, 0), &hidden);
        frame(1, false, (0, 1), &fast_only);
        assert!(placement.update(
            UnitRect {
                width: 0.5,
                ..UnitRect::FULL
            },
            UnitRect::FULL
        ));
        frame(2, false, (0, 1), &hidden);
        window.set_visible(true);
        frame(3, false, (0, 1), &fast_only);
        frame(4, true, (3, 0), &[(slow, DiagnosticDelivery::Accepted)]);
        frame(5, false, (0, 1), &fast_only);

        let native = backend.native.as_ref().unwrap();
        let source = &resources.textures[&plan.outputs()[0].source];
        let pixels = crate::native::tests::pixels::readback(&native.device, source);
        assert!(
            pixels
                .iter()
                .enumerate()
                .all(|(index, pixel)| { *pixel == if index % 4 < 2 { [255, 0, 0, 255] } else { [0; 4] } })
        );
        eprintln!(
            "{}: 30/60 Hz demand, hidden/restore, fresh half-width pixels",
            adapter.description
        );
    }
}
