use std::{
    collections::BTreeSet,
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
    extensions::{
        ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionDevelopmentPhase as Phase,
        ExtensionDevelopmentStatus, PackageId, PermissionScope,
    },
};
use serde_json::{Value, json};
use uuid::Uuid;

const TICK: Duration = Duration::from_millis(25);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const FRAME_TIMEOUT: Duration = Duration::from_secs(10);
const RETIRE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_BUILD_FEEDBACK: u32 = 16 * 1024;
const MAX_BUILD_DIAGNOSTICS: usize = 8;

type Feedback = Arc<Mutex<ExtensionDevelopmentStatus>>;

/// A separate, opt-in local channel owned by the desktop or headless host.
pub(crate) struct DevelopmentServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<ContractResult<()>>>,
    feedback: Feedback,
}

impl DevelopmentServer {
    pub fn start<T: ProjectLifecycle + 'static>(
        runtime: ProductionRuntime<T>,
        package: PackageId,
        permissions: BTreeSet<PermissionScope>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let token = Uuid::new_v4().simple().to_string();
        let feedback = Arc::new(Mutex::new(ExtensionDevelopmentStatus {
            package,
            address: format!("golden-dev://127.0.0.1:{port}/{token}"),
            phase: Phase::Waiting,
            revision: None,
            diagnostics: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let running = stop.clone();
        let progress = feedback.clone();
        let thread = thread::Builder::new()
            .name("golden-extension-development".into())
            .spawn(move || {
                while !running.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((socket, _)) => {
                            serve(socket, &runtime, token.as_bytes(), &permissions, &progress, &running)?;
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => thread::park_timeout(TICK),
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        Err(error) => return Err(unavailable(error)),
                    }
                }
                Ok(())
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
            feedback,
        })
    }

    pub fn status(&self) -> ExtensionDevelopmentStatus {
        self.feedback.lock().expect("development feedback poisoned").clone()
    }

    pub fn print_address(&self) -> io::Result<()> {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "GOLDEN_EXTENSION_DEVELOPMENT={}", self.status().address)?;
        stdout.flush()
    }

    pub fn stop(mut self) -> ContractResult<()> {
        self.join()
    }

    fn join(&mut self) -> ContractResult<()> {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            thread
                .join()
                .map_err(|_| unavailable("development worker stopped unexpectedly"))??;
        }
        Ok(())
    }
}

impl Drop for DevelopmentServer {
    fn drop(&mut self) {
        let _ = self.join();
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
    token: &[u8],
    permissions: &BTreeSet<PermissionScope>,
    feedback: &Feedback,
    stopping: &AtomicBool,
) -> ContractResult<()> {
    if authenticate(&mut socket, token, stopping).is_err() {
        return Ok(());
    }
    let manager = runtime.extensions();
    let package = feedback.lock().expect("development feedback poisoned").package.clone();
    let session = match manager.start_development(package, permissions.clone()) {
        Ok(session) => session,
        Err(diagnostic) => {
            publish(feedback, Phase::Failed, None, vec![(*diagnostic).clone()]);
            let _ = write_packet(&mut socket, &json!({"event": "rejected", "diagnostic": diagnostic}));
            return Ok(());
        }
    };
    publish(feedback, Phase::Connected, None, Vec::new());
    let _ = exchange(&mut socket, runtime, &session, feedback, stopping);
    let deadline = Instant::now() + RETIRE_TIMEOUT;
    loop {
        match manager.stop_development(&session) {
            Ok(_) => {
                publish(feedback, Phase::Waiting, None, Vec::new());
                let _ = write_packet(&mut socket, &json!({"event": "detached"}));
                return Ok(());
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
                publish(feedback, Phase::Failed, None, vec![(*error).clone()]);
                let _ = write_packet(&mut socket, &json!({"event": "rejected", "diagnostic": error}));
                return Err(error);
            }
        }
    }
}

fn authenticate(socket: &mut TcpStream, token: &[u8], stopping: &AtomicBool) -> io::Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(TICK))?;
    socket.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let mut supplied = [0; 32];
    read_frame(socket, &mut supplied, stopping, Some(HANDSHAKE_TIMEOUT))?;
    if token.len() != supplied.len() || token.iter().zip(supplied).fold(0, |diff, (a, b)| diff | (a ^ b)) != 0 {
        return Err(io::Error::from(ErrorKind::PermissionDenied));
    }
    Ok(())
}

