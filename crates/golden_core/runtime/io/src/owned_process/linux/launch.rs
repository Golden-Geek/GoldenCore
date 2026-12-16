use std::{
    ffi::{CString, OsStr, c_char},
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
    os::unix::{ffi::OsStrExt, net::UnixStream},
    time::{Duration, Instant},
};

use super::{
    ProcessSpec,
    control::{CONTROL_ARGUMENT, CONTROL_FD, ControlPipe},
};

const GATE_FD: RawFd = 4;
const STATUS_FD: RawFd = 5;
const ATTACH_FD: RawFd = 6;
const IMAGE_FD: RawFd = 7;
const FIRST_PRIVATE_FD: RawFd = 8;
const EXEC_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Launch {
    executable: CString,
    directory: Option<CString>,
    arguments: Vec<CString>,
    environment: Vec<CString>,
}

impl Launch {
    pub(super) fn new(spec: &ProcessSpec, control: bool) -> io::Result<Self> {
        if !spec.executable.is_absolute() || spec.directory.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "owned processes require absolute executable and directory paths",
            ));
        }
        let executable = c_string(spec.executable.as_os_str())?;
        let directory = spec
            .directory
            .as_ref()
            .map(|directory| c_string(directory.as_os_str()))
            .transpose()?;
        let mut arguments = vec![executable.clone()];
        arguments.extend(
            spec.arguments
                .iter()
                .map(|argument| c_string(argument))
                .collect::<io::Result<Vec<_>>>()?,
        );
        if control {
            arguments.push(CString::new(CONTROL_ARGUMENT).expect("fixed control argument"));
        }
        let inherited;
        let entries = match &spec.environment {
            Some(entries) => entries,
            None => {
                inherited = std::env::vars_os().collect();
                &inherited
            }
        };
        let environment = entries
            .iter()
            .map(|(name, value)| {
                let name = name.as_bytes();
                if name.is_empty() || name.contains(&b'=') {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid process environment name",
                    ));
                }
                let mut entry = name.to_vec();
                entry.push(b'=');
                entry.extend_from_slice(value.as_bytes());
                CString::new(entry).map_err(invalid_string)
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            executable,
            directory,
            arguments,
            environment,
        })
    }

    pub(super) fn fork(
        &self,
        control: Option<&OwnedFd>,
        attachment: &File,
        image: Option<&File>,
    ) -> io::Result<(libc::pid_t, Gate)> {
        let (start, gate) = UnixStream::pair()?;
        let (status, error) = UnixStream::pair()?;
        let gate = private_fd(gate.as_fd())?;
        let error = private_fd(error.as_fd())?;
        let control = control.map(|fd| private_fd(fd.as_fd())).transpose()?;
        let attachment = private_fd(attachment.as_fd())?;
        let image = image.map(|file| private_fd(file.as_fd())).transpose()?;
        let null = private_fd(File::options().read(true).write(true).open("/dev/null")?.as_fd())?;
        let arguments = pointers(&self.arguments);
        let environment = pointers(&self.environment);
        let executable = self.executable.as_ptr();
        let directory = self
            .directory
            .as_ref()
            .map_or(std::ptr::null(), |directory| directory.as_ptr());
        let gate_fd = gate.as_raw_fd();
        let error_fd = error.as_raw_fd();
        let control_fd = control.as_ref().map(AsRawFd::as_raw_fd);
        let attachment_fd = attachment.as_raw_fd();
        let image_fd = image.as_ref().map(AsRawFd::as_raw_fd);
        let null_fd = null.as_raw_fd();
        // SAFETY: the child performs only async-signal-safe syscalls using
        // prebuilt buffers, then executes the target or exits without unwinding.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // SAFETY: all descriptors and pointers were reserved before fork.
            unsafe {
                target_branch(
                    executable,
                    directory,
                    arguments.as_ptr(),
                    environment.as_ptr(),
                    gate_fd,
                    error_fd,
                    control_fd,
                    attachment_fd,
                    image_fd,
                    null_fd,
                )
            }
        }
        if pid == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            pid,
            Gate {
                start: ControlPipe(start),
                status: ControlPipe(status),
            },
        ))
    }
}

pub(super) struct Gate {
    start: ControlPipe,
    status: ControlPipe,
}

impl Gate {
    pub(super) fn verify_ready(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + EXEC_TIMEOUT;
        let mut ready = [0];
        if self.start.until(deadline).read(&mut ready)? == 0 {
            self.exec_status(deadline)?;
            return Err(io::Error::other("native child exited before cgroup attachment"));
        }
        if ready != [1] {
            return Err(io::Error::other("invalid native cgroup attachment acknowledgment"));
        }
        Ok(())
    }

    pub(super) fn resume(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + EXEC_TIMEOUT;
        self.start.until(deadline).write_all(&[1])?;
        self.exec_status(deadline)
    }

    fn exec_status(&mut self, deadline: Instant) -> io::Result<()> {
        let mut status = self.status.until(deadline);
        let mut errno = [0; size_of::<libc::c_int>()];
        let read = status.read(&mut errno)?;
        if read == 0 {
            return Ok(());
        }
        status.read_exact(&mut errno[read..])?;
        Err(io::Error::from_raw_os_error(libc::c_int::from_ne_bytes(errno)))
    }
}

pub(super) fn fork_watchdog(read: &UnixStream, kill: &File) -> io::Result<libc::pid_t> {
    let read = private_fd(read.as_fd())?;
    let kill = private_fd(kill.as_fd())?;
    let read_fd = read.as_raw_fd();
    let kill_fd = kill.as_raw_fd();
    // SAFETY: the watchdog executes a fixed syscall-only loop and _exit.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // SAFETY: the descriptors were duplicated into a private range before fork.
        unsafe { watchdog_branch(read_fd, kill_fd) }
    }
    if pid == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

