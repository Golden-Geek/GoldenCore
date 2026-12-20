use std::{
    fs::File,
    io::{self, Read, Write},
    mem::{MaybeUninit, size_of},
    num::{NonZeroU32, NonZeroU64},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    ptr::{self, NonNull},
    time::Instant,
};

use super::{ControlPipe, OwnedProcess, View};
use crate::owned_process::unix_control::transfer;

#[cfg(test)]
#[path = "../../../tests/shared_mapping/unix.rs"]
mod tests;

const MARKER: u8 = b'M';
const FD_BYTES: u32 = size_of::<RawFd>() as u32;
#[cfg(target_os = "linux")]
const SEALS: libc::c_int = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
#[cfg(target_os = "linux")]
const RECEIVE_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(target_os = "macos")]
const RECEIVE_FLAGS: libc::c_int = 0;

pub(super) struct Object(OwnedFd);

impl Object {
    pub(super) fn create(bytes: NonZeroU32) -> io::Result<Self> {
        let length = libc::off_t::try_from(bytes.get())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shared mapping is too large"))?;
        let object = new_object()?;
        // SAFETY: this is a new object with a bounded positive length.
        result(unsafe { libc::ftruncate(object.as_raw_fd(), length) })?;
        #[cfg(target_os = "linux")]
        // SAFETY: the memfd was created with sealing allowed and has not been transferred.
        result(unsafe { libc::fcntl(object.as_raw_fd(), libc::F_ADD_SEALS, SEALS) })?;
        Ok(Self(object))
    }

    pub(super) fn map(&self, len: usize, writable: bool) -> io::Result<View> {
        let fd = self.0.as_raw_fd();
        #[cfg(target_os = "linux")]
        // SAFETY: fcntl only inspects the open mapping descriptor.
        if result(unsafe { libc::fcntl(fd, libc::F_GET_SEALS) })? & SEALS != SEALS {
            return Err(invalid("shared mapping size is not sealed"));
        }
        let mut status = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fstat fills status on success. A Darwin POSIX object can report a page-rounded size.
        result(unsafe { libc::fstat(fd, status.as_mut_ptr()) })?;
        if unsafe { status.assume_init() }.st_size < len as libc::off_t {
            return Err(invalid("shared mapping is shorter than its offer"));
        }
        let protection = if writable {
            libc::PROT_READ | libc::PROT_WRITE
        } else {
            libc::PROT_READ
        };
        // SAFETY: the open backing is stable in size and covers this view.
        let address = unsafe { libc::mmap(ptr::null_mut(), len, protection, libc::MAP_SHARED, fd, 0) };
        if address == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let Some(address) = NonNull::new(address.cast()) else {
            // SAFETY: mmap succeeded but provided an address Rust cannot reference.
            unsafe { libc::munmap(address, len) };
            return Err(invalid("shared memory view has a null address"));
        };
        Ok(View { address, len })
    }

    pub(super) fn send_to(
        &self,
        _: &OwnedProcess,
        pipe: &mut ControlPipe,
        key: NonZeroU64,
        deadline: Instant,
    ) -> io::Result<()> {
        write_descriptor(pipe.socket.as_raw_fd(), self.0.as_raw_fd(), deadline)?;
        pipe.until(deadline).write_all(&key.get().to_le_bytes())
    }

    pub(super) unsafe fn receive(pipe: &mut File, key: NonZeroU64) -> io::Result<Self> {
        let descriptor = read_descriptor(pipe.as_raw_fd())?;
        let mut received = [0; 8];
        pipe.read_exact(&mut received)?;
        if u64::from_le_bytes(received) != key.get() {
            return Err(invalid("shared mapping key does not match the offer"));
        }
        Ok(Self(descriptor))
    }
}

pub(super) fn unmap(view: &View) {
    // SAFETY: View owns this address and length from a successful mmap.
    unsafe { libc::munmap(view.address.as_ptr().cast(), view.len) };
}

