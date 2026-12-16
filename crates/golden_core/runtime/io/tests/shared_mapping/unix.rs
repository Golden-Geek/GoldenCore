use std::os::unix::net::UnixStream;

use super::*;

#[test]
fn transferred_mapping_cannot_change_backing_length() {
    let bytes = NonZeroU32::new(32_769).unwrap();
    let object = Object::create(bytes).unwrap();
    let (host, child) = UnixStream::pair().unwrap();
    let host = ControlPipe::nonblocking(host).unwrap();
    write_descriptor(
        host.socket.as_raw_fd(),
        object.0.as_raw_fd(),
        Instant::now() + std::time::Duration::from_secs(2),
    )
    .unwrap();
    let duplicate = read_descriptor(child.as_raw_fd()).unwrap();
    // Both ends can map the admitted length. The duplicate may write bytes but neither resize can succeed.
    let imported = Object(duplicate);
    let view = imported.map(bytes.get() as usize, true).unwrap();
    for len in [1, 128 * 1024] {
        // SAFETY: this test holds the live descriptor and asks the OS to refuse mutation of its size.
        assert_eq!(
            unsafe { libc::ftruncate(imported.0.as_raw_fd(), libc::off_t::from(len)) },
            -1
        );
    }
    assert_eq!(
        view.byte(bytes.get() as usize - 1)
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[test]
fn a_plain_marker_cannot_be_consumed_as_a_mapping_descriptor() {
    let (mut host, child) = UnixStream::pair().unwrap();
    host.write_all(&[MARKER]).unwrap();
    let error = read_descriptor(child.as_raw_fd()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}
