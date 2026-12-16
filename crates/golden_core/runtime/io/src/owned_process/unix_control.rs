use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::net::UnixStream,
    time::Instant,
};

pub const CONTROL_HANDLE_ARGUMENT: &str = "--golden-control-handle=";
pub(super) const CONTROL_FD: RawFd = 3;
pub(super) const CONTROL_ARGUMENT: &str = "--golden-control-handle=3";

pub(super) fn pair() -> io::Result<(ControlPipe, OwnedFd)> {
    let (host, child) = UnixStream::pair()?;
    Ok((ControlPipe::nonblocking(host)?, child.into()))
}

/// Takes the inherited child socket and clears inheritance before spawning children.
///
/// # Safety
///
/// Pass the actual last argument from a Golden-owned launch exactly once. The
/// caller must own the inherited descriptor.
pub unsafe fn take_inherited_control(argument: &OsStr) -> io::Result<File> {
    if argument != CONTROL_ARGUMENT
        || !connected_unix_socket(CONTROL_FD)?
        || socket_property(CONTROL_FD, libc::SO_TYPE)? != libc::SOCK_STREAM
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid inherited control endpoint",
        ));
    }
    // SAFETY: the caller transferred the inherited endpoint by contract.
    let socket = unsafe { OwnedFd::from_raw_fd(CONTROL_FD) };
    // SAFETY: this changes the descriptor flag of the owned endpoint.
    if unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket.into())
}

fn connected_unix_socket(fd: RawFd) -> io::Result<bool> {
    let mut address = std::mem::MaybeUninit::<libc::sockaddr_storage>::zeroed();
    let mut size = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: address and length receive the peer's socket address.
    if unsafe { libc::getpeername(fd, address.as_mut_ptr().cast(), &mut size) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: getpeername succeeded and the rest of the buffer was zero-initialized.
    Ok(unsafe { address.assume_init() }.ss_family as libc::c_int == libc::AF_UNIX)
}

fn socket_property(fd: RawFd, option: libc::c_int) -> io::Result<libc::c_int> {
    let mut value: libc::c_int = 0;
    let mut size = size_of_val(&value) as libc::socklen_t;
    // SAFETY: value and size are writable for the requested socket option.
    let read = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            option,
            (&mut value as *mut libc::c_int).cast(),
            &mut size,
        )
    };
    if read == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(value)
}

/// The host's private socket endpoint. Use on its IO owner.
pub struct ControlPipe {
    pub(super) socket: UnixStream,
    pub(super) owner: Option<std::sync::Arc<()>>,
}

impl ControlPipe {
    #[cfg(target_os = "linux")]
    pub(super) fn internal(socket: UnixStream) -> Self {
        Self { socket, owner: None }
    }

    pub(super) fn nonblocking(socket: UnixStream) -> io::Result<Self> {
        // Darwin can block on a full Unix socket despite MSG_DONTWAIT on send.
        socket.set_nonblocking(true)?;
        Ok(Self { socket, owner: None })
    }

    /// Returns true for input or EOF without consuming a byte.
    pub fn wait_readable(&mut self, deadline: Instant) -> io::Result<bool> {
        poll(self.socket.as_raw_fd(), libc::POLLIN, deadline)
    }

    /// Borrows the socket through a single absolute frame deadline.
    pub fn until(&mut self, deadline: Instant) -> ControlPipeIo<'_> {
        ControlPipeIo { pipe: self, deadline }
    }
}

/// Deadline-bound access for the protocol's reader and writer.
pub struct ControlPipeIo<'a> {
    pipe: &'a mut ControlPipe,
    deadline: Instant,
}

impl Read for ControlPipeIo<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let fd = self.pipe.socket.as_raw_fd();
        transfer(fd, libc::POLLIN, self.deadline, || {
            // SAFETY: bytes is a writable borrowed buffer for the syscall.
            unsafe { libc::recv(fd, bytes.as_mut_ptr().cast(), bytes.len(), libc::MSG_DONTWAIT) }
        })
    }
}

impl Write for ControlPipeIo<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let fd = self.pipe.socket.as_raw_fd();
        transfer(fd, libc::POLLOUT, self.deadline, || {
            // SAFETY: bytes is a readable borrowed buffer for the syscall.
            unsafe {
                libc::send(
                    fd,
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                )
            }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn transfer(
    fd: RawFd,
    events: libc::c_short,
    deadline: Instant,
    operation: impl FnMut() -> isize,
) -> io::Result<usize> {
    let mut operation = operation;
    loop {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let bytes = operation();
        if bytes >= 0 {
            return Ok(bytes as usize);
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => {
                if !poll(fd, events, deadline)? {
                    return Err(io::ErrorKind::TimedOut.into());
                }
            }
            _ => return Err(error),
        }
    }
}

pub(super) fn poll(fd: RawFd, events: libc::c_short, deadline: Instant) -> io::Result<bool> {
    let mut descriptor = libc::pollfd { fd, events, revents: 0 };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        let millis = remaining.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
        // SAFETY: descriptor points to one initialized poll entry.
        let ready = unsafe { libc::poll(&mut descriptor, 1, millis) };
        if ready > 0 {
            return Ok(true);
        }
        if ready == 0 {
            continue;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
