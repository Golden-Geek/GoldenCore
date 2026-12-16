use std::{
    env, fs,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use golden_io::owned_process::{
    CONTROL_HANDLE_ARGUMENT, ControlPipe, ProcessSpec, RootProcessState, SuspendedProcess, take_inherited_control,
};

const WAIT: Duration = Duration::from_secs(8);

pub(super) fn run() {
    let args: Vec<_> = env::args_os().collect();
    match args.get(1).and_then(|mode| mode.to_str()) {
        Some("--missing-delegation") => check_missing_delegation(),
        Some("--owner-host") => owner_host(Path::new(&args[2])),
        Some("--descendant") => thread::sleep(Duration::from_secs(120)),
        Some("--helper") => helper(&args),
        _ => {
            check_abandoned_candidate();
            check_exec_failure();
            check_pinned_image();
            check_control_and_detached_descendant();
            check_write_deadline();
            check_owner_process_death();
            println!(
                "Linux owner verified attachment before execution, socket deadlines, detached descendants, and cleanup after owner death"
            );
        }
    }
}

fn spec(mode: &str, directory: &Path) -> ProcessSpec {
    let mut spec = ProcessSpec::new(env::current_exe().unwrap());
    spec.directory = Some(directory.to_path_buf());
    spec.environment = Some(vec![("GOLDEN_OWNER_FIXTURE".into(), "explicit".into())]);
    spec.arguments = ["--helper".into(), mode.into()].into();
    spec
}

fn check_missing_delegation() {
    let directory = tempfile::tempdir().unwrap();
    let error = SuspendedProcess::create_with_control(&spec("no-read", directory.path()))
        .err()
        .unwrap();
    let (error, owner) = error.into_parts();
    assert!(matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
    ));
    assert!(owner.is_none());
    assert!(!directory.path().join("entered").exists());
    println!("An undelegated Linux launch was declined before any target execution");
}

fn child_group(pid: u32) -> PathBuf {
    let membership = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let relative = membership.lines().find_map(|line| line.strip_prefix("0::/")).unwrap();
    assert!(relative.rsplit('/').next().unwrap().starts_with("golden-native-"));
    Path::new("/sys/fs/cgroup").join(relative)
}

fn check_abandoned_candidate() {
    let directory = tempfile::tempdir().unwrap();
    let (suspended, _control) = SuspendedProcess::create_with_control(&spec("no-read", directory.path())).unwrap();
    let group = child_group(suspended.id());
    let snapshot = suspended.snapshot().unwrap();
    assert_eq!(snapshot.root, RootProcessState::Running);
    assert_eq!(snapshot.active_processes, 1);
    assert!(!directory.path().join("entered").exists());
    suspended.terminate(1).unwrap();
    assert!(suspended.wait_tree(WAIT).unwrap());
    assert!(!directory.path().join("entered").exists());
    drop(suspended);
    assert!(!group.exists());
}

fn check_exec_failure() {
    let directory = tempfile::tempdir().unwrap();
    let launch = ProcessSpec::new(directory.path().join("missing-executable"));
    let suspended = SuspendedProcess::create(&launch).unwrap();
    let group = child_group(suspended.id());
    let (error, owner) = suspended.resume().err().unwrap().into_parts();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(owner.wait_tree(WAIT).unwrap());
    drop(owner);
    assert!(!group.exists());
}

fn check_pinned_image() {
    let directory = tempfile::tempdir().unwrap();
    let mut launch = spec("no-read", directory.path());
    launch.executable = directory.path().join("selected");
    fs::copy(env::current_exe().unwrap(), &launch.executable).unwrap();
    let image = fs::File::open(&launch.executable).unwrap();
    let (suspended, _control) = SuspendedProcess::create_with_control_image(&launch, &image).unwrap();
    fs::rename(&launch.executable, directory.path().join("previous")).unwrap();
    fs::write(&launch.executable, "different file").unwrap();
    let process = suspended.resume().unwrap();
    let deadline = Instant::now() + WAIT;
    while !directory.path().join("entered").exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    process.terminate(1).unwrap();
    assert!(process.wait_tree(WAIT).unwrap());
}