fn exchange<T: ProjectLifecycle + 'static>(
    reader: &mut TcpStream,
    runtime: &ProductionRuntime<T>,
    session: &ExtensionDevelopmentSession,
    feedback: &Feedback,
    stopping: &AtomicBool,
) -> io::Result<()> {
    let registry = runtime.extension_registry();
    let sdk = registry.description();
    let maximum = sdk.archive_limits.max_archive_bytes;
    write_packet(
        reader,
        &json!({
            "event": "hello", "protocol": 1, "package": session.package(), "attachment": session.attachment(),
            "sdk": sdk, "maxArchiveBytes": maximum, "maxBuildFeedbackBytes": MAX_BUILD_FEEDBACK,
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
                let prepare_started = Instant::now();
                let prepared = manager.prepare_development_candidate(candidate, bytes);
                let prepare_ms = prepare_started.elapsed().as_secs_f64() * 1000.0;
                let commit_started = Instant::now();
                let receipt = prepared.and_then(|prepared| manager.commit(prepared));
                let commit_ms = commit_started.elapsed().as_secs_f64() * 1000.0;
                let packet = match receipt {
                    Ok(status) => {
                        publish_current(feedback, revision, Phase::Applied, Vec::new());
                        json!({
                            "event": "applied", "revision": revision, "epoch": status.epoch,
                            "active": status.active.get(session.package()),
                            "hostTimingMs": { "prepare": prepare_ms, "commit": commit_ms },
                        })
                    }
                    Err(diagnostic) => {
                        publish_current(feedback, revision, Phase::Failed, vec![(*diagnostic).clone()]);
                        json!({"event": "rejected", "revision": revision, "diagnostic": diagnostic})
                    }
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
                        publish(feedback, Phase::Building, Some(revision), Vec::new());
                        pending.lock().expect("development inbox poisoned").newest = None;
                    }
                    2 if revision == newest && (1..=maximum).contains(&length) => {
                        let ticket = candidate.take().ok_or_else(invalid_frame)?;
                        let mut bytes = vec![0; length as usize];
                        read_frame(reader, &mut bytes, stopping, Some(FRAME_TIMEOUT))?;
                        publish_current(feedback, revision, Phase::Preparing, Vec::new());
                        pending.lock().expect("development inbox poisoned").newest = Some(Job {
                            revision,
                            candidate: ticket,
                            bytes,
                        });
                        wake.notify_one();
                    }
                    4 if revision == newest && (1..=MAX_BUILD_FEEDBACK).contains(&length) => {
                        candidate.take().ok_or_else(invalid_frame)?;
                        let mut bytes = vec![0; length as usize];
                        read_frame(reader, &mut bytes, stopping, Some(FRAME_TIMEOUT))?;
                        let diagnostics: Vec<Diagnostic> =
                            serde_json::from_slice(&bytes).map_err(|_| invalid_frame())?;
                        if diagnostics.is_empty() || diagnostics.len() > MAX_BUILD_DIAGNOSTICS {
                            return Err(invalid_frame());
                        }
                        publish_current(feedback, revision, Phase::Failed, diagnostics);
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

fn publish(feedback: &Feedback, phase: Phase, revision: Option<u32>, diagnostics: Vec<Diagnostic>) {
    let mut feedback = feedback.lock().expect("development feedback poisoned");
    feedback.phase = phase;
    feedback.revision = revision;
    feedback.diagnostics = diagnostics;
}

fn publish_current(feedback: &Feedback, revision: u32, phase: Phase, diagnostics: Vec<Diagnostic>) {
    let mut feedback = feedback.lock().expect("development feedback poisoned");
    if feedback.revision == Some(revision) {
        feedback.phase = phase;
        feedback.diagnostics = diagnostics;
    }
}

fn unavailable(error: impl ToString) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(
        DiagnosticPhase::Inspect,
        DiagnosticCode::Unavailable,
        error.to_string(),
    ))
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
