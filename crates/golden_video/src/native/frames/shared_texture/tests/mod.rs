use super::*;
use crate::{AlphaMode, ColorEncoding, Extent2D};
use std::os::windows::io::AsHandle;

fn descriptor(width: u32, height: u32) -> TextureDescriptor {
    TextureDescriptor {
        extent: Extent2D::new(width, height).unwrap(),
        format: PixelFormat::Bgra8Unorm,
        color_encoding: ColorEncoding::Srgb,
        alpha_mode: AlphaMode::Straight,
    }
}

#[test]
fn validates_visible_region_and_native_layout() {
    let layout = D3D11_TEXTURE2D_DESC {
        Width: 64,
        Height: 48,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let region = copy_region(layout, [4, 8], descriptor(60, 40)).unwrap();
    assert_eq!([region.left, region.top, region.right, region.bottom], [4, 8, 64, 48]);
    assert!(copy_region(layout, [4, 8], descriptor(60, 41)).is_err());
    assert!(copy_region(layout, [u32::MAX, 0], descriptor(1, 1)).is_err());
    assert!(
        copy_region(
            D3D11_TEXTURE2D_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ..layout
            },
            [0, 0],
            descriptor(64, 48)
        )
        .is_err()
    );
}

#[test]
#[ignore = "requires a hardware D3D11 adapter"]
fn recent_frame_fills_one_gap_for_each_reader_and_expires() {
    let adapter = crate::native::preferred_adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap()
        .id;
    let device = Device::new(adapter).unwrap();
    let descriptor = descriptor(16, 16);
    let input = Slot::new(&device, descriptor, 0).unwrap();
    let budget = GpuFrameBudget::new(descriptor.byte_len().unwrap() * 4);
    let max_age = Duration::from_secs(5);
    let max_sample_gap = Duration::from_secs(1);
    let mut publisher =
        SharedTexturePublisher::with_recent_frame(adapter, descriptor, &budget, max_age, max_sample_gap).unwrap();
    assert_eq!(budget.retained_bytes(), descriptor.byte_len().unwrap() * 4);
    let stream = publisher.stream();
    assert!(input.acquire_free().unwrap());
    unsafe {
        device
            .context
            .ClearRenderTargetView(&input.texture.rtv, &[1.0, 0.0, 0.0, 1.0]);
        device.context.Flush();
        input.mutex.ReleaseSync(1).unwrap();
    }
    for expected in 1..=4 {
        assert!(
            publisher
                .copy_keyed(input.surface.handle.as_handle(), [0, 0], 1, 1)
                .unwrap()
        );
        assert_eq!(stream.sample().unwrap().sequence, expected);
    }

    let now = Instant::now();
    assert_eq!(stream.sample_after(now, None).unwrap().sequence, 4);
    assert_eq!(stream.sample_after(now, Some((2, now))).unwrap().sequence, 3);
    assert_eq!(stream.clone().sample_after(now, Some((2, now))).unwrap().sequence, 3);
    assert_eq!(stream.sample_after(now, Some((3, now))).unwrap().sequence, 4);
    assert_eq!(stream.sample_after(now, Some((1, now))).unwrap().sequence, 4);
    let later = now + max_age + Duration::from_millis(1);
    assert_eq!(stream.sample_after(later, Some((2, later))).unwrap().sequence, 4);
    let slow = now - max_sample_gap - Duration::from_millis(1);
    assert_eq!(stream.sample_after(now, Some((2, slow))).unwrap().sequence, 4);

    drop(publisher);
    assert!(stream.sample_after(now, Some((2, now))).unwrap().image.is_none());
    assert_eq!(budget.retained_bytes(), 0);
}

#[test]
#[ignore = "requires a hardware D3D11 adapter"]
fn copies_borrowed_pixels_with_bounded_retention_and_withdrawal() {
    let adapter = crate::native::preferred_adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap()
        .id;
    let producer = Device::new(adapter).unwrap();
    let input = Slot::new(&producer, descriptor(16, 16), 0).unwrap();
    let output = descriptor(8, 8);
    let budget = GpuFrameBudget::new(output.byte_len().unwrap() * 3);
    let mut publisher = SharedTexturePublisher::new(adapter, output, &budget).unwrap();
    let stream = publisher.stream();
    assert!(matches!(
        SharedTexturePublisher::new(adapter, output, &budget),
        Err(SharedTextureError::Capacity)
    ));
    assert!(input.acquire_free().unwrap());
    let pixels: Vec<_> = (0_u8..16)
        .flat_map(|y| (0_u8..16).map(move |x| [x, y, 64, 255]))
        .collect();
    unsafe {
        producer
            .context
            .UpdateSubresource(&input.texture.texture, 0, None, pixels.as_ptr().cast(), 16 * 4, 0);
        producer.context.Flush();
        input.mutex.ReleaseSync(1).unwrap();
    }
    use crate::native::inputs::surface::acquire;
    let handle = input.surface.handle.as_handle();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    assert!(!publisher.copy_keyed(handle, [8, 8], 2, 2).unwrap());
    let mut retained = Vec::new();
    for sequence in 1..=3 {
        while !publisher.copy_keyed(handle, [8, 8], 1, 1).unwrap() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let sample = stream.sample().unwrap();
        assert_eq!(sample.sequence, sequence);
        retained.push(publisher.latest_frame().unwrap());
    }
    assert!(!publisher.copy_keyed(handle, [8, 8], 1, 1).unwrap());

    let image = retained.pop().unwrap();
    let device: ID3D11Device1 = producer.device.cast().unwrap();
    let imported: ID3D11Texture2D =
        unsafe { device.OpenSharedResource1(HANDLE(image.shared_texture_handle().as_raw_handle())) }.unwrap();
    let mutex: windows::Win32::Graphics::Dxgi::IDXGIKeyedMutex = imported.cast().unwrap();
    assert!(acquire(&mutex, 1).unwrap());
    let mut layout = D3D11_TEXTURE2D_DESC::default();
    unsafe { imported.GetDesc(&mut layout) };
    layout.Usage = D3D11_USAGE_STAGING;
    layout.BindFlags = 0;
    layout.MiscFlags = 0;
    layout.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let mut staging = None;
    unsafe { producer.device.CreateTexture2D(&layout, None, Some(&mut staging)) }.unwrap();
    let staging: ID3D11Texture2D = staging.unwrap();
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        producer.context.CopyResource(&staging, &imported);
        producer
            .context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let first = mapped.pData.cast::<[u8; 4]>().read();
        let last = mapped
            .pData
            .cast::<u8>()
            .add(7 * mapped.RowPitch as usize + 7 * 4)
            .cast::<[u8; 4]>()
            .read();
        producer.context.Unmap(&staging, 0);
        mutex.ReleaseSync(0).unwrap();
        assert_eq!(first, [8, 8, 64, 255]);
        assert_eq!(last, [15, 15, 64, 255]);
    }
    drop((imported, mutex, staging, image));
    drop(publisher);
    assert!(stream.sample().unwrap().image.is_none());
    assert_eq!(budget.snapshot().shared_texture_producers.allocations, 1);
    drop(retained);
    assert_eq!(budget.retained_bytes(), 0);
}
