use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::runtime::DeviceGeneration;
use crate::web::dma_buf::PlaneLayout;
use crate::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};
use uuid::Uuid;

fn browser_frame(extent: Extent2D) -> Frame {
    let image = Image::new(
        TextureDescriptor {
            extent,
            format: PixelFormat::Bgra8Unorm,
            color_encoding: ColorEncoding::Srgb,
            alpha_mode: AlphaMode::Opaque,
        },
        0,
        vec![PlaneLayout {
            offset: 0,
            pitch: extent.width() * 4,
        }],
        vec![File::open("/dev/null").unwrap().into()],
    )
    .unwrap();
    Frame {
        page: Uuid::new_v4(),
        revision: 1,
        sequence: 1,
        image,
    }
}

#[test]
fn withdrawal_waits_for_the_reader_and_rejects_another_vulkan_owner() {
    let extent = Extent2D::new(16, 16).unwrap();
    let stream = FrameStream::new(extent, DeviceGeneration::new(Uuid::new_v4(), 1));
    let releases = Arc::new(AtomicUsize::new(0));
    let count = releases.clone();
    stream
        .publish_image(browser_frame(extent).image, move || {
            count.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
    let initial = stream.sample().unwrap();
    let sequence = initial.sequence;
    let reader = initial.try_read().ok().flatten().unwrap();
    assert!(stream.sample().unwrap().try_read().is_err());
    assert_eq!(reader.image().descriptor().extent, extent);
    drop(reader);

    let next = stream.sample().unwrap().try_read().ok().flatten().unwrap();
    stream.clear();
    let withdrawn = stream.sample().unwrap();
    assert!(withdrawn.sequence > sequence);
    assert!(withdrawn.try_read().unwrap().is_none());
    assert_eq!(releases.load(Ordering::Relaxed), 0);
    drop(next);
    assert_eq!(releases.load(Ordering::Relaxed), 1);
}

#[test]
fn rejected_size_releases_the_helper_slot_without_replacing_the_latest_frame() {
    let stream = FrameStream::new(Extent2D::new(16, 16).unwrap(), DeviceGeneration::new(Uuid::new_v4(), 1));
    let (released, received) = std::sync::mpsc::channel();
    let sequence = stream.sample().unwrap().sequence;
    // SAFETY: this extent cannot be admitted and no driver import takes place.
    assert!(
        unsafe {
            stream.publish(browser_frame(Extent2D::new(8, 8).unwrap()), move || {
                released.send(()).unwrap();
            })
        }
        .is_err()
    );
    received.try_recv().unwrap();
    assert_eq!(stream.sample().unwrap().sequence, sequence);
}