unsafe fn target_branch(
    executable: *const c_char,
    directory: *const c_char,
    args: *const *const c_char,
    env: *const *const c_char,
    gate: RawFd,
    error: RawFd,
    control: Option<RawFd>,
    attachment: RawFd,
    image: Option<RawFd>,
    null: RawFd,
) -> ! {
    // SAFETY: this branch owns its forked descriptor table and only calls syscalls.
    unsafe {
        if libc::dup3(error, STATUS_FD, libc::O_CLOEXEC) == -1 {
            child_error(error);
        }
        if libc::dup3(gate, GATE_FD, libc::O_CLOEXEC) == -1 {
            child_error(STATUS_FD);
        }
        if libc::dup3(attachment, ATTACH_FD, libc::O_CLOEXEC) == -1 {
            child_error(STATUS_FD);
        }
        if let Some(fd) = control {
            if libc::dup3(fd, CONTROL_FD, 0) == -1 {
                child_error(STATUS_FD);
            }
        } else {
            libc::close(CONTROL_FD);
        }
        if let Some(fd) = image {
            if libc::dup3(fd, IMAGE_FD, libc::O_CLOEXEC) == -1 {
                child_error(STATUS_FD);
            }
        } else {
            libc::close(IMAGE_FD);
        }
        for standard in 0..=2 {
            if libc::dup3(null, standard, 0) == -1 {
                child_error(STATUS_FD);
            }
        }
        if close_above(FIRST_PRIVATE_FD) == -1 {
            child_error(STATUS_FD);
        }
        // PID zero moves the calling process. This cannot accidentally
        // enroll a recycled PID when a child fails during setup.
        if !write_command(ATTACH_FD, b"0") {
            child_error(STATUS_FD);
        }
        libc::close(ATTACH_FD);
        send_byte(GATE_FD, &[1]);
        if read_byte(GATE_FD) != Some(1) {
            libc::_exit(125);
        }
        libc::close(GATE_FD);
        if !directory.is_null() && libc::chdir(directory) == -1 {
            child_error(STATUS_FD);
        }
        if image.is_some() {
            libc::syscall(
                libc::SYS_execveat,
                IMAGE_FD,
                c"".as_ptr(),
                args,
                env,
                libc::AT_EMPTY_PATH,
            );
        } else {
            libc::execve(executable, args, env);
        }
        child_error(STATUS_FD);
    }
}

unsafe fn watchdog_branch(read: RawFd, kill: RawFd) -> ! {
    const LIFE: RawFd = 3;
    const KILL: RawFd = 4;
    // SAFETY: the watchdog owns the forked descriptor table. Its only fds
    // after setup are the owner's lifeline and the private group's kill file.
    unsafe {
        if libc::dup3(read, LIFE, libc::O_CLOEXEC) == -1
            || libc::dup3(kill, KILL, libc::O_CLOEXEC) == -1
            || close_above(KILL + 1) == -1
        {
            libc::_exit(125);
        }
        for standard in 0..=2 {
            libc::close(standard);
        }
        send_byte(LIFE, &[1]);
        while read_byte(LIFE).is_some() {}
        libc::_exit(if write_command(KILL, b"1") { 0 } else { 125 });
    }
}

unsafe fn write_command(fd: RawFd, command: &[u8; 1]) -> bool {
    // SAFETY: fd names an open cgroup knob and command points to one readable byte.
    unsafe {
        loop {
            match libc::write(fd, command.as_ptr().cast(), 1) {
                1 => return true,
                -1 if *libc::__errno_location() == libc::EINTR => continue,
                _ => return false,
            }
        }
    }
}

unsafe fn close_above(first: RawFd) -> libc::c_long {
    // SAFETY: called in an isolated child descriptor table after remapping its reserved fds.
    unsafe { libc::syscall(libc::SYS_close_range, first as u32, u32::MAX, 0_u32) }
}

unsafe fn read_byte(fd: RawFd) -> Option<u8> {
    let mut byte = 0u8;
    // SAFETY: byte is one writable byte, and fd is the child's owned socket.
    unsafe {
        loop {
            match libc::read(fd, (&mut byte as *mut u8).cast(), 1) {
                1 => return Some(byte),
                -1 if *libc::__errno_location() == libc::EINTR => continue,
                _ => return None,
            }
        }
    }
}

unsafe fn child_error(fd: RawFd) -> ! {
    // SAFETY: read the errno of the immediately preceding syscall, then exit without unwinding.
    unsafe {
        let error = (*libc::__errno_location()).to_ne_bytes();
        send_byte(fd, &error);
        libc::_exit(127);
    }
}

unsafe fn send_byte(fd: RawFd, bytes: &[u8]) {
    // SAFETY: bytes is a readable borrowed buffer and fd is the child's owned socket.
    unsafe {
        while libc::send(fd, bytes.as_ptr().cast(), bytes.len(), libc::MSG_NOSIGNAL) == -1
            && *libc::__errno_location() == libc::EINTR
        {}
    }
}

fn private_fd(fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    // SAFETY: the source is borrowed and fcntl returns an independent owned duplicate.
    let raw = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, FIRST_PRIVATE_FD) };
    if raw == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn pointers(strings: &[CString]) -> Vec<*const c_char> {
    strings
        .iter()
        .map(|entry| entry.as_ptr())
        .chain(std::iter::once(std::ptr::null()))
        .collect()
}

fn c_string(value: &OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(invalid_string)
}

fn invalid_string(_: std::ffi::NulError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "process strings must be NUL-free")
}
