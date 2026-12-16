use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{LocalId, WireCounter};

pub const NATIVE_SHARED_STREAM_FEATURE: &str = "shared-stream";
pub const NATIVE_D3D11_STREAM_FEATURE: &str = "d3d11-shared-stream";
pub const NATIVE_D3D11_STREAM_FORMAT: &str = "bgra8-srgb-straight";
pub(super) const STREAM_MINOR: u16 = 2;
pub(super) const D3D11_STREAM_MINOR: u16 = 3;
pub(super) const MIN_STREAM_CONTROL_BYTES: u32 = 512;
pub(super) const MAX_STREAMS: usize = 4;
pub(super) const MAX_STREAM_BYTES: u32 = 64 * 1024 * 1024;
const MAX_SLOTS: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum NativeStreamOverflow {
    Backpressure,
    DropNewest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeStreamLayout {
    /// Application format agreed by the host and helper when opening the stream.
    pub format: LocalId,
    pub slots: u8,
    pub slot_bytes: u32,
    pub overflow: NativeStreamOverflow,
}

impl NativeStreamLayout {
    /// Returns the required mapped length for an admissible layout.
    pub fn capacity_bytes(&self) -> Option<u32> {
        if !(1..=MAX_SLOTS).contains(&self.slots) || self.slot_bytes == 0 {
            return None;
        }
        self.slot_bytes
            .checked_mul(u32::from(self.slots))
            .filter(|&bytes| bytes <= MAX_STREAM_BYTES)
    }

    /// Returns the byte range reserved for one slot within the mapping.
    pub fn slot_range(&self, slot: u8) -> Option<std::ops::Range<u32>> {
        self.capacity_bytes()?;
        (slot < self.slots).then(|| {
            let start = u32::from(slot) * self.slot_bytes;
            start..start + self.slot_bytes
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeStreamOffer {
    /// Increasing session-local key for the adjacent platform transfer record.
    pub mapping_key: WireCounter,
    /// Package permission scope and producer selector chosen by the trusted host.
    pub scope: LocalId,
    pub layout: NativeStreamLayout,
    /// Omitted for byte mappings. Requires the independently negotiated D3D11 feature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub d3d11: Option<NativeD3d11Stream>,
}

/// A fixed-size single-sample BGRA8 sRGB image with straight alpha, backed by an
/// NT texture handle per slot. The adapter LUID is local to this Windows session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeD3d11Stream {
    pub adapter_low: u32,
    pub adapter_high: i32,
    pub width: u32,
    pub height: u32,
}

impl NativeStreamOffer {
    pub fn capacity_bytes(&self) -> Option<u32> {
        if let Some(texture) = self.d3d11 {
            let slot_bytes = texture.width.checked_mul(texture.height)?.checked_mul(4)?;
            if self.layout.format.as_str() != NATIVE_D3D11_STREAM_FORMAT || slot_bytes != self.layout.slot_bytes {
                return None;
            }
        }
        self.layout.capacity_bytes()
    }

    pub(super) fn permits_frame_bytes(&self, bytes: u32) -> bool {
        bytes != 0 && bytes <= self.layout.slot_bytes && (self.d3d11.is_none() || bytes == self.layout.slot_bytes)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeStreamFrame {
    pub slot: u8,
    pub sequence: WireCounter,
    pub bytes: u32,
}

/// A bulk stream control signal. Images and bytes travel in the negotiated backing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum NativeStreamSignal {
    Open {
        stream_id: WireCounter,
        offer: NativeStreamOffer,
    },
    Opened {
        stream_id: WireCounter,
        accepted: bool,
    },
    Ready {
        stream_id: WireCounter,
        frame: NativeStreamFrame,
    },
    Release {
        stream_id: WireCounter,
        slot: u8,
        sequence: WireCounter,
    },
    Close {
        stream_id: WireCounter,
    },
    Closed {
        stream_id: WireCounter,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeStreamReservation {
    pub stream_id: WireCounter,
    pub mapping_key: WireCounter,
    pub capacity_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeStreamDelivery {
    Offer {
        stream_id: WireCounter,
        offer: NativeStreamOffer,
        /// Consume the adjacent platform record and detach before declining this crossing offer.
        discard: bool,
    },
    Opened {
        stream_id: WireCounter,
        accepted: bool,
    },
    Ready {
        stream_id: WireCounter,
        frame: NativeStreamFrame,
        /// A GPU frame crossing close still needs its keyed handoff before wire release.
        discard: bool,
    },
    Close {
        stream_id: WireCounter,
    },
    /// The helper detached its mapping and acknowledged every outstanding slot.
    Closed {
        stream_id: WireCounter,
    },
}
