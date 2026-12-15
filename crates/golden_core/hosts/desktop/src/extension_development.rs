use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use golden_engine::{
    app::ProjectLifecycle,
    application::{ExtensionDevelopmentCandidate, ExtensionDevelopmentSession, ProductionRuntime},
    extensions::{Diagnostic, DiagnosticCode, DiagnosticPhase, PackageId},
};
use serde_json::{Value, json};
use uuid::Uuid;

const TICK: Duration = Duration::from_millis(25);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const FRAME_TIMEOUT: Duration = Duration::from_secs(10);
const RETIRE_TIMEOUT: Duration = Duration::from_secs(2);

/// A separate, opt-in local channel owned by the desktop or headless host.
pub(crate) struct DevelopmentServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DevelopmentServer {
    pub fn start<T: ProjectLifecycle + 'static>(runtime: ProductionRuntime<T>, package: PackageId) -> io::Result<Self> {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let token = Uuid::new_v4().simple().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let running = stop.clone();
        let thread = thread::Builder::new()
            .name("golden-extension-development".into())
            .spawn(move || {
                let mut stdout = io::stdout().lock();
                if writeln!(
                    stdout,
                    "GOLDEN_EXTENSION_DEVELOPMENT=golden-dev://127.0.0.1:{port}/{token}"
                )
                .and_then(|_| stdout.flush())
                .is_err()
                {
                    return;
                }
                drop(stdout);
                while !running.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((socket, _)) => {
                            let _ = serve(socket, &runtime, &package, token.as_bytes(), &running);
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => thread::park_timeout(TICK),
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for DevelopmentServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

struct Job {
    revision: u32,
    candidate: ExtensionDevelopmentCandidate,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Pending {
    stopped: bool,
    newest: Option<Job>,
}

fn serve<T: ProjectLifecycle + 'static>(
    mut socket: TcpStream,
    runtime: &ProductionRuntime<T>,
    package: &PackageId,
    token: &[u8],
    stopping: &AtomicBool,
) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(TICK))?;
    socket.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let mut supplied = [0; 32];
    read_frame(&mut socket, &mut supplied, stopping, Some(HANDSHAKE_TIMEOUT))?;
    if token.len() != supplied.len() || token.iter().zip(supplied).fold(0, |diff, (a, b)| diff | (a ^ b)) != 0 {
        return Err(io::Error::from(ErrorKind::PermissionDenied));
    }
    let manager = runtime.extensions();
    let session = match manager.start_development(package.clone(), Default::default()) {
        Ok(session) => session,
        Err(diagnostic) => return write_packet(&mut socket, &json!({"event": "rejected", "diagnostic": diagnostic})),
    };
    let result = exchange(&mut socket, runtime, &session, stopping);
    let deadline = Instant::now() + RETIRE_TIMEOUT;
    loop {
        match manager.stop_development(&session) {
            Ok(_) => {
                let _ = write_packet(&mut socket, &json!({"event": "detached"}));
                break;
            }
            Err(error)
                if Instant::now() < deadline
                    && matches!(
                        error.code,
                        DiagnosticCode::Busy
                            | DiagnosticCode::Deferred
                            | DiagnosticCode::StaleGeneration
                            | DiagnosticCode::StaleProject
                            | DiagnosticCode::RevisionConflict
                    ) =>
            {
                thread::park_timeout(TICK);
            }
            Err(error) => {
                let _ = write_packet(&mut socket, &json!({"event": "rejected", "diagnostic": error}));
                break;
            }
        }
    }
    result
}

fn exchange<T: ProjectLifecycle + 'static>(
    reader: &mut TcpStream,
    runtime: &ProductionRuntime<T>,
    session: &ExtensionDevelopmentSession,
    stopping: &AtomicBool,
) -> io::Result<()> {
    let registry = runtime.extension_registry();
    let sdk = registry.description();
    let maximum = sdk.archive_limits.max_archive_bytes;
    write_packet(
        reader,
        &json!({
            "event": "hello", "protocol": 1, "package": session.package(), "attachment": session.attachment(),
            "sdk": sdk, "maxArchiveBytes": maximum,
        }),
    )?;
    let mut writer = reader.try_clone()?;
    let (pending, wake) = (Mutex::new(Pending::default()), Condvar::new());
    let manager = runtime.extensions();
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            loop {
                let mut queue = wake
                    .wait_while(pending.lock().expect("development inbox poisoned"), |queue| {
                        !queue.stopped && queue.newest.is_none()
                    })
                    .expect("development inbox poisoned");
                if queue.stopped {
                    return;
                }
                let Job {
                    revision,
                    candidate,
                    bytes,
                } = queue.newest.take().expect("notified development job");
                drop(queue);
                let receipt = manager
                    .prepare_development_candidate(candidate, bytes)
                    .and_then(|prepared| manager.commit(prepared));
                let packet = match receipt {
                    Ok(status) => json!({
                        "event": "applied", "revision": revision, "epoch": status.epoch,
                        "active": status.active.get(session.package()),
                    }),
                    Err(diagnostic) => json!({"event": "rejected", "revision": revision, "diagnostic": diagnostic}),
                };
                if write_packet(&mut writer, &packet).is_err() {
                    let _ = writer.shutdown(Shutdown::Both);
                    return;
                }
            }
        });
        let received = (|| {
            let mut newest = 0;
            let mut candidate = None;
            loop {
                let mut header = [0; 9];
                read_frame(reader, &mut header, stopping, None)?;
                let revision = u32::from_be_bytes(header[1..5].try_into().expect("development revision"));
                let length = u32::from_be_bytes(header[5..9].try_into().expect("development size"));
                match header[0] {
                    1 if length == 0 && revision > newest => {
                        newest = revision;
                        candidate = Some(manager.advance_development(session).map_err(io::Error::other)?);
                        pending.lock().expect("development inbox poisoned").newest = None;
                    }
                    2 if revision == newest && (1..=maximum).contains(&length) => {
                        let ticket = candidate.take().ok_or_else(invalid_frame)?;
                        let mut bytes = vec![0; length as usize];
                        read_frame(reader, &mut bytes, stopping, Some(FRAME_TIMEOUT))?;
                        pending.lock().expect("development inbox poisoned").newest = Some(Job {
                            revision,
                            candidate: ticket,
                            bytes,
                        });
                        wake.notify_one();
                    }
                    3 if revision == 0 && length == 0 => return Ok(()),
                    _ => return Err(invalid_frame()),
                }
            }
        })();
        let _ = manager.advance_development(session);
        {
            let mut queue = pending.lock().expect("development inbox poisoned");
            queue.stopped = true;
            queue.newest = None;
        }
        wake.notify_one();
        worker
            .join()
            .map_err(|_| io::Error::other("development preparation worker failed"))?;
        if received
            .as_ref()
            .is_err_and(|error| error.kind() == ErrorKind::InvalidData)
        {
            let issue = Diagnostic::new(
                DiagnosticPhase::Inspect,
                DiagnosticCode::InvalidPayload,
                "invalid development frame",
            );
            let _ = write_packet(reader, &json!({"event": "rejected", "diagnostic": issue}));
        }
        received
    })
}

fn read_frame(
    socket: &mut TcpStream,
    mut bytes: &mut [u8],
    stopping: &AtomicBool,
    timeout: Option<Duration>,
) -> io::Result<()> {
    let mut deadline = timeout.map(|limit| Instant::now() + limit);
    while !bytes.is_empty() {
        if stopping.load(Ordering::Acquire) {
            return Err(io::Error::from(ErrorKind::ConnectionAborted));
        }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(io::Error::from(ErrorKind::TimedOut));
        }
        match socket.read(bytes) {
            Ok(0) => return Err(io::Error::from(ErrorKind::UnexpectedEof)),
            Ok(count) => {
                bytes = &mut bytes[count..];
                deadline.get_or_insert_with(|| Instant::now() + FRAME_TIMEOUT);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn write_packet(socket: &mut TcpStream, packet: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(packet)?;
    let length = u32::try_from(bytes.len()).map_err(|_| invalid_frame())?;
    socket.write_all(&length.to_be_bytes())?;
    socket.write_all(&bytes)
}

fn invalid_frame() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid development frame")
}
