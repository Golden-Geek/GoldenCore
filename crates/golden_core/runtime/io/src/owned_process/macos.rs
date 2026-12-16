use std::{
    ffi::c_char,
    fs::File,
    io::{self, Read},
    os::fd::{AsFd, AsRawFd, OwnedFd, RawFd},
    os::unix::{fs::MetadataExt, net::UnixStream},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use super::{
    CreateError, ProcessSnapshot, ProcessSpec, RootProcessState,
    unix_control::{CONTROL_FD, ControlPipe},
    unix_launch::{Gate, Launch, duplicate_fd, pointers},
};

const STARTUP: Duration = Duration::from_secs(5);
const CONTROL_IO: Duration = Duration::from_millis(250);
const OWNER_POLL_MS: libc::c_int = 20;
const FIRST_PRIVATE_FD: RawFd = 4;

pub(super) fn available() -> bool {
    // SAFETY: these queries return the current process credentials.
    unsafe {
        let uid = libc::getuid();
        uid != 0 && libc::geteuid() == uid && libc::issetugid() == 0
    }
}

pub(super) fn validate(spec: &ProcessSpec) -> io::Result<()> {
    Launch::new(spec, false).map(|_| ())
}

pub(super) struct Process {
    id: u32,
    gate: Mutex<Option<Gate>>,
    supervisor: Mutex<Supervisor>,
}

impl Process {
    pub(super) fn create(spec: &ProcessSpec) -> Result<Self, CreateError<Self>> {
        Self::start(spec, None)
    }

    pub(super) fn create_with_control(spec: &ProcessSpec, control: OwnedFd) -> Result<Self, CreateError<Self>> {
        Self::start(spec, Some(control))
    }

    fn start(spec: &ProcessSpec, control: Option<OwnedFd>) -> Result<Self, CreateError<Self>> {
        if !available() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "native ownership requires an ordinary macOS user",
            )
            .into());
        }
        let launch = Launch::new(spec, control.is_some())?;
        let image = File::open(&spec.executable)?.metadata()?;
        if !image.is_file() || image.mode() & 0o6000 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native helper must be a regular, unprivileged executable",
            )
            .into());
        }

        let (owner, supervisor_socket) = UnixStream::pair()?;
        let (start, gate_socket) = UnixStream::pair()?;
        let (status, error_socket) = UnixStream::pair()?;
        let owner = ControlPipe::nonblocking(owner)?;
        let start = ControlPipe::nonblocking(start)?;
        let status = ControlPipe::nonblocking(status)?;
        let supervisor = duplicate_fd(supervisor_socket.as_fd(), FIRST_PRIVATE_FD)?;
        let gate = duplicate_fd(gate_socket.as_fd(), FIRST_PRIVATE_FD)?;
        let error = duplicate_fd(error_socket.as_fd(), FIRST_PRIVATE_FD)?;
        drop((supervisor_socket, gate_socket, error_socket));
        let control = control
            .map(|fd| duplicate_fd(fd.as_fd(), FIRST_PRIVATE_FD))
            .transpose()?;
        let null = duplicate_fd(
            File::options().read(true).write(true).open("/dev/null")?.as_fd(),
            FIRST_PRIVATE_FD,
        )?;
        let mut descriptors = descriptor_buffer()?;
        let args = pointers(&launch.arguments);
        let environment = pointers(&launch.environment);
        let target = Target {
            executable: launch.executable.as_ptr(),
            directory: launch.directory.as_ref().map_or(std::ptr::null(), |path| path.as_ptr()),
            arguments: args.as_ptr(),
            environment: environment.as_ptr(),
            gate: gate.as_raw_fd(),
            status: error.as_raw_fd(),
            control: control.as_ref().map(AsRawFd::as_raw_fd),
            null: null.as_raw_fd(),
            device: image.dev() as libc::dev_t,
            inode: image.ino() as libc::ino_t,
        };
        let channel = supervisor.as_raw_fd();
        // SAFETY: the supervisor and target use preallocated arguments and
        // descriptor storage, and run only syscall wrappers before exec or exit.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // SAFETY: pointers and descriptors were prepared in the parent and
            // are valid in the forked address space.
            unsafe { supervise(channel, &target, &mut descriptors) }
        }
        if pid == -1 {
            return Err(io::Error::last_os_error().into());
        }
        drop(supervisor);
        drop(gate);
        drop(error);
        let mut process = Self {
            id: 0,
            gate: Mutex::new(Some(Gate { start, status })),
            supervisor: Mutex::new(Supervisor {
                channel: owner,
                pid,
                reaped: false,
                exit: None,
            }),
        };
        let root = process
            .supervisor
            .get_mut()
            .expect("native supervisor poisoned")
            .receive(STARTUP);
        match root {
            Ok(pid) if pid > 0 => process.id = pid as u32,
            Ok(error) if error < 0 => {
                process.supervisor.get_mut().expect("native supervisor poisoned").exit = Some(127);
                return Err(CreateError::with_owner(io::Error::from_raw_os_error(-error), process));
            }
            Ok(_) => {
                return Err(CreateError::with_owner(
                    io::Error::other("invalid macOS native process identity"),
                    process,
                ));
            }
            Err(error) => return Err(CreateError::with_owner(error, process)),
        }
        let ready = process
            .gate
            .get_mut()
            .expect("native gate poisoned")
            .as_mut()
            .expect("new launch gate")
            .verify_ready();
        if let Err(error) = ready {
            return Err(CreateError::with_owner(error, process));
        }
        Ok(process)
    }

    pub(super) fn id(&self) -> u32 {
        self.id
    }

    pub(super) fn resume(&mut self) -> io::Result<()> {
        self.gate
            .get_mut()
            .expect("native gate poisoned")
            .take()
            .ok_or_else(|| io::Error::other("native child execution gate is closed"))?
            .resume()
    }

    pub(super) fn snapshot(&self) -> io::Result<ProcessSnapshot> {
        let mut supervisor = self.supervisor.lock().expect("native supervisor poisoned");
        supervisor.observe()?;
        Ok(ProcessSnapshot {
            root_id: self.id,
            root: supervisor
                .exit
                .map_or(RootProcessState::Running, RootProcessState::Exited),
            active_processes: u32::from(supervisor.exit.is_none()),
            unobserved_processes: 0,
            pending_observed_processes: 0,
            observation_complete: supervisor.exit.is_some() && supervisor.reaped,
        })
    }

    pub(super) fn terminate(&self, _: u32) -> io::Result<()> {
        self.gate.lock().expect("native gate poisoned").take();
        let mut supervisor = self.supervisor.lock().expect("native supervisor poisoned");
        supervisor.observe()?;
        if supervisor.exit.is_none()
            && let Err(error) = supervisor.channel.socket.shutdown(std::net::Shutdown::Write)
            && error.kind() != io::ErrorKind::NotConnected
        {
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn request_close(&self) -> io::Result<u32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "macOS owned processes require an application close signal",
        ))
    }
}

