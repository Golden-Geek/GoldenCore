use std::fs::File;
use std::io::{Read, Write};
use std::process::Stdio;

use crate::{AlphaMode, ColorEncoding, Extent2D};

use super::*;

#[test]
fn inherited_frame_sender_is_private_and_closes_with_the_child() {
    let (sender, receiver) = pair().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "web::dma_buf::tests::inherited_sender_fixture"])
        .stdout(Stdio::null());
    sender.pass_to_child(&mut child);
    let mut process = child.spawn().unwrap();
    drop(child);
    assert!(process.wait().unwrap().success());

    let frame = receiver.try_receive().unwrap().unwrap();
    assert_eq!(frame.sequence, 9);
    let (_, fd) = frame.image.planes().next().unwrap();
    let mut content = Vec::new();
    File::from(fd.try_clone_to_owned().unwrap())
        .read_to_end(&mut content)
        .unwrap();
    assert_eq!(content, b"child-owned frame");
    assert_eq!(receiver.try_receive().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
}

#[test]
fn inherited_sender_fixture() {
    if std::env::var_os(INHERITED_FRAME_FD).is_none() {
        return;
    }
    // SAFETY: the parent passed one live descriptor exclusively to this child.
    let sender = unsafe { Sender::inherited().unwrap() };
    assert!(rustix::io::fcntl_getfd(&sender.0).unwrap().contains(FdFlags::CLOEXEC));
    let (reader, writer) = rustix::pipe::pipe().unwrap();
    File::from(writer).write_all(b"child-owned frame").unwrap();
    let descriptor = TextureDescriptor {
        extent: Extent2D::new(8, 8).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Srgb,
        alpha_mode: AlphaMode::Opaque,
    };
    let image = Image::new(descriptor, 0, vec![PlaneLayout { pitch: 32, offset: 0 }], vec![reader]).unwrap();
    assert!(sender.try_send(Uuid::nil(), 3, 9, &image).unwrap());
}
