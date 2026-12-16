//! Fixed-size shared memory transferred only to an owned helper over its private channel.
//! The caller reserves bytes and controls slot ownership through the stream session.

use std::{
    fs::File,
    io,
    num::{NonZeroU32, NonZeroU64},
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering, fence},
    },
    time::Instant,
};

use super::{ControlPipe, OwnedProcess};

#[cfg(unix)]
#[path = "shared_mapping/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "shared_mapping/windows.rs"]
mod platform;

/// A read-only mapping on the host. Retain the reader and its budget through
/// acknowledged detach or verified retirement of the helper process tree.
pub struct SharedMappingReader {
    view: View,
    object: platform::Object,
}

impl SharedMappingReader {
    pub fn create(bytes: NonZeroU32) -> io::Result<Self> {
        let len = checked_len(bytes)?;
        let object = platform::Object::create(bytes)?;
        let view = object.map(len, false)?;
        Ok(Self { view, object })
    }

    /// Transfers the mapping record immediately after writing its stream offer.
    /// Once the transfer starts, a failure requires retirement of the owned process
    /// and channel because the peer may already have the object or a partial record.
    pub fn send_to(
        &self,
        process: &OwnedProcess,
        pipe: &mut ControlPipe,
        key: NonZeroU64,
        deadline: Instant,
    ) -> io::Result<()> {
        if !process
            .1
            .as_ref()
            .zip(pipe.owner.as_ref())
            .is_some_and(|(process, endpoint)| Arc::ptr_eq(process, endpoint))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shared mapping requires the owned process's control endpoint",
            ));
        }
        self.object.send_to(process, pipe, key, deadline)
    }

    /// Copies mapped bytes into host-owned storage after the stream reports readiness.
    pub fn read_at(&self, offset: usize, output: &mut [u8]) -> io::Result<()> {
        let range = self.view.range(offset, output.len())?;
        fence(Ordering::Acquire);
        for (index, byte) in range.zip(output) {
            *byte = self.view.byte(index).load(Ordering::Relaxed);
        }
        Ok(())
    }
}

/// A writable view on the helper. Drop it before acknowledging stream close.
pub struct SharedMappingWriter {
    view: View,
}

impl SharedMappingWriter {
    /// Claims the mapping record after reading a negotiated offer from the inherited channel.
    /// Any transfer error fences the channel. The helper must exit without acknowledging close.
    ///
    /// # Safety
    /// The caller must exclusively own the channel inherited from its trusted Golden host.
    /// Exactly one receive may follow an offer. On Windows the record transfers ownership
    /// of an open mapping handle that must belong to this helper process.
    pub unsafe fn receive(pipe: &mut File, key: NonZeroU64, bytes: NonZeroU32) -> io::Result<Self> {
        let len = checked_len(bytes)?;
        // SAFETY: the caller vouches for the inherited endpoint and the transfer order.
        let object = unsafe { platform::Object::receive(pipe, key)? };
        let view = object.map(len, true)?;
        Ok(Self { view })
    }

    /// Copies data into a producer-owned slot before announcing readiness to the host.
    pub fn write_at(&mut self, offset: usize, input: &[u8]) -> io::Result<()> {
        let range = self.view.range(offset, input.len())?;
        for (index, byte) in range.zip(input) {
            self.view.byte(index).store(*byte, Ordering::Relaxed);
        }
        fence(Ordering::Release);
        Ok(())
    }
}

struct View {
    address: NonNull<AtomicU8>,
    len: usize,
}

impl View {
    fn range(&self, offset: usize, count: usize) -> io::Result<std::ops::Range<usize>> {
        offset
            .checked_add(count)
            .filter(|&end| end <= self.len)
            .map(|end| offset..end)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "outside shared mapping bounds"))
    }

    fn byte(&self, index: usize) -> &AtomicU8 {
        // SAFETY: index was admitted by range, the OS zero-initializes the mapping,
        // bytes have atomic alignment, and the view owns the address until drop.
        unsafe { &*self.address.as_ptr().add(index) }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        platform::unmap(self);
    }
}

fn checked_len(bytes: NonZeroU32) -> io::Result<usize> {
    isize::try_from(bytes.get())
        .map(|len| len as usize)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shared mapping is too large"))
}
