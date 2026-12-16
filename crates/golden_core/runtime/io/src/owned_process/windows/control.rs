use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{FromRawHandle, OwnedHandle},
    time::Instant,
};

use ::windows::{
    Win32::{
        Foundation::{
            ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED, ERROR_PIPE_NOT_CONNECTED,
            GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, INVALID_HANDLE_VALUE,
            SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING,
            PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Pipes::{
                CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeInfo, GetNamedPipeServerProcessId,
                NAMED_PIPE_MODE, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_SERVER_END, PIPE_TYPE_BYTE,
                PIPE_WAIT,
            },
            Threading::{CreateEventW, ResetEvent, WaitForSingleObject},
        },
    },
    core::{GUID, PCWSTR},
};

use super::{os_error, raw};

/// Prefix of the last argument supplied by `SuspendedProcess::create_with_control`.
pub const CONTROL_HANDLE_ARGUMENT: &str = "--golden-control-handle=";
const PIPE_BUFFER: u32 = 64 * 1024;

pub(in super::super) fn pair() -> io::Result<(ControlPipe, OwnedHandle)> {
    let id = GUID::new().map_err(os_error)?.to_u128();
    let name = format!(r"\\.\pipe\golden-control-{id:032x}")
        .encode_utf16()
        .chain(Some(0))
        .collect::<Vec<_>>();
    // Both endpoints start non-inheritable. Only the exact child endpoint is
    // marked inheritable for the process creation call.
    let server = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_WAIT | PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            None,
        )
    };
    if server == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let server = unsafe { OwnedHandle::from_raw_handle(server.0) };
    let child = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )
        .map_err(os_error)?
    };
    let child = unsafe { OwnedHandle::from_raw_handle(child.0) };
    // CreateFile connected the sole instance. Verify both ends were opened by
    // this process before allowing the client endpoint to cross a launch.
    let mut client_pid = 0;
    let mut server_pid = 0;
    unsafe {
        GetNamedPipeClientProcessId(raw(&server), &mut client_pid).map_err(os_error)?;
        GetNamedPipeServerProcessId(raw(&child), &mut server_pid).map_err(os_error)?;
    }
    if client_pid != std::process::id() || server_pid != std::process::id() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "owner did not open both control endpoints",
        ));
    }
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()).map_err(os_error)? };
    Ok((
        ControlPipe {
            server,
            event: unsafe { OwnedHandle::from_raw_handle(event.0) },
            ready: Ready::Empty,
            owner: None,
        },
        child,
    ))
}

pub(super) fn make_inheritable(child: &OwnedHandle) -> io::Result<()> {
    unsafe { SetHandleInformation(raw(child), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT).map_err(os_error) }
}

pub(super) fn child_argument(child: &OwnedHandle) -> OsString {
    let handle = raw(child).0 as usize;
    format!("{CONTROL_HANDLE_ARGUMENT}{handle}").into()
}

/// Takes the inherited child endpoint and clears inheritance before the helper spawns any children.
///
/// # Safety
///
/// Pass the actual last argument from a Golden-owned launch, exactly once. The caller must own
/// the inherited handle and must not supply a handle borrowed from another part of the process.
pub unsafe fn take_inherited_control(argument: &OsStr) -> io::Result<File> {
    let value = argument
        .to_str()
        .and_then(|argument| argument.strip_prefix(CONTROL_HANDLE_ARGUMENT))
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|&value| value != 0 && value != usize::MAX)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid inherited control endpoint"))?;
    let handle = HANDLE(value as _);
    let mut flags = NAMED_PIPE_MODE::default();
    // SAFETY: the caller transferred the inherited endpoint by contract. Validate
    // its pipe role before taking ownership, then clear the inheritance flag.
    unsafe {
        GetNamedPipeInfo(handle, Some(&mut flags), None, None, None).map_err(os_error)?;
        if flags.contains(PIPE_SERVER_END) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "inherited endpoint must be the pipe client",
            ));
        }
        let owned = OwnedHandle::from_raw_handle(handle.0);
        SetHandleInformation(raw(&owned), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)).map_err(os_error)?;
        Ok(File::from(owned))
    }
}

/// The host's private control endpoint. Use on its IO owner.
pub struct ControlPipe {
    server: OwnedHandle,
    event: OwnedHandle,
    ready: Ready,
    pub(in super::super) owner: Option<std::sync::Arc<()>>,
}

enum Ready {
    Empty,
    Byte(u8),
    Eof,
}

