use std::ffi::c_void;
use std::process::{Command, Stdio};
use std::ptr;

use objc2_io_surface::{IOSurfaceLockOptions, IOSurfaceRef};
use objc2_metal::MTLDevice;

use super::{CopyDevice, Receiver, Sender};
use crate::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};

const CHILD: &str = "web::io_surface::tests::iosurface_producer_child";
const CHILD_MODE: &str = "GOLDEN_WEB_TEST_IOSURFACE_CHILD";
const PAGE: uuid::Uuid = uuid::Uuid::from_u128(42);

fn descriptor(width: u32, height: u32) -> TextureDescriptor {
    TextureDescriptor {
        extent: Extent2D::new(width, height).unwrap(),
        format: PixelFormat::Bgra8Unorm,
        color_encoding: ColorEncoding::Srgb,
        alpha_mode: AlphaMode::Opaque,
    }
}

#[test]
fn iosurface_producer_child() {
    if std::env::var_os(CHILD_MODE).is_none() {
        return;
    }
    let gpu = objc2_metal::MTLCreateSystemDefaultDevice().expect("macOS fixture requires a Metal GPU");
    let copy = CopyDevice::open(gpu.registryID()).unwrap();
    let source = copy.allocate(descriptor(32, 16)).unwrap();
    let wanted = descriptor(16, 8);
    let destination = copy.allocate(wanted).unwrap();
    let surface = source.surface();
    let flags = IOSurfaceLockOptions::empty();
    // SAFETY: the source is owned by this process and no GPU work has started. Each pixel
    // lies within the allocated pitch and rows. Lock and unlock cover every CPU access.
    unsafe {
        assert_eq!(surface.lock(flags, ptr::null_mut()), 0);
        let start = surface.base_address().cast::<u8>().as_ptr();
        for y in 0..16 {
            for x in 0..32 {
                let pixel = [x as u8, y as u8, 123, 255];
                ptr::copy_nonoverlapping(pixel.as_ptr(), start.add(y * surface.bytes_per_row() + x * 4), 4);
            }
        }
        assert_eq!(surface.unlock(flags, ptr::null_mut()), 0);
        let borrowed = ptr::from_ref(surface).cast::<c_void>().cast_mut();
        copy.copy(borrowed, [3, 5], &destination).unwrap();
    }
    assert!(
        Sender::connect()
            .unwrap()
            .try_send(PAGE, 71, 456, wanted, destination.surface())
            .unwrap()
    );
}

fn launch_producer() -> (Receiver, u32) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", CHILD])
        .env(CHILD_MODE, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let receiver = Receiver::bind(&mut command).unwrap();
    let producer = command.spawn().unwrap();
    let pid = producer.id();
    let result = producer.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    (receiver, pid)
}

#[test]
#[ignore = "requires a native macOS Metal device and launchd session"]
fn crosses_processes_with_owned_gpu_pixels_and_checks_the_sender() {
    let (receiver, pid) = launch_producer();
    let frame = receiver.try_receive(pid).unwrap().expect("helper's frame offer");
    assert_eq!((frame.page, frame.revision, frame.sequence), (PAGE, 71, 456));
    assert_eq!(frame.descriptor, descriptor(16, 8));
    // The helper has exited. The Mach right owns the surface until we resolve it.
    let surface = frame.surface().unwrap();
    drop(frame);
    let layout: &IOSurfaceRef = &surface;
    let flags = IOSurfaceLockOptions::ReadOnly;
    // SAFETY: the producer finished all GPU work before exit. The sampled pixel lies
    // in range of the locked surface and the slice does not survive the unlock.
    unsafe {
        assert_eq!(layout.lock(flags, ptr::null_mut()), 0);
        let origin = layout.base_address().cast::<u8>().as_ptr();
        let last_pixel = origin.add(7 * layout.bytes_per_row() + 15 * 4);
        let first = *origin.cast::<[u8; 4]>();
        let last = *last_pixel.cast::<[u8; 4]>();
        assert_eq!(layout.unlock(flags, ptr::null_mut()), 0);
        assert_eq!(first, [3, 5, 123, 255]);
        assert_eq!(last, [18, 12, 123, 255]);
    }

    let (receiver, _) = launch_producer();
    assert!(receiver.try_receive(std::process::id()).unwrap().is_none());
}
