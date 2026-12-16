//! Portable native helper control protocol. The host supplies the approved identity
//! and route policy before a transport can negotiate a session.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::{
    ContentDigest, ContractKey, ContractResult, DiagnosticCode, LocalId, PackageId, SchemaDocument, WireCounter,
    canonical::canonical_serialized,
};

mod framing;
mod handshake;
mod session;
mod stream;
mod trust;

pub use framing::{MAX_NATIVE_FRAME_BYTES, NativeFrameError, NativeFraming};
pub use handshake::{
    NATIVE_HANDSHAKE_TIMEOUT, NATIVE_PROTOCOL, NativeHandshakeError, NativeHostHandshake, NativeHostPolicy,
};
pub use session::{
    NativeCompletion, NativeDelivery, NativePeer, NativeRetirement, NativeRetirementReason, NativeRouteSchemas,
    NativeSession, NativeSessionError, NativeWrite,
};
pub use stream::{
    NATIVE_D3D11_STREAM_FEATURE, NATIVE_D3D11_STREAM_FORMAT, NATIVE_SHARED_STREAM_FEATURE, NativeD3d11Stream,
    NativeStreamDelivery, NativeStreamFrame, NativeStreamLayout, NativeStreamOffer, NativeStreamOverflow,
    NativeStreamReservation, NativeStreamSignal,
};
pub use trust::{NativeHelperLaunch, NativeHelperTarget, NativeHelperTrust, NativeRunDirectory};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeVersionRange {
    pub major: u16,
    pub min_minor: u16,
    pub max_minor: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeVersion {
    pub major: u16,
    pub minor: u16,
}

/// Discrete work frames and aggregate control bytes that a peer may retain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeCredit {
    pub frames: u16,
    pub bytes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum NativeDirection {
    HostToHelper,
    HelperToHost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum NativeRouteKind {
    Service,
    Event,
}

/// Identifies one declared method or event in one direction.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeRouteKey {
    pub contract: ContractKey,
    pub member: LocalId,
    pub kind: NativeRouteKind,
    pub direction: NativeDirection,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeRoute {
    pub key: NativeRouteKey,
    /// SHA-256 of the canonical declared input and output schemas.
    pub schema_digest: ContentDigest,
}

/// Fingerprints the canonical JSON pair `[input, output]`. Events use a null output.
pub fn native_schema_digest(input: &SchemaDocument, output: Option<&SchemaDocument>) -> ContractResult<ContentDigest> {
    canonical_serialized(&(input, output)).map(|bytes| ContentDigest::hash(&bytes))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeFeature {
    pub id: LocalId,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeHello {
    pub protocol: NativeVersionRange,
    pub features: Vec<NativeFeature>,
    pub routes: Vec<NativeRoute>,
    pub max_frame_bytes: u32,
    pub receive_credit: NativeCredit,
}

/// Identity stamped by the host from the owned launch and approval record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeIdentity {
    pub package: PackageId,
    pub archive_digest: ContentDigest,
    pub variant: LocalId,
    pub generation: WireCounter,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeAccept {
    pub protocol: NativeVersion,
    pub identity: NativeIdentity,
    pub features: Vec<LocalId>,
    pub routes: Vec<NativeRoute>,
    pub max_frame_bytes: u32,
    pub to_host_credit: NativeCredit,
    pub to_helper_credit: NativeCredit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum NativeOutcome {
    Ok { output: Value },
    Failed { code: DiagnosticCode, message: String },
    Cancelled {},
}

/// Messages after acceptance. A session owner admits work against negotiated
/// routes, grants, credit, deadlines, and request identities.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum NativeMessage {
    Request {
        request_id: WireCounter,
        route: NativeRouteKey,
        remaining_ms: u32,
        reply_bytes: u32,
        input: Value,
    },
    Response {
        request_id: WireCounter,
        outcome: NativeOutcome,
    },
    Event {
        route: NativeRouteKey,
        payload: Value,
    },
    Cancel {
        request_id: WireCounter,
    },
    Credit {
        returned: NativeCredit,
    },
    Heartbeat {
        sequence: WireCounter,
        reply: bool,
    },
    StreamOpen {
        request_id: WireCounter,
        transport: LocalId,
        descriptor: Value,
    },
    StreamClose {
        stream_id: WireCounter,
    },
    SharedStream {
        signal: NativeStreamSignal,
    },
    Error {
        code: DiagnosticCode,
        message: String,
    },
    Shutdown {},
    ShutdownAck {},
}

impl NativeMessage {
    fn payload(&self) -> Option<&Value> {
        match self {
            Self::Request { input, .. } => Some(input),
            Self::Response {
                outcome: NativeOutcome::Ok { output },
                ..
            } => Some(output),
            Self::Event { payload, .. } => Some(payload),
            Self::StreamOpen { descriptor, .. } => Some(descriptor),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum NativeHelperFrame {
    Hello { offer: NativeHello },
    Message { message: NativeMessage },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum NativeHostFrame {
    Accept { session: NativeAccept },
    Message { message: NativeMessage },
}
