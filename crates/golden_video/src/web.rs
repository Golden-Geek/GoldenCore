//! Private pipe protocol between the desktop host and the isolated browser runtime.

use std::path::PathBuf;

use golden_assets::RelativeAssetPath;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Extent2D, TextureDescriptor};

mod connection;
pub use connection::{Connection, read_record};
mod controls;
pub use controls::{Control, ControlKind, ControlValue, DocumentControls, MAX_TEXT_LENGTH};
#[cfg(all(target_os = "linux", feature = "web-linux"))]
pub mod dma_buf;
#[cfg(any(
    all(target_os = "linux", feature = "web-linux-import"),
    all(target_os = "macos", feature = "web-macos-import"),
))]
pub(crate) mod frame_stream;
#[cfg(feature = "web-install")]
pub mod install;
#[cfg(all(target_os = "macos", feature = "web-macos"))]
pub mod io_surface;

#[cfg(all(windows, feature = "d3d11"))]
mod windows;
#[cfg(all(windows, feature = "d3d11"))]
pub use windows::duplicate_frame_handle;

/// Runtime and host must agree before either side opens a page.
pub const PROTOCOL_VERSION: u32 = 3;

/// Maximum size of one JSON record, excluding the trailing newline.
pub const MAX_RECORD_BYTES: usize = 64 * 1024;

/// Extent of the browser's low-resolution live texture input.
pub const TEXTURE_INPUT_WIDTH: u32 = 96;
/// Height of the browser's low-resolution live texture input.
pub const TEXTURE_INPUT_HEIGHT: u32 = 64;
/// Exact encoded size of a tightly packed BGRA8 input frame.
pub const TEXTURE_INPUT_ENCODED_BYTES: usize = (TEXTURE_INPUT_WIDTH * TEXTURE_INPUT_HEIGHT * 4 / 3 * 4) as usize;

/// Persistent identity for a browser profile, independent of page and frame incarnations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Profile {
    /// Persisted project root.
    pub document: Uuid,
    /// Persisted source channel.
    pub channel: Uuid,
}

/// Initial content for a browser page. Local content is mounted into the profile's isolated origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PageSource {
    /// Navigate through the browser's ordinary network stack.
    Url {
        /// Absolute HTTP(S) URL.
        url: String,
    },
    /// Serve the authored entry and resources within its directory from a private HTTPS origin.
    LocalHtml {
        /// Absolute base used to resolve the authored locator.
        directory: PathBuf,
        /// Project-relative HTML file.
        entry: RelativeAssetPath,
    },
}

/// Browser compositor selection for the helper. Windows shares the renderer's DXGI adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FrameTransport {
    /// D3D11 NT handles are duplicated from the helper while a frame is leased.
    D3d11 {
        /// Adapter LUID, low word.
        low: u32,
        /// Adapter LUID, high word.
        high: i32,
    },
    /// DMA-BUF file descriptors transferred over the private Linux frame socket.
    #[cfg(all(target_os = "linux", feature = "web-linux"))]
    DmaBuf {
        /// DRM render node number, as in `/dev/dri/renderD128`.
        render_node: u16,
    },
    /// IOSurface imported over a dedicated Mach port.
    #[cfg(all(target_os = "macos", feature = "web-macos"))]
    IoSurface {
        /// Registry ID of the Metal device used by the renderer.
        registry_id: u64,
    },
}

impl FrameTransport {
    /// Start Chromium with the buffer allocation device selected by the renderer.
    pub fn helper_arguments(self) -> Vec<String> {
        match self {
            Self::D3d11 { low, high } => vec![format!("--use-adapter-luid={high},{low}")],
            #[cfg(all(target_os = "linux", feature = "web-linux"))]
            Self::DmaBuf { render_node } => vec![format!("--render-node-override=/dev/dri/renderD{render_node}")],
            #[cfg(all(target_os = "macos", feature = "web-macos"))]
            Self::IoSurface { .. } => Vec::new(),
        }
    }
}

/// A live page's initial configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPage {
    /// Per-machine browser profile location key.
    pub profile: Profile,
    /// Authored initial navigation target.
    pub source: PageSource,
    /// Custom viewport in CSS pixels and output texels at device scale 1.
    pub extent: Extent2D,
    /// Whether the page initially has a visual consumer.
    pub visible: bool,
    /// Native transfer requested by the host.
    pub transport: FrameTransport,
}

