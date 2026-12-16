use std::{
    ffi::c_char,
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    os::unix::net::UnixStream,
};

use super::super::unix_launch::{Gate, Launch, duplicate_fd, pointers};
use super::control::{CONTROL_FD, ControlPipe};

const GATE_FD: RawFd = 4;
const STATUS_FD: RawFd = 5;
const ATTACH_FD: RawFd = 6;
const IMAGE_FD: RawFd = 7;
const FIRST_PRIVATE_FD: RawFd = 8;

impl Launch {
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
                start: ControlPipe::internal(start),
                status: ControlPipe::internal(status),
            },
        ))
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
    duplicate_fd(fd, FIRST_PRIVATE_FD)
}
