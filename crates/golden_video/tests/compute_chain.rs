#![cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]

#[cfg(feature = "extensions")]
#[path = "fixtures/compute_extension.rs"]
mod extension;

use std::num::NonZeroUsize;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use golden_time::{Clock, MonotonicTime, PlaybackRate, ShowPosition, TimeAuthority, TimeError, TimeSnapshot};
use golden_video::compute::{
    ComputeDefinition, ComputeFormat, ComputePass, ComputeProgram, ComputeProgress, ComputeResource,
};

use golden_video::compute::ComputeInvocation;
use golden_video::plan::{PlanError, PlanLimits, PlanOutput, RenderOperation, RenderPass, RenderPlan, SampleFilter};
use golden_video::readback::{ReadbackFrame, ReadbackSink, readback_channel};
use golden_video::runtime::{
    FailureCode, GenerationInfo, LatePolicy, NullConfig, OutcomeKind, PlanActivation, PlanIdentity, RequestId,
    ResourceLimits, RuntimeConfig, VideoRuntime,
};
use golden_video::{OutputId, PassId, TextureId};

const SOURCE: &str = include_str!("fixtures/slime.wgsl");
const SIDE: u32 = 32;
const OUTPUT: usize = 4;
const RESOURCE_BYTES: u64 = 64 * 16 + 4 * (SIDE as u64 * SIDE as u64 * 4) + 16;

fn definition() -> ComputeDefinition {
    let texture = |format| ComputeResource::Texture {
        width: SIDE,
        height: SIDE,
        format,
    };
    let pass = |entry: &str, workgroups, bindings: &[(u32, usize)]| ComputePass {
        entry: entry.into(),
        workgroups,
        bindings: bindings.iter().copied().collect(),
    };
    ComputeDefinition {
        resources: vec![
            ComputeResource::StorageBuffer { bytes: 64 * 16 },
            ComputeResource::StorageBuffer { bytes: SIDE * SIDE * 4 },
            texture(ComputeFormat::R32Float),
            texture(ComputeFormat::R32Float),
            texture(ComputeFormat::Rgba8Unorm),
            ComputeResource::UniformBuffer { bytes: 16 },
        ],
        reset: vec![
            pass("reset_agents", [1, 1, 1], &[(0, 0)]),
            pass("reset_field", [4, 4, 1], &[(1, 1), (3, 2), (4, OUTPUT)]),
        ],
        step: vec![
            pass("move_and_deposit", [1, 1, 1], &[(0, 0), (1, 1), (2, 2), (5, 5)]),
            pass("diffuse_and_decay", [4, 4, 1], &[(1, 1), (2, 2), (3, 3), (5, 5)]),
            pass("publish_field", [4, 4, 1], &[(2, 3), (3, 2), (4, OUTPUT)]),
        ],
    }
}

fn prepare() -> ComputeProgram {
    let program = ComputeProgram::compile(SOURCE, definition(), RESOURCE_BYTES).unwrap();
    assert_eq!(program.resource_bytes(), RESOURCE_BYTES);
    program
}

#[test]
fn ordered_wgsl_validates_bindings_and_budgets_without_a_device() {
    prepare();
    assert!(ComputeProgram::compile(SOURCE, definition(), RESOURCE_BYTES - 1).is_err());
    let mut invalid = definition();
    invalid.step[1].bindings.insert(3, 2);
    assert!(
        ComputeProgram::compile(SOURCE, invalid, RESOURCE_BYTES)
            .err()
            .unwrap()
            .to_string()
            .contains("writable resource")
    );
    let mut invalid = definition();
    invalid.step[0].bindings.remove(&5);
    assert!(
        ComputeProgram::compile(SOURCE, invalid, RESOURCE_BYTES)
            .err()
            .unwrap()
            .to_string()
            .contains("missing binding 5")
    );
    let mut invalid = definition();
    invalid.step[1].workgroups = [65_535, 65_535, 1];
    assert!(
        ComputeProgram::compile(SOURCE, invalid, RESOURCE_BYTES)
            .err()
            .unwrap()
            .to_string()
            .contains("invocation budget")
    );
    assert!(matches!(
        ComputeProgram::compile("not wgsl", definition(), RESOURCE_BYTES),
        Err(golden_video::compute::ComputeError::Shader(_))
    ));
}

#[derive(Clone, Default)]
struct TestClock(Arc<AtomicU64>);
impl Clock for TestClock {
    fn now(&self) -> Result<MonotonicTime, TimeError> {
        Ok(MonotonicTime::from_nanos(self.0.load(Ordering::Relaxed)))
    }
}

