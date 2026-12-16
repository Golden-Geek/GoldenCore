use std::{
    env, fs,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use golden_io::owned_process::{
    CONTROL_HANDLE_ARGUMENT, ProcessSpec, RootProcessState, SuspendedProcess, has_macos_native_owner,
    take_inherited_control,
};

const WAIT: Duration = Duration::from_secs(8);

pub(super) fn run() {
    let args: Vec<_> = env::args_os().collect();
    match args.get(1).and_then(|mode| mode.to_str()) {
        Some("--owner-host") => owner_host(Path::new(&args[2])),
        Some("--helper") => helper(&args),
        Some("--noop") => {}
        _ => {
            assert!(
                has_macos_native_owner(),
                "run this fixture with ordinary user credentials"
            );
            abort_and_exec_failure();
            check_control_and_limit();
            check_write_deadline();
            check_owner_process_death();
            println!(
                "macOS owner verified execution gating, descriptor isolation, hard fork and spawn limits, and retirement after owner death"
            );
        }
    }
}

fn spec(directory: &Path) -> ProcessSpec {
    let mut launch = ProcessSpec::new(env::current_exe().unwrap());
    launch.arguments.push("--helper".into());
    launch.directory = Some(directory.to_path_buf());
    launch.environment = Some(vec![("GOLDEN_OWNER_FIXTURE".into(), "explicit".into())]);
    launch
}

fn abort_and_exec_failure() {
    let directory = tempfile::tempdir().unwrap();
    let (candidate, _) = SuspendedProcess::create_with_control(&spec(directory.path())).unwrap();
    assert_eq!(candidate.snapshot().unwrap().root, RootProcessState::Running);
    candidate.terminate(1).unwrap();
    assert!(candidate.wait_tree(WAIT).unwrap());
    assert!(!directory.path().join("entered").exists());
    let launch = ProcessSpec::new(directory.path().join("missing-executable"));
    let result = SuspendedProcess::create(&launch);
    assert_eq!(result.err().unwrap().error().kind(), io::ErrorKind::NotFound);
    let staged = directory.path().join("staged-image");
    fs::copy(env::current_exe().unwrap(), &staged).unwrap();
    let launch = ProcessSpec::new(&staged);
    let candidate = SuspendedProcess::create(&launch).unwrap();
    fs::rename(&staged, directory.path().join("old-image")).unwrap();
    fs::copy(env::current_exe().unwrap(), &staged).unwrap();
    let (error, owner) = candidate.resume().err().unwrap().into_parts();
    assert_eq!(error.raw_os_error(), Some(libc::ESTALE));
    assert!(owner.wait_tree(WAIT).unwrap());
}

fn check_control_and_limit() {
    let directory = tempfile::tempdir().unwrap();
    let sentinel = fs::File::open("/dev/null").unwrap();
    // SAFETY: this reserves an inheritable descriptor to check that it is excluded.
    let fd = unsafe { libc::fcntl(sentinel.as_raw_fd(), libc::F_DUPFD, 64) };
    assert!(fd >= 64);
    let sentinel = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut launch = spec(directory.path());
    launch.arguments.push(sentinel.as_raw_fd().to_string().into());
    let (candidate, mut pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
    assert!(!pipe.wait_readable(Instant::now() + Duration::from_millis(25)).unwrap());
    assert!(!directory.path().join("entered").exists());
    let process = candidate.resume().unwrap();
    let deadline = Instant::now() + WAIT;
    pipe.until(deadline).write_all(&[7]).unwrap();
    let mut result = [0];
    pipe.until(deadline).read_exact(&mut result).unwrap();
    assert_eq!(result, [7]);
    assert!(process.wait_tree(WAIT).unwrap());
    assert_eq!(process.snapshot().unwrap().root, RootProcessState::Exited(0));
}

fn check_write_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let mut launch = spec(directory.path());
    launch.arguments.push("--hold".into());
    let (candidate, mut pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
    let process = candidate.resume().unwrap();
    let error = pipe
        .until(Instant::now() + Duration::from_millis(50))
        .write_all(&vec![0; 4 * 1024 * 1024])
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    process.terminate(1).unwrap();
    assert!(process.wait_tree(WAIT).unwrap());
}

fn owner_host(directory: &Path) {
    let mut launch = spec(directory);
    launch.arguments.push("--hold".into());
    let (candidate, _pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
    let process = candidate.resume().unwrap();
    fs::write(directory.join("native-pid.tmp"), process.id().to_string()).unwrap();
    fs::rename(directory.join("native-pid.tmp"), directory.join("native-pid")).unwrap();
    thread::sleep(Duration::from_secs(120));
    drop(process);
}

fn check_owner_process_death() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = Command::new(env::current_exe().unwrap())
        .arg("--owner-host")
        .arg(directory.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let pid = loop {
        if let Ok(pid) = fs::read_to_string(directory.path().join("native-pid")) {
            break pid.parse::<libc::pid_t>().unwrap();
        }
        assert!(host.try_wait().unwrap().is_none() && Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    };
    let lifetime = exit_watch(pid);
    host.kill().unwrap();
    assert!(!host.wait().unwrap().success());
    let timeout = libc::timespec {
        tv_sec: WAIT.as_secs() as libc::time_t,
        tv_nsec: 0,
    };
    let mut event = std::mem::MaybeUninit::<libc::kevent>::zeroed();
    // SAFETY: event points to a single writable kevent slot on the owned kqueue.
    assert_eq!(
        unsafe {
            libc::kevent(
                lifetime.as_raw_fd(),
                std::ptr::null(),
                0,
                event.as_mut_ptr(),
                1,
                &timeout,
            )
        },
        1
    );
    let event = unsafe { event.assume_init() };
    let event_id = event.ident;
    let flags = event.fflags;
    assert_eq!(event_id, pid as libc::uintptr_t);
    assert_ne!(flags & libc::NOTE_EXIT, 0);
}

fn exit_watch(pid: libc::pid_t) -> OwnedFd {
    let kqueue = unsafe { libc::kqueue() };
    assert!(kqueue >= 0);
    let kqueue = unsafe { OwnedFd::from_raw_fd(kqueue) };
    let filter = libc::kevent {
        ident: pid as libc::uintptr_t,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: filter registers an exit watch for the fixture's live process.
    assert_eq!(
        unsafe {
            libc::kevent(
                kqueue.as_raw_fd(),
                &filter,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        },
        0
    );
    kqueue
}

fn helper(args: &[std::ffi::OsString]) {
    assert_eq!(env::var("GOLDEN_OWNER_FIXTURE").unwrap(), "explicit");
    assert!(env::var_os("PATH").is_none());
    let argument = args.last().unwrap();
    assert!(argument.to_str().unwrap().starts_with(CONTROL_HANDLE_ARGUMENT));
    if let Some(sentinel) = args.get(2).and_then(|value| value.to_str()?.parse::<i32>().ok()) {
        // SAFETY: checking descriptor status does not take ownership.
        assert_eq!(unsafe { libc::fcntl(sentinel, libc::F_GETFD) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EBADF));
    }
    // SAFETY: this branch is the target of an owned launch and claims the endpoint once.
    let mut pipe = unsafe { take_inherited_control(argument) }.unwrap();
    fs::write("entered", b"yes").unwrap();
    if args.get(2).is_some_and(|argument| argument == "--hold") {
        thread::sleep(Duration::from_secs(120));
        return;
    }
    assert_process_creation_refused(PathBuf::from(&args[0]));
    thread::spawn(|| ()).join().unwrap();
    let mut probe = [0];
    pipe.read_exact(&mut probe).unwrap();
    pipe.write_all(&probe).unwrap();
}

fn assert_process_creation_refused(executable: PathBuf) {
    let mut limit = libc::rlimit {
        rlim_cur: 1,
        rlim_max: 1,
    };
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut limit) }, 0);
    assert_eq!((limit.rlim_cur, limit.rlim_max), (0, 0));
    limit.rlim_max = 1;
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &limit) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));
    // SAFETY: the unexpected child path exits immediately without running fixture logic.
    let child = unsafe { libc::fork() };
    if child == 0 {
        unsafe { libc::_exit(125) };
    }
    if child > 0 {
        unsafe { libc::waitpid(child, std::ptr::null_mut(), 0) };
        panic!("macOS helper unexpectedly forked");
    }
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EAGAIN));
    let spawn = Command::new(executable).arg("--noop").spawn();
    match spawn {
        Err(error) => assert_eq!(error.raw_os_error(), Some(libc::EAGAIN)),
        Ok(mut child) => {
            let _ = child.wait();
            panic!("macOS helper unexpectedly spawned another executable");
        }
    }
}
