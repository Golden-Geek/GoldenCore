//! macOS browser frame transport. The IOSurface send right and its metadata travel together.

use std::ffi::CString;
use std::io;
use std::process::Command;
use std::ptr;

use mach2::bootstrap::{bootstrap_check_in, bootstrap_look_up, bootstrap_port};
use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_port::{mach_port_deallocate, mach_port_mod_refs};
use mach2::message::{
    MACH_MSG_MASK, MACH_MSG_PORT_DESCRIPTOR, MACH_MSG_SUCCESS, MACH_MSG_TRAILER_FORMAT_0, MACH_MSG_TYPE_COPY_SEND,
    MACH_MSG_TYPE_MOVE_SEND, MACH_MSGH_BITS, MACH_MSGH_BITS_COMPLEX, MACH_RCV_BODY_ERROR, MACH_RCV_MSG,
    MACH_RCV_TIMED_OUT, MACH_RCV_TIMEOUT, MACH_RCV_TOO_LARGE, MACH_RCV_TRAILER_AUDIT, MACH_SEND_MSG,
    MACH_SEND_TIMED_OUT, MACH_SEND_TIMEOUT, audit_token_t, mach_msg, mach_msg_audit_trailer_t, mach_msg_body_t,
    mach_msg_destroy, mach_msg_header_t, mach_msg_port_descriptor_t,
};
use mach2::port::{MACH_PORT_DEAD, MACH_PORT_NULL, MACH_PORT_RIGHT_RECEIVE, mach_port_t};
use mach2::traps::mach_task_self;
use objc2_core_foundation::CFRetained;
use objc2_io_surface::IOSurfaceRef;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{PixelFormat, TextureDescriptor};

#[cfg(feature = "web-macos-copy")]
mod copy;
#[cfg(feature = "web-macos-copy")]
pub use copy::{CopyDevice, Target};
#[cfg(any(feature = "web-macos-copy", feature = "web-macos-import"))]
mod metal;
#[cfg(feature = "web-macos-import")]
pub(crate) use metal::{metal_format, storage_mode, texture};
#[cfg(feature = "web-macos-import")]
pub use stream::FrameStream;
#[cfg(feature = "web-macos-import")]
mod stream;
#[cfg(all(test, feature = "web-macos-copy"))]
#[path = "../../tests/web_io_surface/transport.rs"]
mod tests;

const FRAME_SERVICE: &str = "GOLDEN_WEB_FRAME_SERVICE";
const SERVICE_PREFIX: &str = "org.golden-video.web.";
const FRAME_MESSAGE: i32 = 1;
const METADATA_BYTES: usize = 384;
// Darwin's MACH_RCV_TRAILER_ELEMENTS option puts the requested elements in bits 24 through 27.
const AUDIT_TRAILER: i32 = (MACH_RCV_TRAILER_AUDIT as i32) << 24;

#[link(name = "bsm")]
unsafe extern "C" {
    fn audit_token_to_pid(token: audit_token_t) -> i32;
}

/// An owned GPU frame and the page lease it represents.
pub struct Frame {
    /// Browser page incarnation.
    pub page: Uuid,
    /// Host-issued viewport revision.
    pub revision: u64,
    /// Sequence acknowledged when consumers have finished reading.
    pub sequence: u64,
    /// Logical texture metadata.
    pub descriptor: TextureDescriptor,
    right: SendRight,
}

impl Frame {
    /// Resolve the capability to a retained surface and validate its actual storage layout.
    pub fn surface(&self) -> io::Result<CFRetained<IOSurfaceRef>> {
        let surface = IOSurfaceRef::lookup_from_mach_port(self.right.0)
            .ok_or_else(|| invalid("Browser frame port does not refer to an IOSurface"))?;
        if surface.width() != self.descriptor.extent.width() as usize
            || surface.height() != self.descriptor.extent.height() as usize
            || surface.pixel_format() != fourcc(self.descriptor.format).unwrap_or_default()
            || surface.plane_count() != 0
            || surface.bytes_per_element() != 4
        {
            return Err(invalid("Browser IOSurface layout does not match its frame descriptor"));
        }
        Ok(surface)
    }
}

#[derive(Serialize, Deserialize)]
struct Metadata {
    page: Uuid,
    revision: u64,
    sequence: u64,
    descriptor: TextureDescriptor,
}