struct Supervisor {
    channel: ControlPipe,
    pid: libc::pid_t,
    reaped: bool,
    exit: Option<u32>,
}

impl Supervisor {
    fn receive(&mut self, timeout: Duration) -> io::Result<i32> {
        let mut packet = [0; size_of::<i32>()];
        self.channel.until(Instant::now() + timeout).read_exact(&mut packet)?;
        Ok(i32::from_ne_bytes(packet))
    }

    fn observe(&mut self) -> io::Result<()> {
        if self.exit.is_none() && self.channel.wait_readable(Instant::now() + Duration::from_millis(1))? {
            let status = self.receive(CONTROL_IO)?;
            if status < 0 {
                return Err(io::Error::from_raw_os_error(-status));
            }
            self.exit = Some(status as u32);
        }
        if !self.reaped {
            let pid = self.pid;
            // SAFETY: this is the host's own supervisor child.
            let result = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
            if result == -1 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            } else {
                self.reaped = result == pid;
            }
        }
        Ok(())
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if !self.reaped {
            // Closing the owner's write direction requests termination even
            // when no other request reached the supervisor.
            let _ = self.channel.socket.shutdown(std::net::Shutdown::Write);
            let pid = self.pid;
            let _ = thread::Builder::new()
                .name("golden-native-macos-reap".into())
                .spawn(move || {
                    // SAFETY: this is the host's own supervisor child.
                    while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } == -1
                        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                    {}
                });
        }
    }
}

struct Target {
    executable: *const c_char,
    directory: *const c_char,
    arguments: *const *const c_char,
    environment: *const *const c_char,
    gate: RawFd,
    status: RawFd,
    control: Option<RawFd>,
    null: RawFd,
    device: libc::dev_t,
    inode: libc::ino_t,
}

fn descriptor_buffer() -> io::Result<Vec<libc::proc_fdinfo>> {
    // SAFETY: the null buffer requests a size from the current process.
    let bytes = unsafe { libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if bytes <= 0 {
        return Err(io::Error::last_os_error());
    }
    let records = bytes as usize / size_of::<libc::proc_fdinfo>() + 64;
    Ok(vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        records
    ])
}

