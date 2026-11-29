//! Linux browser frame transport. Metadata and all plane descriptors travel in one packet.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

use rustix::io::{FdFlags, fcntl_setfd};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketFlags, SocketType, recvmsg, sendmsg, socketpair,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{PixelFormat, TextureDescriptor};

#[cfg(feature = "web-linux-copy")]
mod copy;
#[cfg(feature = "web-linux-copy")]
pub use copy::{BorrowedImage, CopyDevice, Target};
#[cfg(feature = "web-linux-import")]
mod stream;
#[cfg(feature = "web-linux-import")]
pub use stream::FrameStream;

const MAX_PACKET_BYTES: usize = 4096;
const MAX_PLANES: usize = 4;
const INHERITED_FRAME_FD: &str = "GOLDEN_WEB_FRAME_FD";

/// Layout of one plane of a DRM image, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaneLayout {
    /// First pixel or auxiliary data relative to the descriptor.
    pub offset: u64,
    /// Distance between rows.
    pub pitch: u32,
}

/// One owned GPU texture. Descriptors remain valid independently of the sender's process.
#[derive(Debug)]
pub struct Image {
    layout: Layout,
    descriptors: Vec<OwnedFd>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Layout {
    descriptor: TextureDescriptor,
    modifier: u64,
    planes: Vec<PlaneLayout>,
}

impl Image {
    /// Take ownership of the image descriptors after validating their layout metadata.
    pub fn new(
        descriptor: TextureDescriptor,
        modifier: u64,
        planes: Vec<PlaneLayout>,
        descriptors: Vec<OwnedFd>,
    ) -> io::Result<Self> {
        Self::from_parts(
            Layout {
                descriptor,
                modifier,
                planes,
            },
            descriptors,
        )
    }

    fn from_parts(layout: Layout, descriptors: Vec<OwnedFd>) -> io::Result<Self> {
        let descriptor = layout.descriptor;
        if !matches!(descriptor.format, PixelFormat::Bgra8Unorm | PixelFormat::Rgba8Unorm)
            || descriptor.extent.width() > 16_384
            || descriptor.extent.height() > 16_384
            || !(1..=MAX_PLANES).contains(&layout.planes.len())
            || layout.planes.len() != descriptors.len()
            || layout.planes.iter().any(|plane| plane.pitch == 0)
        {
            return Err(invalid("Invalid browser DMA-BUF layout"));
        }
        Ok(Self { layout, descriptors })
    }

    /// Tight logical texture descriptor.
    pub fn descriptor(&self) -> TextureDescriptor {
        self.layout.descriptor
    }

    /// DRM format modifier controlling the image's memory layout.
    pub fn modifier(&self) -> u64 {
        self.layout.modifier
    }

    /// Borrow each descriptor with its plane layout.
    pub fn planes(&self) -> impl ExactSizeIterator<Item = (PlaneLayout, BorrowedFd<'_>)> {
        self.layout
            .planes
            .iter()
            .copied()
            .zip(self.descriptors.iter().map(AsFd::as_fd))
    }
}

/// Frame accepted from the isolated browser helper.
#[derive(Debug)]
pub struct Frame {
    /// Browser page incarnation.
    pub page: Uuid,
    /// Host-issued viewport revision.
    pub revision: u64,
    /// Sequence acknowledged when all consumers release their leases.
    pub sequence: u64,
    /// Image and descriptors received together in the same socket packet.
    pub image: Image,
}

#[derive(Serialize)]
struct Offer<'a> {
    page: Uuid,
    revision: u64,
    sequence: u64,
    layout: &'a Layout,
}

#[derive(Deserialize)]
struct ReceivedOffer {
    page: Uuid,
    revision: u64,
    sequence: u64,
    layout: Layout,
}

/// Producer end of a private, connection-oriented packet socket.
pub struct Sender(OwnedFd);

/// Consumer end of a private, connection-oriented packet socket.
pub struct Receiver(OwnedFd);

/// Create a connected socket with close-on-exec enabled on both ends.
pub fn pair() -> io::Result<(Sender, Receiver)> {
    let (sender, receiver) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
    Ok((Sender(sender), Receiver(receiver)))
}