/// Message sent to the helper in submission order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Command {
    /// Create a page with a unique process-local incarnation.
    Open {
        /// Runtime page identity.
        page: Uuid,
        /// Initial page configuration.
        config: OpenPage,
    },
    /// Update the authored URL without replacing the browser or its profile.
    Navigate {
        /// Runtime page identity.
        page: Uuid,
        /// New authored navigation target.
        url: String,
    },
    /// Change the viewport and fence old-size frames.
    Resize {
        /// Runtime page identity.
        page: Uuid,
        /// New viewport resolution.
        extent: Extent2D,
        /// Host-issued, strictly increasing viewport revision (initially 1).
        revision: u64,
    },
    /// Turn frame production on or off without clearing the page.
    Visibility {
        /// Runtime page identity.
        page: Uuid,
        /// Whether there is a visual consumer.
        visible: bool,
    },
    /// Reload the page's current navigation.
    Reload {
        /// Runtime page identity.
        page: Uuid,
    },
    /// Dispatch a transient input event to the live page.
    Input {
        /// Runtime page identity.
        page: Uuid,
        /// Input in page coordinates or keyboard focus.
        input: Input,
    },
    /// Apply an authored value to the specific main document that declared the control.
    SetControl {
        /// Runtime page identity.
        page: Uuid,
        /// Live main-document identity issued by the helper.
        document: Uuid,
        /// ID supplied by the current document's declaration.
        id: String,
        /// Authored value.
        value: ControlValue,
    },
    /// Deliver a live texture frame to the specified main document, or clear its input.
    SetTexture {
        /// Runtime page identity.
        page: Uuid,
        /// Live main-document identity issued by the helper.
        document: Uuid,
        /// Base64-encoded top-down sRGB BGRA8 pixels.
        bgra: Option<String>,
    },
    /// Acknowledge finished use of a native frame offer.
    ReleaseFrame {
        /// Runtime page identity.
        page: Uuid,
        /// Monotonic offer sequence.
        sequence: u64,
    },
    /// Destroy the browser and retire its native producer.
    Close {
        /// Runtime page identity.
        page: Uuid,
    },
    /// Close all browsers and stop the helper gracefully.
    Shutdown,
}

/// A pointer button, independent of browser-engine values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "WebButton")]
pub enum Button {
    /// Primary button.
    Left,
    /// Auxiliary middle button.
    Middle,
    /// Secondary button.
    Right,
}

/// Modifier keys held when receiving an input event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(rename = "WebModifiers")]
pub struct Modifiers {
    /// Shift.
    pub shift: bool,
    /// Control.
    pub control: bool,
    /// Alt or Option.
    pub alt: bool,
    /// Command, Windows or Super.
    pub meta: bool,
}

/// Ordered input for an offscreen browser. Pointer coordinates are normalized from the top left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(rename = "WebInput")]
pub enum Input {
    /// Move the pointer, or leave the viewport.
    Move {
        /// Normalized pointer position.
        position: [f64; 2],
        /// Active keyboard modifiers.
        modifiers: Modifiers,
        /// Whether the pointer left the viewport.
        leaving: bool,
    },
    /// Press or release the given pointer button.
    Button {
        /// Normalized pointer position.
        position: [f64; 2],
        /// Active keyboard modifiers.
        modifiers: Modifiers,
        /// Button whose state changed.
        button: Button,
        /// Pressed state.
        down: bool,
        /// Click count (one or two).
        count: u8,
    },
    /// Scroll at the supplied position.
    Wheel {
        /// Normalized pointer position.
        position: [f64; 2],
        /// Active keyboard modifiers.
        modifiers: Modifiers,
        /// Horizontal and vertical signed deltas in CSS pixels using DOM sign conventions.
        delta: [i32; 2],
    },
    /// Change keyboard focus.
    Focus {
        /// Whether the page has focus.
        focused: bool,
    },
    /// Dispatch a key transition. Text insertion is a separate event.
    Key {
        /// Platform-independent Chromium virtual key value.
        windows_code: u16,
        /// Physical DOM KeyboardEvent.code used to recover the helper's native scan code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        code: Option<String>,
        /// Logical DOM KeyboardEvent.key. Text is inserted only by a separate Text event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        key: Option<String>,
        /// Active keyboard modifiers.
        modifiers: Modifiers,
        /// Pressed state.
        down: bool,
        /// Whether this is an auto-repeat press.
        repeat: bool,
    },
    /// Commit decoded Unicode text to the focussed editable field.
    Text {
        /// Text to insert.
        text: String,
    },
}

/// The descriptor and resource for a new browser frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameOffer {
    /// Host-issued viewport revision for this frame.
    pub revision: u64,
    /// Monotonic frame sequence within this page incarnation.
    pub sequence: u64,
    /// Tight renderer descriptor for the visible viewport.
    pub descriptor: TextureDescriptor,
    /// NT handle value in the helper process, valid until acknowledged.
    pub handle: u64,
}

/// Message sent to the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// Helper initialized with this protocol version.
    Ready {
        /// Private protocol version.
        version: u32,
        /// The helper understands document-scoped live texture frames.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        texture_input: bool,
    },
    /// Browser has opened and can receive commands.
    Opened {
        /// Runtime page identity.
        page: Uuid,
    },
    /// Browser finished a main-frame navigation.
    Loaded {
        /// Runtime page identity.
        page: Uuid,
        /// HTTP status.
        status: i32,
    },
    /// The main document's controls were invalidated or declared.
    Controls {
        /// Runtime page identity.
        page: Uuid,
        /// Live declarations. None clears the previous document before navigation.
        controls: Option<DocumentControls>,
    },
    /// Browser produced a GPU-backed frame offer.
    Frame {
        /// Runtime page identity.
        page: Uuid,
        /// Publication metadata.
        frame: FrameOffer,
    },
    /// Wake the host to drain owned frame descriptors from its private socket.
    #[cfg(all(target_os = "linux", feature = "web-linux"))]
    DmaBufReady,
    /// Wake the host to drain IOSurfaces from its Mach port.
    #[cfg(all(target_os = "macos", feature = "web-macos"))]
    IoSurfaceReady,
    /// Browser released its resources.
    Closed {
        /// Runtime page identity.
        page: Uuid,
    },
    /// Request, navigation or renderer failure.
    Error {
        /// Affected page, or None for a process-level failure.
        page: Option<Uuid>,
        /// Human-readable failure.
        message: String,
    },
}