unsafe fn supervise(channel: RawFd, target: &Target, descriptors: &mut [libc::proc_fdinfo]) -> ! {
    // SAFETY: this child owns its descriptor table, and the pointers name
    // buffers prepared before fork. No allocation or application code runs here.
    unsafe {
        let bytes = std::mem::size_of_val(descriptors) as libc::c_int;
        let found = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            descriptors.as_mut_ptr().cast(),
            bytes,
        );
        if found <= 0 || found >= bytes || found as usize % size_of::<libc::proc_fdinfo>() != 0 {
            report_and_exit(channel, -libc::EMFILE);
        }
        for descriptor in descriptors.iter().take(found as usize / size_of::<libc::proc_fdinfo>()) {
            let fd = descriptor.proc_fd;
            if fd != channel
                && fd != target.gate
                && fd != target.status
                && fd != target.null
                && target.control != Some(fd)
                && libc::close(fd) == -1
            {
                report_and_exit(channel, -*libc::__error());
            }
        }
        if libc::setsid() == -1 || libc::signal(libc::SIGCHLD, libc::SIG_DFL) == libc::SIG_ERR {
            report_and_exit(channel, -*libc::__error());
        }
        let child = libc::fork();
        if child == -1 {
            report_and_exit(channel, -*libc::__error());
        }
        if child == 0 {
            libc::close(channel);
            execute(target);
        }
        libc::close(target.gate);
        libc::close(target.status);
        libc::close(target.null);
        if let Some(fd) = target.control {
            libc::close(fd);
        }
        let mut terminate = !send(channel, &child.to_ne_bytes());
        if terminate {
            libc::kill(child, libc::SIGKILL);
        }
        let mut descriptor = libc::pollfd {
            fd: channel,
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let mut status = 0;
            let result = libc::waitpid(child, &mut status, if terminate { 0 } else { libc::WNOHANG });
            if result == child {
                let code = if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else {
                    128 + libc::WTERMSIG(status)
                };
                report_and_exit(channel, code);
            }
            if result == -1 {
                if *libc::__error() == libc::EINTR {
                    continue;
                }
                report_and_exit(channel, -*libc::__error());
            }
            let ready = libc::poll(&mut descriptor, 1, OWNER_POLL_MS);
            if ready != 0 {
                if ready == -1 && *libc::__error() == libc::EINTR {
                    continue;
                }
                // The exact child stays unreaped until waitpid above. Its PID
                // cannot be reused between the last check and this signal.
                libc::kill(child, libc::SIGKILL);
                terminate = true;
            }
        }
    }
}

unsafe fn execute(target: &Target) -> ! {
    // SAFETY: this branch owns its forked descriptor table and executes only
    // after the unprivileged process limit and private endpoint are installed.
    unsafe {
        for standard in 0..=2 {
            if libc::dup2(target.null, standard) == -1 {
                child_error(target.status, *libc::__error());
            }
        }
        libc::close(target.null);
        if let Some(fd) = target.control {
            if libc::dup2(fd, CONTROL_FD) == -1 {
                child_error(target.status, *libc::__error());
            }
            libc::close(fd);
        } else {
            libc::close(CONTROL_FD);
        }
        let limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::setrlimit(libc::RLIMIT_NPROC, &limit) == -1 {
            child_error(target.status, *libc::__error());
        }
        let mut applied = libc::rlimit {
            rlim_cur: 1,
            rlim_max: 1,
        };
        if libc::getrlimit(libc::RLIMIT_NPROC, &mut applied) == -1 {
            child_error(target.status, *libc::__error());
        }
        if applied.rlim_cur != 0 || applied.rlim_max != 0 {
            child_error(target.status, libc::EPERM);
        }
        if !send(target.gate, &[1]) || read_byte(target.gate) != Some(1) {
            libc::_exit(125);
        }
        libc::close(target.gate);
        if !target.directory.is_null() && libc::chdir(target.directory) == -1 {
            child_error(target.status, *libc::__error());
        }
        let mut identity = std::mem::MaybeUninit::<libc::stat>::uninit();
        if libc::lstat(target.executable, identity.as_mut_ptr()) == -1 {
            child_error(target.status, *libc::__error());
        }
        let identity = identity.assume_init();
        if identity.st_dev != target.device
            || identity.st_ino != target.inode
            || identity.st_mode & libc::S_IFMT != libc::S_IFREG
            || identity.st_mode & 0o6000 != 0
        {
            child_error(target.status, libc::ESTALE);
        }
        libc::execve(target.executable, target.arguments, target.environment);
        child_error(target.status, *libc::__error());
    }
}

unsafe fn report_and_exit(fd: RawFd, status: i32) -> ! {
    // SAFETY: fd is the private supervisor socket and _exit avoids unwinding.
    unsafe {
        send(fd, &status.to_ne_bytes());
        libc::_exit(0);
    }
}

unsafe fn child_error(fd: RawFd, error: i32) -> ! {
    // SAFETY: fd is the private exec-status socket and _exit avoids unwinding.
    unsafe {
        send(fd, &error.to_ne_bytes());
        libc::_exit(127);
    }
}

unsafe fn send(fd: RawFd, mut bytes: &[u8]) -> bool {
    // SAFETY: bytes is a readable borrowed buffer and fd is a private socket.
    unsafe {
        while !bytes.is_empty() {
            let sent = libc::send(fd, bytes.as_ptr().cast(), bytes.len(), libc::MSG_NOSIGNAL);
            if sent > 0 {
                bytes = &bytes[sent as usize..];
            } else if sent == 0 || *libc::__error() != libc::EINTR {
                return false;
            }
        }
    }
    true
}

unsafe fn read_byte(fd: RawFd) -> Option<u8> {
    let mut byte = 0u8;
    // SAFETY: byte is writable and fd is the private execution gate.
    unsafe {
        loop {
            match libc::read(fd, (&mut byte as *mut u8).cast(), 1) {
                1 => return Some(byte),
                -1 if *libc::__error() == libc::EINTR => continue,
                _ => return None,
            }
        }
    }
}