impl ControlPipe {
    /// Returns true for input or EOF. A deadline reached while idle returns false.
    /// A byte received at the cancellation boundary remains available to the next read.
    pub fn wait_readable(&mut self, deadline: Instant) -> io::Result<bool> {
        if !matches!(self.ready, Ready::Empty) {
            return Ok(true);
        }
        let mut byte = [0];
        match self.read_pipe(&mut byte, deadline) {
            Ok(0) => self.ready = Ready::Eof,
            Ok(_) => self.ready = Ready::Byte(byte[0]),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => return Ok(false),
            Err(error) => return Err(error),
        }
        Ok(true)
    }

    /// Access for one parser or writer operation with a single absolute deadline,
    /// including every partial read or write it performs.
    pub fn until(&mut self, deadline: Instant) -> ControlPipeIo<'_> {
        ControlPipeIo { pipe: self, deadline }
    }

    fn read_pipe(&self, bytes: &mut [u8], deadline: Instant) -> io::Result<usize> {
        let limit = bytes.len().min(u32::MAX as usize);
        let result = self.transfer(deadline, |overlapped| {
            // SAFETY: transfer joins any pending operation before releasing the data or OVERLAPPED.
            unsafe { ReadFile(raw(&self.server), Some(&mut bytes[..limit]), None, Some(overlapped)) }
        });
        match result {
            Err(error) if is_eof(&error) => Ok(0),
            result => result,
        }
    }

    fn write_pipe(&self, bytes: &[u8], deadline: Instant) -> io::Result<usize> {
        let limit = bytes.len().min(u32::MAX as usize);
        self.transfer(deadline, |overlapped| {
            // SAFETY: transfer joins any pending operation before releasing the data or OVERLAPPED.
            unsafe { WriteFile(raw(&self.server), Some(&bytes[..limit]), None, Some(overlapped)) }
        })
    }

    fn transfer(
        &self,
        deadline: Instant,
        start: impl FnOnce(*mut OVERLAPPED) -> ::windows::core::Result<()>,
    ) -> io::Result<usize> {
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        let event = raw(&self.event);
        unsafe {
            ResetEvent(event).map_err(os_error)?;
        }
        let mut operation = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let server = raw(&self.server);
        let mut count = 0;
        match start(&mut operation) {
            Ok(()) => {
                unsafe {
                    GetOverlappedResult(server, &operation, &mut count, false).map_err(os_error)?;
                }
                return Ok(count as usize);
            }
            Err(error) => {
                let error = os_error(error);
                if error.raw_os_error() != Some(ERROR_IO_PENDING.0 as i32) {
                    return Err(error);
                }
            }
        }
        let wait_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: one operation at a time borrows this endpoint's event. A
        // failed wait still cancels and drains the specific operation below.
        let status = unsafe { WaitForSingleObject(event, wait_ms) };
        if status == WAIT_OBJECT_0 {
            unsafe {
                GetOverlappedResult(server, &operation, &mut count, true).map_err(os_error)?;
            }
            return Ok(count as usize);
        }
        let failure = if status == WAIT_TIMEOUT {
            timed_out()
        } else {
            io::Error::last_os_error()
        };
        // Cancellation is only a request. Join completion even if cancellation
        // raced with success, while the caller's data and OVERLAPPED still live.
        let result = unsafe {
            let _ = CancelIoEx(server, Some(&operation));
            GetOverlappedResult(server, &operation, &mut count, true).map_err(os_error)
        };
        match result {
            Ok(()) => Ok(count as usize),
            Err(error) if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED.0 as i32) => Err(failure),
            Err(error) => Err(error),
        }
    }
}

pub struct ControlPipeIo<'a> {
    pipe: &'a mut ControlPipe,
    deadline: Instant,
}

impl Read for ControlPipeIo<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        match self.pipe.ready {
            Ready::Eof => Ok(0),
            Ready::Byte(byte) => {
                if Instant::now() >= self.deadline {
                    return Err(timed_out());
                }
                bytes[0] = byte;
                self.pipe.ready = Ready::Empty;
                Ok(1)
            }
            Ready::Empty => self.pipe.read_pipe(bytes, self.deadline),
        }
    }
}

impl Write for ControlPipeIo<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            Ok(0)
        } else {
            self.pipe.write_pipe(bytes, self.deadline)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // Writes already complete at the OS endpoint. Waiting for the peer to
        // read here would bypass this operation's deadline.
        Ok(())
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "owned control pipe deadline elapsed")
}

fn is_eof(error: &io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(|code| [ERROR_BROKEN_PIPE.0, ERROR_PIPE_NOT_CONNECTED.0, ERROR_NO_DATA.0].contains(&(code as u32)))
}