#[cfg(target_os = "linux")]
fn new_object() -> io::Result<OwnedFd> {
    // SAFETY: the name is NUL-terminated and the flags request an anonymous, sealable backing.
    let fd =
        result(unsafe { libc::memfd_create(c"golden-stream".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) })?;
    // SAFETY: memfd_create returned a new descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(target_os = "macos")]
fn new_object() -> io::Result<OwnedFd> {
    let mut random = [0u8; 8];
    // SAFETY: random is a writable buffer whose size is passed to arc4random_buf.
    unsafe { libc::arc4random_buf(random.as_mut_ptr().cast(), random.len()) };
    let name =
        std::ffi::CString::new(format!("/golden-{:016x}", u64::from_ne_bytes(random))).expect("fixed ASCII name");
    // SAFETY: exclusive creation with user-only permissions keeps the temporary name private.
    let fd = result(unsafe { libc::shm_open(name.as_ptr(), libc::O_CREAT | libc::O_EXCL | libc::O_RDWR, 0o600) })?;
    // SAFETY: shm_open returned a new owned descriptor with close-on-exec set.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: the descriptor pins the new object while its temporary name is removed.
    result(unsafe { libc::shm_unlink(name.as_ptr()) })?;
    Ok(fd)
}

// Ancillary buffers must be aligned for cmsghdr. Leave room to detect and clean up extra descriptors.
#[repr(C)]
struct Ancillary {
    _alignment: [libc::cmsghdr; 0],
    bytes: [u8; 128],
}

impl Ancillary {
    fn new() -> Self {
        Self {
            _alignment: [],
            bytes: [0; 128],
        }
    }

    fn message(&mut self, data: &mut libc::iovec) -> libc::msghdr {
        // SAFETY: zero is a valid initial msghdr without addresses, flags or buffers.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = data;
        message.msg_iovlen = 1;
        message.msg_control = self.bytes.as_mut_ptr().cast();
        message.msg_controllen = self.bytes.len() as _;
        message
    }
}

fn write_descriptor(socket: RawFd, fd: RawFd, deadline: Instant) -> io::Result<()> {
    let mut marker = MARKER;
    let mut data = libc::iovec {
        iov_base: (&mut marker as *mut u8).cast(),
        iov_len: 1,
    };
    let mut control = Ancillary::new();
    let mut message = control.message(&mut data);
    // SAFETY: the aligned control buffer is larger than one SCM_RIGHTS message and the iovec contains one byte.
    unsafe {
        message.msg_controllen = libc::CMSG_SPACE(FD_BYTES) as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_len = libc::CMSG_LEN(FD_BYTES) as _;
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        ptr::write_unaligned(libc::CMSG_DATA(header).cast::<RawFd>(), fd);
    }
    let written = transfer(socket, libc::POLLOUT, deadline, || {
        // SAFETY: sendmsg reads the local marker and transfers a duplicate of the borrowed descriptor.
        unsafe { libc::sendmsg(socket, &message, libc::MSG_NOSIGNAL) }
    })?;
    if written != 1 {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

fn read_descriptor(socket: RawFd) -> io::Result<OwnedFd> {
    let mut marker = 0u8;
    let mut data = libc::iovec {
        iov_base: (&mut marker as *mut u8).cast(),
        iov_len: 1,
    };
    let mut control = Ancillary::new();
    let message = loop {
        let mut message = control.message(&mut data);
        // SAFETY: the buffers are aligned and writable. The installed descriptors are owned by this process.
        match unsafe { libc::recvmsg(socket, &mut message, RECEIVE_FLAGS) } {
            1 => break message,
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            _ => return Err(invalid("invalid shared mapping descriptor record")),
        }
    };
    let mut descriptors = Vec::new();
    let control_len = message.msg_controllen as usize;
    if control_len > control.bytes.len() {
        return Err(invalid("invalid shared mapping descriptor record"));
    }
    let mut recognized = true;
    // SAFETY: recvmsg filled the control buffer. CMSG traversal stays within msg_controllen.
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            let header_len = libc::CMSG_LEN(0) as usize;
            let record_len = (*header).cmsg_len as usize;
            let start = header.addr() - message.msg_control.addr();
            if record_len < header_len || record_len > control_len - start {
                recognized = false;
                break;
            }
            let payload = record_len - header_len;
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(header).cast::<RawFd>();
                for index in 0..payload / size_of::<RawFd>() {
                    // Own every received descriptor so even rejected records close them.
                    let fd = ptr::read_unaligned(data.add(index));
                    descriptors.push(OwnedFd::from_raw_fd(fd));
                }
                recognized &= payload == size_of::<RawFd>();
            } else {
                recognized = false;
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    if marker != MARKER || !recognized || descriptors.len() != 1 || message.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(invalid("invalid shared mapping descriptor record"));
    }
    let fd = descriptors.pop().expect("one received descriptor");
    #[cfg(target_os = "macos")]
    // SAFETY: fd is exclusively owned by this single-process helper until mapping.
    result(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    Ok(fd)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn result(value: libc::c_int) -> io::Result<libc::c_int> {
    if value == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}
