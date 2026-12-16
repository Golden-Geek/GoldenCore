use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

use golden_io::owned_process::{ControlPipe, ProcessSpec, SuspendedProcess};

use crate::extensions::{
    ContentDigest, ContractResult, Diagnostic, DiagnosticCode, PackageFile,
    native_helper::{
        NATIVE_HANDSHAKE_TIMEOUT, NativeCredit, NativeFraming, NativeHelperLaunch, NativeHostFrame,
        NativeHostHandshake, NativeHostPolicy, NativeIdentity, NativePeer, NativeRetirementReason, NativeRunDirectory,
        NativeSession, NativeWrite,
    },
};

use super::{NativeControl, extension_error};

const POLL: Duration = Duration::from_millis(25);
const FRAME_IO: Duration = Duration::from_millis(250);
const SHUTDOWN: Duration = Duration::from_secs(2);
const FILE_SHARE_READ: u32 = 1;
const CONTROL_BUDGET: NativeCredit = NativeCredit { frames: 4, bytes: 4096 };

struct Bundle {
    // Close the read pins before the staging directory attempts deletion.
    _files: Vec<File>,
    _directory: NativeRunDirectory,
    spec: ProcessSpec,
}

impl Bundle {
    fn stage(launch: &NativeHelperLaunch<'_>) -> io::Result<Self> {
        let directory = launch.create_run_directory()?;
        let root = directory.path();
        let entry = &launch.target().executable;
        let mut files = vec![write_payload(root, entry, launch.executable())?];
        for (file, bytes) in launch.dependencies() {
            files.push(write_payload(root, file, bytes)?);
        }
        let executable = root.join(entry.path.as_str());
        let mut spec = ProcessSpec::new(&executable);
        spec.directory = executable.parent().map(Path::to_path_buf);
        spec.environment = Some(
            ["SystemRoot", "WINDIR"]
                .into_iter()
                .filter_map(|name| std::env::var_os(name).map(|value| (OsString::from(name), value)))
                .collect(),
        );
        spec.validate()?;
        Ok(Self {
            _files: files,
            _directory: directory,
            spec,
        })
    }
}

fn write_payload(root: &Path, file: &PackageFile, bytes: &[u8]) -> io::Result<File> {
    let path: PathBuf = root.join(file.path.as_str());
    fs::create_dir_all(path.parent().expect("package path has a staging parent"))?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(&path)?;
    output.write_all(bytes)?;
    drop(output);
    // Deny replacement, rename, and writes while the verified payload is staged.
    let mut pinned = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&path)?;
    let mut reopened = Vec::with_capacity(file.bytes as usize);
    (&mut pinned)
        .take(u64::from(file.bytes) + 1)
        .read_to_end(&mut reopened)?;
    if reopened.len() != file.bytes as usize || ContentDigest::hash(&reopened) != file.sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "staged native payload changed",
        ));
    }
    Ok(pinned)
}

pub(super) fn start(control: &Arc<NativeControl>, launch: &NativeHelperLaunch<'_>) -> ContractResult<()> {
    let bundle = Bundle::stage(launch).map_err(|error| {
        control.retired.store(true, Ordering::Release);
        extension_error(
            DiagnosticCode::Rejected,
            format!("native bundle staging failed: {error}"),
        )
    })?;
    let identity = control.identity();
    let handshake = NativeIdentity {
        package: identity.selection.package.clone(),
        archive_digest: identity.selection.digest,
        variant: launch.target().variant.clone(),
        generation: identity.generation,
    };
    let owner = control.clone();
    let (ready, result) = mpsc::channel();
    let resume_gate = Arc::new(Mutex::new(()));
    let worker_gate = resume_gate.clone();
    thread::Builder::new()
        .name("golden-native-owner".into())
        .spawn(move || {
            run(&owner, &worker_gate, &bundle.spec, handshake, ready);
            drop(bundle);
            owner.retired.store(true, Ordering::Release);
        })
        .map_err(|error| {
            control.retired.store(true, Ordering::Release);
            extension_error(
                DiagnosticCode::Unavailable,
                format!("native owner could not start: {error}"),
            )
        })?;
    match result.recv_timeout(NATIVE_HANDSHAKE_TIMEOUT + POLL) {
        Ok(result) => result,
        Err(_) => {
            // Return the profile fence only after any ongoing resume has
            // finished or the waiting owner can observe cancellation.
            let _resume = resume_gate.lock().expect("native resume gate poisoned");
            let issue = extension_error(
                DiagnosticCode::Unavailable,
                "native helper did not complete its handshake",
            );
            control.fail((*issue).clone());
            Err(issue)
        }
    }
}

