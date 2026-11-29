#![cfg(windows)]

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::windows::io::AsHandle;
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use golden_video::Extent2D;
use golden_video::native::{self, GpuFrameBudget, SharedTexturePublisher};
use golden_video::web::*;
use uuid::Uuid;

const FIRST_REPORTS: [&str; 5] = ["/clicked", "/text", "/webgl", "/webgpu", "/control"];
const LATER_REPORTS: [&str; 2] = ["/control-reloaded", "/unexpected-control"];

#[test]
#[ignore = "requires the staged CEF sandbox runtime and a hardware D3D11 adapter"]
fn browser_process_transfers_gpu_frames_and_accepts_input() {
    let runtime = std::env::var_os("GOLDEN_WEB_RUNTIME_EXE").expect("staged CEF bootstrap executable");
    let profiles = tempfile::tempdir().unwrap();
    let adapter = native::preferred_adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    eprintln!("Testing browser transfer on {}", adapter.description);
    let id = adapter.id;
    let transport = FrameTransport::D3d11 {
        low: id.low,
        high: id.high,
    };
    let (url, page_events) = page_server();
    let mut child = Process::new(runtime)
        .args(transport.helper_arguments())
        .env("GOLDEN_WEB_PROFILE_ROOT", profiles.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut commands = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let mut child = ChildGuard(child);
    let (events, receive) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let event = serde_json::from_str(&line.unwrap()).expect("valid helper event");
            if events.send(event).is_err() {
                break;
            }
        }
    });
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(20)).unwrap(),
        Event::Ready {
            version: PROTOCOL_VERSION
        }
    );
    let page = Uuid::new_v4();
    let extent = Extent2D::new(320, 180).unwrap();
    send(
        &mut commands,
        Command::Open {
            page,
            config: OpenPage {
                profile: Profile {
                    document: Uuid::new_v4(),
                    channel: Uuid::new_v4(),
                },
                source: PageSource::Url { url },
                extent,
                visible: true,
                transport,
            },
        },
    );
    let mut transfer = None;
    let mut loaded = false;
    let mut pictures = 0;
    let mut input_sent = false;
    let mut observed = HashSet::new();
    let expected = HashSet::from(FIRST_REPORTS);
    let mut first_document = None;
    let mut last_declaration = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        observed.extend(page_events.try_iter());
        if pictures >= 2 && expected.is_subset(&observed) {
            break;
        }
        let event = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                panic!(
                    "Browser fixture timed out ({error}). Received {observed:?} with declaration {last_declaration:?}"
                )
            });
        match event {
            Event::Loaded { page: id, status: 200 } if id == page => loaded = true,
            Event::Controls {
                page: source,
                controls: Some(controls),
            } if source == page && !controls.declarations.is_empty() => {
                assert_eq!(controls.declarations[0].id, "level");
                first_document = Some(controls.document);
                set_level(&mut commands, page, controls.document, 2.0);
                set_level(&mut commands, page, controls.document, 0.75);
                last_declaration = Some(controls);
            }
            Event::Controls { page: source, controls } if source == page => last_declaration = controls,
            Event::Frame { page: source, frame } if source == page => {
                assert_eq!(frame.revision, 1);
                assert_eq!(frame.descriptor.extent, extent);
                let consumer = transfer.get_or_insert_with(|| {
                    SharedTexturePublisher::new(id, frame.descriptor, &GpuFrameBudget::new(16_000_000)).unwrap()
                });
                let handle = duplicate_frame_handle(child.0.as_handle(), frame).unwrap();
                if consumer.copy_keyed(handle.as_handle(), [0, 0], 1, 0).unwrap() {
                    assert_eq!(
                        consumer.latest_frame().as_ref().map(|image| image.descriptor()),
                        Some(frame.descriptor)
                    );
                    pictures += 1;
                }
                drop(handle);
                send(
                    &mut commands,
                    Command::ReleaseFrame {
                        page,
                        sequence: frame.sequence,
                    },
                );
            }
            Event::Error { message, .. } => panic!("Web helper error: {message}"),
            _ => {}
        }
        if loaded && pictures >= 2 && !input_sent {
            for position in [[0.5, 0.5], [0.5, 0.1]] {
                for down in [true, false] {
                    send(
                        &mut commands,
                        Command::Input {
                            page,
                            input: Input::Button {
                                position,
                                modifiers: Modifiers::default(),
                                button: Button::Left,
                                down,
                                count: 1,
                            },
                        },
                    );
                }
            }
            send(
                &mut commands,
                Command::Input {
                    page,
                    input: Input::Text {
                        text: "Show €".into()
                    },
                },
            );
            input_sent = true;
        }
    }
    drop(transfer);
    let resized = Extent2D::new(400, 240).unwrap();
    send(
        &mut commands,
        Command::Resize {
            page,
            extent: resized,
            revision: 2,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Frame { page: source, frame } if source == page => {
                send(
                    &mut commands,
                    Command::ReleaseFrame {
                        page,
                        sequence: frame.sequence,
                    },
                );
                if frame.revision == 2 {
                    assert_eq!(frame.descriptor.extent, resized);
                    break;
                }
            }
            Event::Error { message, .. } => panic!("Web helper error: {message}"),
            _ => {}
        }
    }
    send(&mut commands, Command::Reload { page });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut new_document = false;
    loop {
        observed.extend(page_events.try_iter());
        assert!(!observed.contains("/unexpected-control"));
        if observed.contains("/control-reloaded") {
            break;
        }
        match receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Frame { page: source, frame } if source == page => send(
                &mut commands,
                Command::ReleaseFrame {
                    page,
                    sequence: frame.sequence,
                },
            ),
            Event::Controls {
                page: source,
                controls: Some(controls),
            } if source == page && !controls.declarations.is_empty() => {
                assert!(!new_document);
                new_document = true;
                let previous = first_document.unwrap();
                assert_ne!(controls.document, previous);
                set_level(&mut commands, page, previous, 0.25);
                set_level(&mut commands, page, controls.document, 0.5);
            }
            Event::Error { message, .. } => panic!("Web helper error: {message}"),
            _ => {}
        }
    }
    assert!(new_document);
    send(&mut commands, Command::Close { page });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Frame { page: source, frame } if source == page => {
                send(
                    &mut commands,
                    Command::ReleaseFrame {
                        page,
                        sequence: frame.sequence,
                    },
                );
            }
            Event::Closed { page: source } if source == page => break,
            Event::Error { message, .. } => panic!("Web helper error: {message}"),
            _ => {}
        }
    }
    send(&mut commands, Command::Shutdown);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline, "CEF subprocess did not close");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn send(commands: &mut ChildStdin, command: Command) {
    serde_json::to_writer(&mut *commands, &command).unwrap();
    commands.write_all(b"\n").unwrap();
    commands.flush().unwrap();
}

fn set_level(commands: &mut ChildStdin, page: Uuid, document: Uuid, value: f64) {
    send(
        commands,
        Command::SetControl {
            page,
            document,
            id: "level".into(),
            value: ControlValue::Number(value),
        },
    );
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn page_server() -> (String, Receiver<&'static str>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (events, received) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            connection.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut request = String::new();
            if BufReader::new(&connection).read_line(&mut request).is_err() {
                continue;
            }
            let target = request.split_whitespace().nth(1);
            if let Some(report) = FIRST_REPORTS
                .into_iter()
                .chain(LATER_REPORTS)
                .find(|&report| Some(report) == target)
            {
                let _ = events.try_send(report);
            }
            let page = if target == Some("/") {
                include_str!("fixtures/page.html")
            } else {
                ""
            };
            let _ = write!(
                connection,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
        }
    });
    (format!("http://{address}/"), received)
}