fn check_control_and_detached_descendant() {
    let directory = tempfile::tempdir().unwrap();
    let sentinel = fs::File::open("/dev/null").unwrap();
    // SAFETY: this test creates a high numbered inheritable descriptor solely
    // to check that the target never receives it.
    let inheritable = unsafe { libc::fcntl(sentinel.as_raw_fd(), libc::F_DUPFD, 256) };
    assert!(inheritable >= 256);
    let inheritable = unsafe { OwnedFd::from_raw_fd(inheritable) };
    let mut launch = spec("detach", directory.path());
    launch.arguments.push(inheritable.as_raw_fd().to_string().into());
    let (suspended, mut pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
    let group = child_group(suspended.id());
    assert!(!pipe.wait_readable(Instant::now() + Duration::from_millis(25)).unwrap());
    let process = suspended.resume().unwrap();
    pipe.until(Instant::now() + WAIT).write_all(&[7]).unwrap();
    let descendant = read_pid(&mut pipe);
    let descendant_lifetime = pidfd(descendant);
    assert_eq!(child_group(descendant), group);
    let deadline = Instant::now() + WAIT;
    loop {
        let snapshot = process.snapshot().unwrap();
        if snapshot.root == RootProcessState::Exited(0) {
            assert!(!snapshot.tree_exited());
            assert_eq!(snapshot.active_processes, 1);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!process.wait_tree(Duration::from_millis(20)).unwrap());
    process.terminate(1).unwrap();
    assert!(process.wait_tree(WAIT).unwrap());
    wait_pidfd(&descendant_lifetime);
    drop(process);
    assert!(!group.exists());
}

fn check_write_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let (suspended, mut pipe) = SuspendedProcess::create_with_control(&spec("no-read", directory.path())).unwrap();
    let process = suspended.resume().unwrap();
    let error = pipe
        .until(Instant::now() + Duration::from_millis(40))
        .write_all(&vec![0; 4 * 1024 * 1024])
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    process.terminate(1).unwrap();
    assert!(process.wait_tree(WAIT).unwrap());
}

fn check_owner_process_death() {
    let directory = tempfile::tempdir().unwrap();
    let mut host = Command::new(env::current_exe().unwrap())
        .arg("--owner-host")
        .arg(directory.path())
        .spawn()
        .unwrap();
    let marker = directory.path().join("processes");
    let deadline = Instant::now() + WAIT;
    let (root, descendant) = loop {
        if let Ok(pids) = fs::read_to_string(&marker) {
            if let Some((root, descendant)) = pids.trim().split_once(' ') {
                break (root.parse().unwrap(), descendant.parse().unwrap());
            }
        }
        assert!(host.try_wait().unwrap().is_none() && Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    };
    let root_lifetime = pidfd(root);
    let descendant_lifetime = pidfd(descendant);
    let group = child_group(descendant);
    assert_eq!(child_group(root), group);
    host.kill().unwrap();
    assert!(!host.wait().unwrap().success());
    wait_pidfd(&root_lifetime);
    wait_pidfd(&descendant_lifetime);
    let deadline = Instant::now() + WAIT;
    loop {
        if fs::read_to_string(group.join("cgroup.events"))
            .unwrap()
            .lines()
            .any(|entry| entry == "populated 0")
        {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    // The test runner still owns the delegated scope after the crash simulation.
    fs::remove_dir(group).unwrap();
}

fn owner_host(directory: &Path) {
    let (suspended, mut control) = SuspendedProcess::create_with_control(&spec("hold", directory)).unwrap();
    let process = suspended.resume().unwrap();
    let descendant = read_pid(&mut control);
    fs::write(
        directory.join("processes.tmp"),
        format!("{} {descendant}\n", process.id()),
    )
    .unwrap();
    fs::rename(directory.join("processes.tmp"), directory.join("processes")).unwrap();
    thread::sleep(Duration::from_secs(120));
    drop(process);
}

fn helper(args: &[std::ffi::OsString]) {
    assert_eq!(env::var("GOLDEN_OWNER_FIXTURE").unwrap(), "explicit");
    assert!(env::var_os("PATH").is_none());
    let argument = args.last().unwrap();
    assert!(argument.to_str().unwrap().starts_with(CONTROL_HANDLE_ARGUMENT));
    if let Some(sentinel) = args.get(3).and_then(|value| value.to_str()?.parse::<i32>().ok()) {
        // SAFETY: checking descriptor status does not take ownership.
        assert_eq!(unsafe { libc::fcntl(sentinel, libc::F_GETFD) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EBADF));
    }
    // SAFETY: this branch is the target of an owned launch and claims the endpoint once.
    let mut pipe = unsafe { take_inherited_control(argument) }.unwrap();
    assert_ne!(
        unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC,
        0
    );
    fs::write("entered", b"yes").unwrap();
    if args[2] == "no-read" {
        thread::sleep(Duration::from_secs(120));
        return;
    }
    if args[2] == "detach" {
        let mut probe = [0];
        pipe.read_exact(&mut probe).unwrap();
        assert_eq!(probe, [7]);
    }
    let mut leaf = Command::new(env::current_exe().unwrap());
    leaf.arg("--descendant");
    // SAFETY: setsid is async-signal-safe and the fixture starts an independent session.
    unsafe {
        leaf.pre_exec(|| {
            (libc::setsid() != -1)
                .then_some(())
                .ok_or_else(io::Error::last_os_error)
        });
    }
    let leaf = leaf.spawn().unwrap();
    pipe.write_all(&leaf.id().to_le_bytes()).unwrap();
    if args[2] == "hold" {
        thread::sleep(Duration::from_secs(120));
    }
}

fn read_pid(control: &mut ControlPipe) -> u32 {
    let mut bytes = [0; 4];
    control.until(Instant::now() + WAIT).read_exact(&mut bytes).unwrap();
    u32::from_le_bytes(bytes)
}

fn pidfd(pid: u32) -> OwnedFd {
    // SAFETY: this opens a lifetime descriptor for a fixture PID known to be running.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0_u32) };
    assert!(
        fd >= 0,
        "could not observe fixture pid {pid}: {}",
        io::Error::last_os_error()
    );
    unsafe { OwnedFd::from_raw_fd(fd as i32) }
}

fn wait_pidfd(fd: &OwnedFd) {
    let mut ready = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: ready is one writable kernel poll entry.
    assert_eq!(unsafe { libc::poll(&mut ready, 1, WAIT.as_millis() as i32) }, 1);
    assert_ne!(ready.revents & libc::POLLIN, 0);
}
