use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::{Error, HRESULT, Result};

use super::FrameOffer;

/// Duplicate an offered texture while the trusted helper is holding the corresponding frame lease.
///
/// Use the handle to the actual helper process opened with `PROCESS_DUP_HANDLE`. Acknowledge the
/// offer only after the last GPU use of this duplicate has completed.
pub fn duplicate_frame_handle(process: BorrowedHandle<'_>, offer: FrameOffer) -> Result<OwnedHandle> {
    let address = usize::try_from(offer.handle)
        .ok()
        .filter(|&address| address != 0 && address != usize::MAX)
        .ok_or_else(|| Error::from_hresult(HRESULT(0x8007_0006_u32 as i32)))?;
    let mut local = HANDLE::default();
    // SAFETY: the actual child process handle is borrowed for the call. Windows validates
    // the offered handle in that process and transfers an independent local reference.
    unsafe {
        DuplicateHandle(
            HANDLE(process.as_raw_handle()),
            HANDLE(address as *mut _),
            GetCurrentProcess(),
            &mut local,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )?;
        Ok(OwnedHandle::from_raw_handle(local.0))
    }
}