fn run(
    control: &NativeControl,
    resume_gate: &Mutex<()>,
    spec: &ProcessSpec,
    identity: NativeIdentity,
    ready: mpsc::Sender<ContractResult<()>>,
) {
    let fail = |issue: Box<Diagnostic>| {
        control.fail((*issue).clone());
        let _ = ready.send(Err(issue));
    };
    let clock = Instant::now();
    let (suspended, mut pipe) = match SuspendedProcess::create_with_control(spec) {
        Ok(process) => process,
        Err(error) => {
            let (error, owner) = error.into_parts();
            fail(extension_error(
                DiagnosticCode::Unavailable,
                format!("native helper could not start: {error}"),
            ));
            if let Some(owner) = owner {
                retire(None, || owner.terminate(1), |time| owner.wait_tree(time));
            }
            return;
        }
    };
    let gate = resume_gate.lock().expect("native resume gate poisoned");
    if control.stop.load(Ordering::Acquire) || clock.elapsed() >= NATIVE_HANDSHAKE_TIMEOUT {
        drop(gate);
        fail(extension_error(
            DiagnosticCode::Cancelled,
            "native helper start was cancelled",
        ));
        retire(None, || suspended.terminate(1), |time| suspended.wait_tree(time));
        return;
    }
    let process = suspended.resume();
    drop(gate);
    let process = match process {
        Ok(process) => process,
        Err(error) => {
            let (error, owner) = error.into_parts();
            fail(extension_error(
                DiagnosticCode::Unavailable,
                format!("native helper could not resume: {error}"),
            ));
            retire(None, || owner.terminate(1), |time| owner.wait_tree(time));
            return;
        }
    };
    let grace = match negotiate(control, &mut pipe, identity, clock) {
        Ok(mut session) => {
            if ready.send(Ok(())).is_err() {
                control.cancel();
            }
            match drive(control, &mut pipe, &mut session, clock) {
                Ok(grace) => grace,
                Err(issue) => {
                    control.fail(*issue);
                    None
                }
            }
        }
        Err(issue) => {
            fail(issue);
            None
        }
    };
    drop(pipe);
    retire(grace, || process.terminate(1), |time| process.wait_tree(time));
}

fn negotiate(
    control: &NativeControl,
    pipe: &mut ControlPipe,
    identity: NativeIdentity,
    clock: Instant,
) -> ContractResult<NativeSession> {
    let expires = clock + NATIVE_HANDSHAKE_TIMEOUT;
    let policy = NativeHostPolicy {
        features: vec![],
        routes: vec![],
        max_frame_bytes: CONTROL_BUDGET.bytes,
        to_host_credit: CONTROL_BUDGET,
        to_helper_credit: CONTROL_BUDGET,
    };
    let handshake = NativeHostHandshake::new(identity, policy).map_err(protocol)?;
    loop {
        if control.stop.load(Ordering::Acquire) {
            return Err(extension_error(
                DiagnosticCode::Cancelled,
                "native helper start was cancelled",
            ));
        }
        let now = Instant::now();
        if now >= expires {
            return Err(extension_error(
                DiagnosticCode::Unavailable,
                "native helper handshake expired",
            ));
        }
        if pipe.wait_readable((now + POLL).min(expires)).map_err(transport)? {
            break;
        }
    }
    let codec = NativeFraming::default();
    let mut io = pipe.until(expires);
    let offer = codec.read_helper(&mut io).map_err(protocol)?.ok_or_else(|| {
        extension_error(
            DiagnosticCode::Unavailable,
            "native helper disconnected during handshake",
        )
    })?;
    let accepted = handshake.admit(offer, clock.elapsed()).map_err(protocol)?;
    let session =
        NativeSession::new_at(NativePeer::Host, accepted.clone(), vec![], clock.elapsed()).map_err(protocol)?;
    codec
        .write_host(&mut io, &NativeHostFrame::Accept { session: accepted })
        .map_err(transport)?;
    Ok(session)
}

fn drive(
    control: &NativeControl,
    pipe: &mut ControlPipe,
    session: &mut NativeSession,
    clock: Instant,
) -> ContractResult<Option<Instant>> {
    let mut closing = None;
    loop {
        let now = Instant::now();
        if closing.is_none() && control.stop.load(Ordering::Acquire) {
            session.begin_shutdown(clock.elapsed()).map_err(protocol)?;
            closing = Some(now + SHUTDOWN);
        }
        let write = session.write_next(&mut pipe.until(now + FRAME_IO), clock.elapsed());
        if let Some(report) = session.take_retirement() {
            return terminal(report.reason, closing);
        }
        if write.map_err(protocol)? == NativeWrite::Sent {
            continue;
        }
        if pipe.wait_readable(now + POLL).map_err(transport)? {
            let received = session.read_next(&mut pipe.until(Instant::now() + FRAME_IO), || clock.elapsed());
            if let Some(report) = session.take_retirement() {
                return terminal(report.reason, closing);
            }
            received.map_err(protocol)?;
        }
    }
}

fn terminal(reason: NativeRetirementReason, closing: Option<Instant>) -> ContractResult<Option<Instant>> {
    if reason == NativeRetirementReason::GracefulShutdown && closing.is_some() {
        return Ok(closing);
    }
    Err(extension_error(
        DiagnosticCode::Unavailable,
        format!("native helper control ended: {reason:?}"),
    ))
}

fn retire(grace: Option<Instant>, terminate: impl Fn() -> io::Result<()>, wait: impl Fn(Duration) -> io::Result<bool>) {
    if grace.is_some_and(|deadline| wait(deadline.saturating_duration_since(Instant::now())).unwrap_or(false)) {
        return;
    }
    let _ = terminate();
    while !wait(FRAME_IO).unwrap_or(false) {
        // A failed observation retains the owner, payloads and slot.
        thread::sleep(FRAME_IO);
        let _ = terminate();
    }
}

fn protocol(error: impl std::fmt::Display) -> Box<Diagnostic> {
    extension_error(DiagnosticCode::Rejected, format!("native control protocol: {error}"))
}

fn transport(error: impl std::fmt::Display) -> Box<Diagnostic> {
    extension_error(
        DiagnosticCode::Unavailable,
        format!("native control transport: {error}"),
    )
}
