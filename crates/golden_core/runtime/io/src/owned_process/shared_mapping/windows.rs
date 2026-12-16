use std::{
    fs::File,
    io::{self, Read, Write},
    num::{NonZeroU32, NonZeroU64},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::NonNull,
    time::Instant,
};

use ::windows::{
    Win32::{
        Foundation::{DUPLICATE_HANDLE_OPTIONS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Memory::{
                CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
                PAGE_READWRITE, UnmapViewOfFile,
            },
            Threading::GetCurrentProcess,
        },
    },
    core::PCWSTR,
};

use super::{ControlPipe, OwnedProcess, View};

pub(super) struct Object(OwnedHandle);

impl Object {
    pub(super) fn create(bytes: NonZeroU32) -> io::Result<Self> {
        // SAFETY: no name or inheritable security attributes. INVALID_HANDLE_VALUE selects paging-file memory.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                bytes.get(),
                PCWSTR::null(),
            )
        }
        .map_err(os_error)?;
        // SAFETY: the successful call returned a new owned handle.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
    }

    pub(super) fn map(&self, len: usize, writable: bool) -> io::Result<View> {
        let access = if writable { FILE_MAP_WRITE } else { FILE_MAP_READ };
        // SAFETY: the kernel validates the section handle, access and nonzero mapped length.
        let view = unsafe { MapViewOfFile(HANDLE(self.0.as_raw_handle()), access, 0, 0, len) };
        let address = NonNull::new(view.Value.cast()).ok_or_else(io::Error::last_os_error)?;
        Ok(View { address, len })
    }

    pub(super) fn send_to(
        &self,
        process: &OwnedProcess,
        pipe: &mut ControlPipe,
        key: NonZeroU64,
        deadline: Instant,
    ) -> io::Result<()> {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut handle = HANDLE::default();
        // SAFETY: both source and target are live, borrowed handles. Only the exact owned root receives a writer.
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                HANDLE(self.0.as_raw_handle()),
                HANDLE(process.0.root_handle().as_raw_handle()),
                &mut handle,
                FILE_MAP_WRITE.0,
                false,
                DUPLICATE_HANDLE_OPTIONS(0),
            )
        }
        .map_err(os_error)?;
        let mut record = [0; 16];
        record[..8].copy_from_slice(&key.get().to_le_bytes());
        record[8..].copy_from_slice(&(handle.0 as usize as u64).to_le_bytes());
        // The helper now owns the duplicate. Failure fences the entire process and channel.
        pipe.until(deadline).write_all(&record)
    }

    pub(super) unsafe fn receive(pipe: &mut File, key: NonZeroU64) -> io::Result<Self> {
        let mut received_key = [0; 8];
        let mut handle = [0; 8];
        pipe.read_exact(&mut received_key)?;
        pipe.read_exact(&mut handle)?;
        if u64::from_le_bytes(received_key) != key.get() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shared mapping key does not match the offer",
            ));
        }
        let handle = isize::try_from(u64::from_le_bytes(handle))
            .ok()
            .filter(|&value| value != 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid shared mapping handle"))?;
        // SAFETY: the trusted host transferred the helper's non-inheritable section handle exactly once.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle as *mut _) }))
    }
}

pub(super) fn unmap(view: &View) {
    // SAFETY: View owns this address from a successful MapViewOfFile call.
    let _ = unsafe {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
            Value: view.address.as_ptr().cast(),
        })
    };
}

fn os_error(error: ::windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(error.code().0 & 0xffff)
}
