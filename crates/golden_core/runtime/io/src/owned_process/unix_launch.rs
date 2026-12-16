use std::{
    ffi::{CString, OsStr, c_char},
    io::{self, Read, Write},
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
    os::unix::ffi::OsStrExt,
    time::{Duration, Instant},
};

use super::{
    ProcessSpec,
    unix_control::{CONTROL_ARGUMENT, ControlPipe},
};

const EXEC_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Launch {
    pub(super) executable: CString,
    pub(super) directory: Option<CString>,
    pub(super) arguments: Vec<CString>,
    pub(super) environment: Vec<CString>,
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
}

pub(super) struct Gate {
    pub(super) start: ControlPipe,
    pub(super) status: ControlPipe,
}

impl Gate {
    pub(super) fn verify_ready(&mut self) -> io::Result<()> {
        let deadline = Instant::now() + EXEC_TIMEOUT;
        let mut ready = [0];
        if self.start.until(deadline).read(&mut ready)? == 0 {
            self.exec_status(deadline)?;
            return Err(io::Error::other("native child exited before it was ready to execute"));
        }
        if ready != [1] {
            return Err(io::Error::other("invalid native execution readiness acknowledgment"));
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

pub(super) fn duplicate_fd(fd: BorrowedFd<'_>, first: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: the source is borrowed and fcntl returns an independent owned duplicate.
    let raw = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, first) };
    if raw == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fcntl returned a newly allocated descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

pub(super) fn pointers(strings: &[CString]) -> Vec<*const c_char> {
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