fn verify_chain(mut advance: impl FnMut(TimeSnapshot, bool, u64) -> (ComputeProgress, Vec<u8>)) {
    let clock = TestClock::default();
    let mut time = TimeAuthority::new(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL).unwrap();
    let pixel = |frame: &[u8], x, y| frame[(y * SIDE as usize + x) * 4];
    let (progress, seed) = advance(time.sample().unwrap(), false, 1);
    assert_eq!(progress, ComputeProgress::Reset);
    assert!(pixel(&seed, 16, 16).abs_diff(128) <= 1);
    assert_eq!(pixel(&seed, 3, 8), 0);

    clock.0.store(16_666_667, Ordering::Relaxed);
    let tick = time.sample().unwrap();
    let (progress, first) = advance(tick, false, 1);
    assert_eq!(progress, ComputeProgress::Advanced);
    assert!(pixel(&first, 16, 16).abs_diff(48) <= 1, "seed diffused and decayed");
    assert!(
        pixel(&first, 3, 8).abs_diff(16) <= 1,
        "agents moved and deposited material"
    );
    let (progress, second_consumer) = advance(tick, false, 1);
    assert_eq!(progress, ComputeProgress::Held);
    assert_eq!(first, second_consumer);

    clock.0.store(33_333_334, Ordering::Relaxed);
    let (progress, next) = advance(time.sample().unwrap(), false, 1);
    assert_eq!(progress, ComputeProgress::Advanced);
    assert_ne!(first, next);
    clock.0.store(50_000_001, Ordering::Relaxed);
    let (progress, paused) = advance(time.sample().unwrap(), true, 1);
    assert_eq!(progress, ComputeProgress::Held);
    assert_eq!(next, paused);
    clock.0.store(66_666_668, Ordering::Relaxed);
    let (progress, reset) = advance(time.sample().unwrap(), true, 2);
    assert_eq!(progress, ComputeProgress::Reset);
    assert_eq!(seed, reset);
}

fn uniforms() -> [u8; 16] {
    [1u32, 2, 192, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap()
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires a portable GPU adapter, including software Vulkan"]
fn slime_chain_runs_on_wgpu() {
    use golden_video::compute::portable::PortableCompute;

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    println!("portable adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut owner = PortableCompute::new(&device, prepare()).unwrap();
    owner.write_uniform(&queue, 5, &uniforms()).unwrap();
    assert!(owner.write_uniform(&queue, 0, &uniforms()).is_err());
    let pitch = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(pitch * SIDE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    verify_chain(|tick, paused, revision| {
        let mut encoder = device.create_command_encoder(&Default::default());
        let progress = owner.record(&mut encoder, tick, paused, revision);
        let texture = owner.texture(OUTPUT).unwrap();
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: Some(SIDE),
                },
            },
            texture.size(),
        );
        let submission = queue.submit([encoder.finish()]);
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        readback.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        let timeout = std::time::Duration::from_secs(8);
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(timeout),
            })
            .unwrap();
        receive.recv_timeout(timeout).unwrap().unwrap();
        let pixels = readback
            .slice(..)
            .get_mapped_range()
            .unwrap()
            .chunks_exact(pitch as usize)
            .flat_map(|row| row[..(SIDE * 4) as usize].iter().copied())
            .collect();
        readback.unmap();
        (progress, pixels)
    });
}