#[repr(C)]
struct Message {
    header: mach_msg_header_t,
    body: mach_msg_body_t,
    surface: mach_msg_port_descriptor_t,
    metadata_length: u32,
    metadata: [u8; METADATA_BYTES],
}

#[repr(C)]
struct Packet {
    message: Message,
    trailer: mach_msg_audit_trailer_t,
}

/// Receive right for this private helper incarnation.
pub struct Receiver(mach_port_t);

impl Receiver {
    pub(super) fn bind(command: &mut Command) -> io::Result<Self> {
        let service = format!("{SERVICE_PREFIX}{}", Uuid::new_v4().simple());
        let name = CString::new(service.as_str()).expect("generated service name");
        let mut port = MACH_PORT_NULL;
        // SAFETY: the service name and the out-pointer are valid through the call.
        let result = unsafe { bootstrap_check_in(bootstrap_port, name.as_ptr(), &mut port) };
        check(result, "register browser frame receiver")?;
        if !valid_port(port) {
            return Err(io::Error::other("Browser frame receiver has no Mach port"));
        }
        command.env(FRAME_SERVICE, service);
        Ok(Self(port))
    }

    pub(super) fn try_receive(&self, helper_pid: u32) -> io::Result<Option<Frame>> {
        for _ in 0..8 {
            // SAFETY: all Mach structs here contain only integers and fixed-size byte arrays.
            let mut packet: Packet = unsafe { std::mem::zeroed() };
            let header = ptr::from_mut(&mut packet).cast::<mach_msg_header_t>();
            // SAFETY: the underlying packet provides room for both message and audit trailer.
            let result = unsafe {
                mach_msg(
                    header,
                    MACH_RCV_MSG | MACH_RCV_TIMEOUT | AUDIT_TRAILER,
                    0,
                    size_of::<Packet>() as u32,
                    self.0,
                    0,
                    MACH_PORT_NULL,
                )
            };
            match result {
                MACH_RCV_TIMED_OUT => return Ok(None),
                // With MACH_RCV_LARGE absent the kernel discards oversized messages.
                MACH_RCV_TOO_LARGE => continue,
                MACH_MSG_SUCCESS => {}
                code if code & !MACH_MSG_MASK == MACH_RCV_BODY_ERROR => {
                    // SAFETY: copyout delivered a translated body with any recoverable rights.
                    unsafe { mach_msg_destroy(header) };
                    continue;
                }
                _ => return Err(mach_error(result, "receive browser IOSurface")),
            }
            let msg = &packet.message;
            let reply = if msg.header.msgh_size as usize == size_of::<Message>()
                && msg.header.msgh_id == FRAME_MESSAGE
                && msg.header.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0
                && msg.header.msgh_remote_port == MACH_PORT_NULL
                && msg.header.msgh_voucher_port == MACH_PORT_NULL
                && msg.body.msgh_descriptor_count == 1
                && msg.surface.type_ == MACH_MSG_PORT_DESCRIPTOR as u8
                && msg.surface.disposition == MACH_MSG_TYPE_MOVE_SEND as u8
                && valid_port(msg.surface.name)
                && from_process(&packet.trailer, helper_pid)
            {
                msg.metadata
                    .get(..msg.metadata_length as usize)
                    .and_then(|bytes| serde_json::from_slice::<Metadata>(bytes).ok())
                    .filter(|meta| valid_descriptor(meta.descriptor))
            } else {
                None
            };
            if let Some(meta) = reply {
                return Ok(Some(Frame {
                    page: meta.page,
                    revision: meta.revision,
                    sequence: meta.sequence,
                    descriptor: meta.descriptor,
                    right: SendRight(msg.surface.name),
                }));
            }
            // SAFETY: destroy any rights or out-of-line data in the kernel-delivered message.
            unsafe { mach_msg_destroy(header) };
        }
        Ok(None)
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        // SAFETY: this object owns the receive right in the current task.
        unsafe { mach_port_mod_refs(mach_task_self(), self.0, MACH_PORT_RIGHT_RECEIVE, -1) };
    }
}

struct SendRight(mach_port_t);

impl Drop for SendRight {
    fn drop(&mut self) {
        // SAFETY: this object owns one user reference in the current task.
        unsafe { mach_port_deallocate(mach_task_self(), self.0) };
    }
}

/// Send right held by the browser process.
pub struct Sender {
    destination: SendRight,
}

