#![cfg(all(target_os = "linux", feature = "web-linux"))]

use std::fs::File;
use std::io::{Read, Write};

use golden_video::web::dma_buf::{Image, PlaneLayout, pair};
use golden_video::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};
use rustix::io::{FdFlags, fcntl_getfd};
use rustix::pipe::pipe;
use uuid::Uuid;

fn descriptor() -> TextureDescriptor {
    TextureDescriptor {
        extent: Extent2D::new(32, 16).unwrap(),
        format: PixelFormat::Bgra8Unorm,
        color_encoding: ColorEncoding::Srgb,
        alpha_mode: AlphaMode::Opaque,
    }
}

#[test]
fn moves_metadata_and_independent_close_on_exec_descriptors_together() {
    let (sender, receiver) = pair().unwrap();
    assert!(receiver.try_receive().unwrap().is_none());
    let (first_read, first_write) = pipe().unwrap();
    let (second_read, second_write) = pipe().unwrap();
    let planes = vec![
        PlaneLayout { offset: 0, pitch: 128 },
        PlaneLayout {
            offset: 4096,
            pitch: 32,
        },
    ];
    let image = Image::new(descriptor(), 123, planes.clone(), vec![first_read, second_read]).unwrap();
    let page = Uuid::new_v4();
    assert!(sender.try_send(page, 3, 7, &image).unwrap());
    drop(image);
    File::from(first_write).write_all(b"first").unwrap();
    File::from(second_write).write_all(b"second").unwrap();

    let frame = receiver.try_receive().unwrap().unwrap();
    assert_eq!((frame.page, frame.revision, frame.sequence), (page, 3, 7));
    assert_eq!(frame.image.descriptor(), descriptor());
    assert_eq!(frame.image.modifier(), 123);
    for ((layout, descriptor), (expected, content)) in frame.image.planes().zip(planes.iter().zip(["first", "second"]))
    {
        assert_eq!(&layout, expected);
        assert!(fcntl_getfd(descriptor).unwrap().contains(FdFlags::CLOEXEC));
        let mut string = String::new();
        File::from(descriptor.try_clone_to_owned().unwrap())
            .read_to_string(&mut string)
            .unwrap();
        assert_eq!(string, content);
    }
    drop(sender);
    assert_eq!(
        receiver.try_receive().unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

#[test]
fn drops_a_frame_instead_of_blocking_when_the_host_has_not_drained_it() {
    let (sender, _receiver) = pair().unwrap();
    let image = Image::new(
        descriptor(),
        0,
        vec![PlaneLayout { offset: 0, pitch: 128 }],
        vec![File::open("/dev/null").unwrap().into()],
    )
    .unwrap();
    let page = Uuid::new_v4();
    assert!((0..4096).any(|index| !sender.try_send(page, 1, index, &image).unwrap()));
}