#[cfg(all(windows, feature = "d3d11"))]
#[test]
#[ignore = "requires a Windows D3D11 hardware device"]
fn slime_chain_runs_on_d3d11() {
    use golden_video::compute::d3d11::NativeCompute;
    use windows::Win32::Graphics::{
        Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0},
        Direct3D11::*,
    };

    let mut device = None;
    let mut context = None;
    // SAFETY: this test owns a fresh device and its context; all output slots are live.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            Default::default(),
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .unwrap();
    let device = device.unwrap();
    let context = context.unwrap();
    let mut owner = NativeCompute::new(&device, prepare()).unwrap();
    // SAFETY: the compute instance and context are owned by this test thread on one device.
    unsafe { owner.write_uniform(&context, 5, &uniforms()) }.unwrap();
    let mut staging = None;
    let mut descriptor = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: the destination matches the dimensions and format of the scoped texture.
    unsafe {
        owner.texture(OUTPUT).unwrap().GetDesc(&mut descriptor);
        descriptor.Usage = D3D11_USAGE_STAGING;
        descriptor.BindFlags = 0;
        descriptor.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        device.CreateTexture2D(&descriptor, None, Some(&mut staging)).unwrap();
    }
    let staging = staging.unwrap();
    verify_chain(|tick, paused, revision| {
        let mut data = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging resource never remains mapped across a copy. The test owns the
        // device/context and copies only the initialized pixel area of each mapped row.
        unsafe {
            let progress = owner.record(&context, tick, paused, revision);
            context.CopyResource(&staging, owner.texture(OUTPUT).unwrap());
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut data)).unwrap();
            let mut pixels = Vec::with_capacity((SIDE * SIDE * 4) as usize);
            for row in 0..SIDE as usize {
                let base = data.pData.cast::<u8>().add(row * data.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(base, (SIDE * 4) as usize));
            }
            context.Unmap(&staging, 0);
            (progress, pixels)
        }
    });
}

fn runtime_config(max_bytes: u64) -> RuntimeConfig {
    RuntimeConfig {
        plan_limits: PlanLimits {
            max_passes: 4,
            max_external_textures: 0,
            max_outputs: 2,
            max_dependencies: 4,
            max_texture_dimension: SIDE,
            max_texture_bytes: RESOURCE_BYTES * 2,
        },
        resource_limits: ResourceLimits {
            max_bytes,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
        additional_frame_rates: vec![],
        frame_rate: golden_time::RationalRate::new(60, 1).unwrap(),
        max_outstanding: NonZeroUsize::new(4).unwrap(),
        max_input_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
        max_retained_input_bytes: NonZeroUsize::new(2 * 1024 * 1024).unwrap(),
        recovery_delay: Duration::from_millis(10),
        max_recovery_delay: Duration::from_millis(100),
        notifier: None,
    }
}

fn invocation() -> ComputeInvocation {
    let mut invocation = ComputeInvocation::new(prepare(), OUTPUT).unwrap();
    let settings = [1u32, 2, 192, 0].map(u32::to_le_bytes).concat();
    invocation.set_uniform(5, &settings).unwrap();
    invocation
}

fn compute_plan(invocation: ComputeInvocation, second_output: bool) -> RenderPlan {
    let descriptor = invocation.output_descriptor();
    let output = |index| PlanOutput {
        id: OutputId::new(index).unwrap(),
        source: TextureId::new(index).unwrap(),
    };
    let mut plan = RenderPlan {
        passes: vec![RenderPass {
            id: PassId::new(1).unwrap(),
            output: TextureId::new(1).unwrap(),
            descriptor,
            operation: RenderOperation::Compute(invocation),
        }],
        outputs: vec![output(1)],
        ..Default::default()
    };
    if second_output {
        // Put the consumer before its producer in authored order.
        plan.passes.insert(
            0,
            RenderPass {
                id: PassId::new(2).unwrap(),
                output: TextureId::new(2).unwrap(),
                descriptor,
                operation: RenderOperation::Sample {
                    source: TextureId::new(1).unwrap(),
                    filter: SampleFilter::Nearest,
                },
            },
        );
        plan.outputs.push(output(2));
    }
    plan
}

fn submit(runtime: &mut VideoRuntime, plan: RenderPlan) -> RequestId {
    let epoch = runtime.read_time().unwrap().epoch();
    runtime
        .submit_plan(
            runtime.project_epoch(),
            plan,
            PlanActivation::NextFrame(epoch),
            LatePolicy::Activate,
        )
        .unwrap()
}

const WAIT: Duration = Duration::from_secs(10);

fn wait_for<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for compute plan");
        thread::sleep(Duration::from_millis(2));
    }
}

fn outcome(runtime: &VideoRuntime, request: RequestId) -> OutcomeKind {
    wait_for(|| {
        let mut outcomes = Vec::new();
        runtime.drain_outcomes(&mut outcomes, NonZeroUsize::new(4).unwrap());
        outcomes
            .into_iter()
            .find(|outcome| outcome.request == request)
            .map(|outcome| outcome.result)
    })
}

fn installed(runtime: &VideoRuntime, request: RequestId) -> GenerationInfo {
    match outcome(runtime, request) {
        OutcomeKind::Installed { generation, .. } => generation,
        other => panic!("compute plan did not install: {other:?}"),
    }
}