impl Sender {
    /// Connect to the receiver named by the spawning host before initializing CEF.
    pub fn connect() -> io::Result<Self> {
        let service = std::env::var(FRAME_SERVICE).map_err(io::Error::other)?;
        let address = service
            .strip_prefix(SERVICE_PREFIX)
            .filter(|suffix| suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| invalid("Invalid browser frame receiver name"))?;
        let name = CString::new(format!("{SERVICE_PREFIX}{address}")).expect("validated service name");
        let mut port = MACH_PORT_NULL;
        // SAFETY: the service name and the out-pointer are valid through the call.
        let result = unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut port) };
        check(result, "look up browser frame receiver")?;
        if !valid_port(port) {
            return Err(io::Error::other("Browser frame receiver is no longer available"));
        }
        Ok(Self {
            destination: SendRight(port),
        })
    }

    /// Offer an already-rendered surface without waiting when the receiver is backlogged.
    pub fn try_send(
        &self,
        page: Uuid,
        revision: u64,
        sequence: u64,
        descriptor: TextureDescriptor,
        surface: &IOSurfaceRef,
    ) -> io::Result<bool> {
        if !valid_descriptor(descriptor) {
            return Err(invalid("Invalid browser IOSurface descriptor"));
        }
        let port = surface.create_mach_port();
        if !valid_port(port) {
            return Err(io::Error::other("Cannot create a send right for browser IOSurface"));
        }
        let surface = SendRight(port);
        let mut msg = Message {
            header: mach_msg_header_t {
                msgh_bits: MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX,
                msgh_size: size_of::<Message>() as u32,
                msgh_remote_port: self.destination.0,
                msgh_id: FRAME_MESSAGE,
                ..Default::default()
            },
            body: mach_msg_body_t {
                msgh_descriptor_count: 1,
            },
            surface: mach_msg_port_descriptor_t::new(surface.0, MACH_MSG_TYPE_COPY_SEND),
            metadata_length: 0,
            metadata: [0; METADATA_BYTES],
        };
        let mut tail = msg.metadata.as_mut_slice();
        serde_json::to_writer(
            &mut tail,
            &Metadata {
                page,
                revision,
                sequence,
                descriptor,
            },
        )
        .map_err(io::Error::other)?;
        msg.metadata_length = (METADATA_BYTES - tail.len()) as u32;
        // SAFETY: msg is an ABI-compatible Mach message with one send-right descriptor. COPY_SEND
        // leaves our existing reference owned by surface even when the send succeeds.
        let result = unsafe {
            mach_msg(
                ptr::from_mut(&mut msg).cast(),
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                size_of::<Message>() as u32,
                0,
                MACH_PORT_NULL,
                0,
                MACH_PORT_NULL,
            )
        };
        match result {
            MACH_MSG_SUCCESS => Ok(true),
            MACH_SEND_TIMED_OUT => Ok(false),
            _ => Err(mach_error(result, "send browser IOSurface")),
        }
    }
}

fn fourcc(format: PixelFormat) -> Option<u32> {
    match format {
        PixelFormat::Bgra8Unorm => Some(u32::from_be_bytes(*b"BGRA")),
        PixelFormat::Rgba8Unorm => Some(u32::from_be_bytes(*b"RGBA")),
        _ => None,
    }
}

fn valid_descriptor(descriptor: TextureDescriptor) -> bool {
    fourcc(descriptor.format).is_some() && descriptor.extent.width() <= 16_384 && descriptor.extent.height() <= 16_384
}

fn valid_port(port: mach_port_t) -> bool {
    port != MACH_PORT_NULL && port != MACH_PORT_DEAD
}

fn from_process(trailer: &mach_msg_audit_trailer_t, pid: u32) -> bool {
    trailer.msgh_trailer_type == MACH_MSG_TRAILER_FORMAT_0
        && trailer.msgh_trailer_size as usize >= size_of::<mach_msg_audit_trailer_t>()
        // SAFETY: token is the complete audit token inserted by the kernel for this message.
        && u32::try_from(unsafe { audit_token_to_pid(trailer.msgh_audit) }) == Ok(pid)
}

fn check(status: i32, action: &str) -> io::Result<()> {
    if status == KERN_SUCCESS {
        Ok(())
    } else {
        Err(mach_error(status, action))
    }
}

fn mach_error(status: i32, action: &str) -> io::Error {
    io::Error::other(format!("Failed to {action} (Mach status {status:#x})"))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
