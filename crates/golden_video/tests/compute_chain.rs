#![cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use golden_time::{Clock, MonotonicTime, PlaybackRate, ShowPosition, TimeAuthority, TimeError, TimeSnapshot};
use golden_video::compute::{
    ComputeDefinition, ComputeFormat, ComputePass, ComputeProgram, ComputeProgress, ComputeResource,
};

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