#[test]
fn compute_plan_validates_output_and_keeps_resources_charged_until_completion() {
    assert!(
        ComputeInvocation::new(prepare(), 2).is_err(),
        "R32 state cannot be a color output"
    );
    let invocation = invocation();
    let single = compute_plan(invocation.clone(), false);
    let mut mismatch = single.clone();
    mismatch.passes[0].descriptor.color_encoding = golden_video::ColorEncoding::Srgb;
    let mut config = runtime_config(RESOURCE_BYTES);
    assert!(matches!(
        mismatch.compile(&config.plan_limits),
        Err(PlanError::InvalidTargetContract { .. })
    ));
    let texture_bytes = 3 * u64::from(SIDE * SIDE * 4);
    config.plan_limits.max_texture_bytes = texture_bytes - 1;
    assert!(
        matches!(single.clone().compile(&config.plan_limits), Err(PlanError::TextureBudgetExceeded { actual, .. }) if actual == texture_bytes)
    );
    let unused = RenderPlan {
        outputs: vec![],
        ..single.clone()
    }
    .compile(&config.plan_limits)
    .unwrap();
    assert!(unused.passes().is_empty());
    assert_eq!(unused.footprint().total_texture_bytes, 0);

    let mut limited = VideoRuntime::spawn_null(runtime_config(RESOURCE_BYTES - 1), NullConfig::default()).unwrap();
    let request = submit(&mut limited, single.clone());
    assert!(
        matches!(outcome(&limited, request), OutcomeKind::Rejected(error) if error.code() == FailureCode::ResourcePressure)
    );
    assert_eq!(limited.null_control().unwrap().snapshot().created, 0);

    config.plan_limits.max_texture_bytes = RESOURCE_BYTES;
    let mut runtime = VideoRuntime::spawn_null(
        config,
        NullConfig {
            auto_complete: false,
            ..Default::default()
        },
    )
    .unwrap();
    let control = runtime.null_control().unwrap();
    let request = submit(&mut runtime, single);
    let generation = installed(&runtime, request);
    assert_eq!(generation.bytes, RESOURCE_BYTES);
    wait_for(|| control.snapshot().last_submitted);
    let (replace, project) = runtime.replace_project().unwrap();
    let snapshot = wait_for(|| {
        runtime
            .snapshot()
            .resources
            .filter(|resources| resources.retiring_generations == 1)
    });
    assert_eq!(snapshot.bytes_used, RESOURCE_BYTES);
    assert_eq!(control.snapshot().live, 1);
    assert!(control.complete_through(control.snapshot().last_submitted.unwrap()));
    assert!(matches!(outcome(&runtime, replace), OutcomeKind::ProjectChanged(actual) if actual == project));
    assert_eq!(runtime.snapshot().resources.unwrap().bytes_used, 0);
    assert_eq!(control.snapshot().live_bytes, 0);
}

fn read_output(
    receiver: &Receiver<ReadbackFrame>,
    identity: PlanIdentity,
    accept: impl Fn(&[u8]) -> bool,
) -> ReadbackFrame {
    let deadline = Instant::now() + WAIT;
    loop {
        let frame = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if frame.plan == identity && accept(&frame.pixels) {
            return frame;
        }
    }
}