impl Sender {
    pub(super) fn pass_to_child(self, command: &mut Command) {
        command.env(INHERITED_FRAME_FD, self.0.as_raw_fd().to_string());
        // SAFETY: fcntl is async-signal-safe. This closure owns the sender throughout spawn,
        // and clears close-on-exec only in the private child descriptor table.
        unsafe {
            command.pre_exec(move || fcntl_setfd(&self.0, FdFlags::empty()).map_err(Into::into));
        }
    }

    /// Adopt the frame socket in the trusted browser bootstrap before CEF starts subprocesses.
    ///
    /// # Safety
    /// The launcher's descriptor environment entry must identify one exclusively owned open
    /// descriptor inherited from `Connection::launch`. Call exactly once in the browser process.
    pub unsafe fn inherited() -> io::Result<Self> {
        let raw = std::env::var(INHERITED_FRAME_FD)
            .ok()
            .and_then(|value| value.parse::<RawFd>().ok())
            .filter(|&fd| fd >= 3)
            .ok_or_else(|| invalid("Browser frame socket is missing"))?;
        // SAFETY: the trusted launcher supplied this live descriptor exclusively to this process.
        let socket = unsafe { OwnedFd::from_raw_fd(raw) };
        fcntl_setfd(&socket, FdFlags::CLOEXEC)?;
        if rustix::net::sockopt::socket_domain(&socket)? != AddressFamily::UNIX
            || rustix::net::sockopt::socket_type(&socket)? != SocketType::SEQPACKET
        {
            return Err(invalid("Invalid browser frame socket"));
        }
        Ok(Self(socket))
    }

    /// Offer a frame atomically. Returns false on socket pressure so the callback can drop it.
    pub fn try_send(&self, page: Uuid, revision: u64, sequence: u64, image: &Image) -> io::Result<bool> {
        let offer = Offer {
            page,
            revision,
            sequence,
            layout: &image.layout,
        };
        let bytes = serde_json::to_vec(&offer).map_err(io::Error::other)?;
        let descriptors: Vec<_> = image.descriptors.iter().map(AsFd::as_fd).collect();
        let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_PLANES))];
        let mut control = SendAncillaryBuffer::new(&mut storage);
        if bytes.len() > MAX_PACKET_BYTES || !control.push(SendAncillaryMessage::ScmRights(&descriptors)) {
            return Err(invalid("Browser frame message exceeds its packet limits"));
        }
        match sendmsg(
            &self.0,
            &[IoSlice::new(&bytes)],
            &mut control,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        ) {
            Ok(sent) if sent == bytes.len() => Ok(true),
            Ok(_) => Err(invalid("Browser frame message was incomplete")),
            Err(rustix::io::Errno::AGAIN) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}

impl Receiver {
    /// Drain a frame without blocking. Rejected packets close every descriptor they carried.
    pub fn try_receive(&self) -> io::Result<Option<Frame>> {
        let mut bytes = [0; MAX_PACKET_BYTES];
        let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_PLANES))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut storage);
        let message = match recvmsg(
            &self.0,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut ancillary,
            RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC,
        ) {
            Ok(value) => value,
            Err(rustix::io::Errno::AGAIN) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut descriptors = Vec::new();
        for control in ancillary.drain() {
            match control {
                RecvAncillaryMessage::ScmRights(fds) => descriptors.extend(fds),
                _ => return Err(invalid("Unexpected browser frame ancillary data")),
            }
        }
        if message.bytes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Browser frame socket closed",
            ));
        }
        if message.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) {
            return Err(invalid("Truncated browser frame packet"));
        }
        let offer: ReceivedOffer = serde_json::from_slice(&bytes[..message.bytes]).map_err(io::Error::other)?;
        let image = Image::from_parts(offer.layout, descriptors)?;
        Ok(Some(Frame {
            page: offer.page,
            revision: offer.revision,
            sequence: offer.sequence,
            image,
        }))
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
#[path = "../../tests/web_dma_buf/spawn.rs"]
mod tests;
