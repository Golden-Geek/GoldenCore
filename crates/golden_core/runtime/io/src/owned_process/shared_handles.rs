//! Windows NT handle transfers from the owner to the exact process on a private channel.

use std::{
    fs::File,
    io::{self, Read, Write},
    num::NonZeroU64,
    os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    time::Instant,
};

use ::windows::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE},
    System::Threading::GetCurrentProcess,
};

use super::{ControlPipe, OwnedProcess, owns_endpoint};

const MAX_HANDLES: usize = 8;

/// Transfer a negotiated set of already restricted, real handles to the owned root.
/// The count is fixed by the offer. Copies are non-inheritable. After this starts,
/// a failed transfer requires retiring the process, which may own some of the copies.
pub fn send(
    process: &OwnedProcess,
    pipe: &mut ControlPipe,
    key: NonZeroU64,
    handles: &[BorrowedHandle<'_>],
    deadline: Instant,
) -> io::Result<()> {
    if !owns_endpoint(process, pipe)
        || !(1..=MAX_HANDLES).contains(&handles.len())
        || handles.iter().any(|handle| handle.as_raw_handle() as isize <= 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid owned NT handle transfer",
        ));
    }
    let mut record = Vec::with_capacity((handles.len() + 1) * 8);
    record.extend_from_slice(&key.get().to_le_bytes());
    for handle in handles {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut duplicate = HANDLE::default();
        // SAFETY: the owner retains the exact root handle and the caller borrows each source handle.
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                HANDLE(handle.as_raw_handle()),
                HANDLE(process.0.root_handle().as_raw_handle()),
                &mut duplicate,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
        record.extend_from_slice(&(duplicate.0 as usize as u64).to_le_bytes());
    }
    pipe.until(deadline).write_all(&record)
}

/// Claims the specified handles immediately after an offer on the inherited channel.
/// A failed transfer fences the channel. The helper must exit without acknowledging close.
///
/// # Safety
/// The caller must exclusively own the channel inherited from its trusted Golden host.
/// The host must have duplicated exactly `count` owned handles into this process, and
/// the caller must consume the record only once.
pub unsafe fn receive(pipe: &mut File, key: NonZeroU64, count: usize) -> io::Result<Vec<OwnedHandle>> {
    if !(1..=MAX_HANDLES).contains(&count) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid owned NT handle count",
        ));
    }
    let mut read_word = || -> io::Result<u64> {
        let mut bytes = [0; 8];
        pipe.read_exact(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    };
    if read_word()? != key.get() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "NT handle transfer key does not match",
        ));
    }
    let mut raw = Vec::with_capacity(count);
    for _ in 0..count {
        let value = isize::try_from(read_word()?)
            .ok()
            .filter(|value| *value > 0 && !raw.contains(value))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid or repeated NT handle"))?;
        raw.push(value);
    }
    // SAFETY: the sender duplicated these handles into this process. Each distinct entry is taken once.
    Ok(raw
        .into_iter()
        .map(|value| unsafe { OwnedHandle::from_raw_handle(value as *mut _) })
        .collect())
}