fn run_shared_plan(start: impl FnOnce([ReadbackSink; 2]) -> VideoRuntime) {
    let (direct, direct_frames) = readback_channel();
    let (sample, sample_frames) = readback_channel();
    let mut runtime = start([direct, sample]);
    let center = |frame: &[u8]| frame[((SIDE as usize * 16 + 16) * 4) + 2];
    let mut invocation = invocation();
    invocation.paused = true;
    let request = submit(&mut runtime, compute_plan(invocation.clone(), false));
    let seeded = read_output(&direct_frames, installed(&runtime, request).identity, |_| true);
    assert!(
        center(&seeded.pixels).abs_diff(188) <= 1,
        "the native color output contains the seed"
    );

    invocation.paused = false;
    let request = submit(&mut runtime, compute_plan(invocation.clone(), false));
    let advanced = installed(&runtime, request).identity;
    read_output(&direct_frames, advanced, |frame| center(frame) < 150);
    invocation.paused = true;
    let request = submit(&mut runtime, compute_plan(invocation.clone(), true));
    let frozen = installed(&runtime, request).identity;
    let mut first = read_output(&direct_frames, frozen, |_| true);
    let mut second = read_output(&sample_frames, frozen, |_| true);
    let deadline = Instant::now() + WAIT;
    while first.submission != second.submission {
        assert_eq!(first.submission.device, second.submission.device);
        assert!(Instant::now() < deadline, "readback branches never shared a submission");
        if first.submission.serial < second.submission.serial {
            first = read_output(&direct_frames, frozen, |_| true);
        } else {
            second = read_output(&sample_frames, frozen, |_| true);
        }
    }
    assert!(first.submission.serial > 0);
    assert!(
        center(&first.pixels) < 150,
        "a compatible edit preserves the advanced simulation"
    );
    assert_eq!(
        first.pixels, second.pixels,
        "both branches consume the same simulation texture"
    );
    assert_eq!(read_output(&direct_frames, frozen, |_| true).pixels, first.pixels);

    let (request, project) = runtime.replace_project().unwrap();
    assert!(matches!(outcome(&runtime, request), OutcomeKind::ProjectChanged(actual) if actual == project));
    let request = submit(&mut runtime, compute_plan(invocation, true));
    let fresh = installed(&runtime, request).identity;
    assert_eq!(read_output(&direct_frames, fresh, |_| true).pixels, seeded.pixels);
    assert_eq!(read_output(&sample_frames, fresh, |_| true).pixels, seeded.pixels);
    let retirement = runtime.retirement();
    drop(runtime);
    assert!(retirement.wait(WAIT));
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires a portable GPU adapter, including software Vulkan"]
fn slime_render_plan_shares_its_wgpu_texture() {
    use golden_video::readback::PlanReadback;
    use golden_video::wgpu_backend::{ReadbackOutput, WgpuConfig};
    run_shared_plan(|[screen, atlas]| {
        let outputs = vec![ReadbackOutput {
            id: OutputId::new(1).unwrap(),
            extent: golden_video::Extent2D::new(SIDE, SIDE).unwrap(),
            frames: screen,
        }];
        VideoRuntime::spawn_wgpu_with_plan_readbacks(
            runtime_config(4 * 1024 * 1024),
            WgpuConfig {
                outputs,
                windows: None,
                #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
                dma_buf: None,
                #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
                io_surface: None,
            },
            vec![PlanReadback {
                id: OutputId::new(2).unwrap(),
                frames: atlas,
            }],
        )
        .unwrap()
    });
}

#[cfg(all(windows, feature = "d3d11"))]
#[test]
#[ignore = "requires a D3D11 hardware adapter"]
fn slime_render_plan_shares_its_d3d11_texture() {
    use golden_video::native::{D3d11Config, OutputBinding, preferred_adapters};
    run_shared_plan(|sinks| {
        let adapter = preferred_adapters().unwrap().into_iter().next().unwrap();
        let outputs = sinks
            .into_iter()
            .enumerate()
            .map(|(index, frames)| OutputBinding::Readback {
                id: OutputId::new(index as u64 + 1).unwrap(),
                extent: golden_video::Extent2D::new(SIDE, SIDE).unwrap(),
                frames,
            })
            .collect();
        VideoRuntime::spawn_d3d11(
            runtime_config(4 * 1024 * 1024),
            D3d11Config {
                adapter: adapter.id,
                outputs,
                diagnostics: None,
                output_rates: vec![],
                inputs: Default::default(),
            },
        )
        .unwrap()
    });
}

fn primary_tick_comparison(mut start: impl FnMut(bool, [ReadbackSink; 2]) -> VideoRuntime, native_rates: bool) {
    let mut run = |mixed: bool| {
        let (screen, screen_frames) = readback_channel();
        let (recorder, recorder_frames) = readback_channel();
        let mut runtime = start(mixed, [screen, recorder]);
        let clock = Arc::new(TestClock::default());
        let previous = runtime.read_time().unwrap().epoch();
        runtime
            .replace_clock(clock.clone(), ShowPosition::from_nanos(0), PlaybackRate::NORMAL)
            .unwrap();
        wait_for(|| (runtime.read_time().unwrap().epoch() != previous).then_some(()));
        let compute = invocation().on_primary_ticks();
        let request = submit(&mut runtime, compute_plan(compute.clone(), false));
        let mut identity = installed(&runtime, request).identity;
        let seed = read_output(&screen_frames, identity, |_| true);
        let mut screen_ticks = vec![seed.pixels];
        // 120 subdivisions per second cover 60 Hz simulation, 30 Hz Screen and 24 Hz Recorder.
        let mut joining = None;
        for index in 1u64..=24 {
            let primary = index.is_multiple_of(2);
            let recording_active = mixed && index >= 5;
            let recording_due = recording_active && index.is_multiple_of(5);
            if !primary && !recording_due {
                continue;
            }
            let previous = runtime.snapshot().frames_submitted;
            clock.0.store((index * 1_000_000_000).div_ceil(120), Ordering::Release);
            runtime.wake();
            wait_for(|| (runtime.snapshot().frames_submitted > previous).then_some(()));
            if let Some(request) = joining.take() {
                identity = installed(&runtime, request).identity;
            }
            let screen = if !native_rates || index.is_multiple_of(4) {
                Some(read_output(&screen_frames, identity, |_| true))
            } else {
                None
            };
            if recording_active && (!native_rates || recording_due) {
                let recording = read_output(&recorder_frames, identity, |_| true);
                if let Some(screen) = &screen {
                    assert_eq!(recording.submission, screen.submission);
                    assert_eq!(recording.pixels, screen.pixels);
                }
            }
            if primary && let Some(screen) = screen {
                screen_ticks.push(screen.pixels);
            }
            if mixed && index == 4 {
                joining = Some(submit(&mut runtime, compute_plan(compute.clone(), true)));
                wait_for(|| runtime.snapshot().prepared.then_some(()));
            }
        }
        let retirement = runtime.retirement();
        drop(runtime);
        assert!(retirement.wait(WAIT));
        assert!(screen_ticks.windows(2).all(|pair| pair[0] != pair[1]));
        screen_ticks
    };
    assert_eq!(
        run(false),
        run(true),
        "the additional cadence changed the simulation's state"
    );
}

#[cfg(all(windows, feature = "d3d11"))]
#[test]
#[ignore = "requires a D3D11 hardware adapter"]
fn slime_d3d11_keeps_its_steps_when_a_24hz_consumer_joins() {
    use golden_time::RationalRate;
    use golden_video::native::{D3d11Config, OutputBinding, preferred_adapters};
    primary_tick_comparison(
        |mixed, sinks| {
            let adapter = preferred_adapters().unwrap().into_iter().next().unwrap();
            let count = if mixed { 2 } else { 1 };
            let outputs = sinks
                .into_iter()
                .take(count)
                .enumerate()
                .map(|(slot, frames)| OutputBinding::Readback {
                    id: OutputId::new(slot as u64 + 1).unwrap(),
                    extent: golden_video::Extent2D::new(SIDE, SIDE).unwrap(),
                    frames,
                })
                .collect();
            let mut config = runtime_config(4 * 1024 * 1024);
            config.frame_rate = RationalRate::new(60, 1).unwrap();
            VideoRuntime::spawn_d3d11(
                config,
                D3d11Config {
                    adapter: adapter.id,
                    outputs,
                    output_rates: [30, 24]
                        .into_iter()
                        .take(count)
                        .enumerate()
                        .map(|(slot, fps)| {
                            (
                                OutputId::new(slot as u64 + 1).unwrap(),
                                RationalRate::new(fps, 1).unwrap(),
                            )
                        })
                        .collect(),
                    diagnostics: None,
                    inputs: Default::default(),
                },
            )
            .unwrap()
        },
        true,
    );
}

#[cfg(feature = "wgpu-backend")]
#[test]
#[ignore = "requires a portable GPU adapter, including software Vulkan"]
fn slime_wgpu_keeps_its_steps_when_a_24hz_consumer_joins() {
    use golden_time::RationalRate;
    use golden_video::wgpu_backend::{ReadbackOutput, WgpuConfig};
    primary_tick_comparison(
        |mixed, sinks| {
            let count = if mixed { 2 } else { 1 };
            let outputs = sinks
                .into_iter()
                .take(count)
                .enumerate()
                .map(|(slot, frames)| ReadbackOutput {
                    id: OutputId::new(slot as u64 + 1).unwrap(),
                    extent: golden_video::Extent2D::new(SIDE, SIDE).unwrap(),
                    frames,
                })
                .collect();
            let mut config = runtime_config(4 * 1024 * 1024);
            config.frame_rate = RationalRate::new(60, 1).unwrap();
            if mixed {
                config.additional_frame_rates.push(RationalRate::new(24, 1).unwrap());
            }
            VideoRuntime::spawn_wgpu(
                config,
                WgpuConfig {
                    outputs,
                    windows: None,
                    #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
                    dma_buf: None,
                    #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
                    io_surface: None,
                },
            )
            .unwrap()
        },
        false,
    );
}
