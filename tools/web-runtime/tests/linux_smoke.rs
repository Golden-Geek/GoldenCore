#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use golden_video::web::{Connection, Event, PROTOCOL_VERSION};

#[test]
#[ignore = "requires a staged Linux CEF runtime and a desktop display server"]
fn starts_the_staged_helper_with_the_private_frame_socket() {
    let executable = PathBuf::from(std::env::var_os("GOLDEN_WEB_RUNTIME_EXE").expect("staged Linux helper"));
    let profiles = tempfile::tempdir().unwrap();
    let connection = Connection::launch(&executable, profiles.path(), &[] as &[&str], None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let ready = loop {
        if let Some(event) = connection.events().next() {
            break event.unwrap();
        }
        assert!(Instant::now() < deadline, "Linux CEF helper did not start");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        ready,
        Event::Ready {
            version: PROTOCOL_VERSION
        }
    );
    assert!(connection.receive_dma_buf().unwrap().is_none());
}
