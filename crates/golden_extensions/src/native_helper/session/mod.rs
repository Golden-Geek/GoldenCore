use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};

use serde_json::Value;

use crate::{CompiledSchema, Diagnostic, MAX_REGISTRATIONS, SchemaDocument, WireCounter};

use super::{
    NATIVE_PROTOCOL, NativeAccept, NativeCredit, NativeDirection, NativeFrameError, NativeFraming, NativeHelperFrame,
    NativeHostFrame, NativeIdentity, NativeMessage, NativeOutcome, NativeRouteKey, NativeRouteKind,
    NativeStreamDelivery, NativeStreamReservation,
    handshake::{feature_fits, validate_limits},
    native_schema_digest,
    stream::{NATIVE_D3D11_STREAM_FEATURE, NATIVE_SHARED_STREAM_FEATURE},
};

mod credit;
mod lifecycle;
mod requests;
mod streams;

use credit::{CreditWindow, ReceivedEvents, SentEvents};
use lifecycle::{Lifecycle, LifecycleWrite};
use requests::{InboundRequest, OutboundRequest};
use streams::{StreamWrite, Streams};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativePeer {
    Host,
    Helper,
}

impl NativePeer {
    fn outbound(self) -> NativeDirection {
        match self {
            Self::Host => NativeDirection::HostToHelper,
            Self::Helper => NativeDirection::HelperToHost,
        }
    }
}

/// Local schema definitions for the approved routes of an accepted session.
pub struct NativeRouteSchemas {
    pub key: NativeRouteKey,
    pub input: SchemaDocument,
    pub output: Option<SchemaDocument>,
}

struct CompiledRoute {
    input: CompiledSchema,
    output: Option<Arc<CompiledSchema>>,
}

#[derive(Debug, thiserror::Error)]
pub enum NativeSessionError {
    #[error("the native helper session has retired")]
    Closed,
    #[error("the native helper session is shutting down")]
    Closing,
    #[error("native helper credit is exhausted")]
    Busy,
    #[error("native helper route is unavailable in this direction")]
    Route,
    #[error("native helper route schema is invalid or differs from the accepted fingerprint")]
    Schema,
    #[error("native helper payload failed route validation")]
    Payload(Box<Diagnostic>),
    #[error("native helper request deadline or reply reservation is invalid")]
    Budget,
    #[error("native helper control frame failed")]
    Frame(#[from] NativeFrameError),
    #[error("native helper request or event is unknown or already complete")]
    UnknownWork,
    #[error("native helper returned credit for work it did not receive")]
    InvalidCredit,
    #[error("native helper sent an unexpected message or request identifier")]
    Protocol,
    #[error("native shared streams are unavailable for this peer or state")]
    StreamUnavailable,
    #[error("native shared stream layout or frame bounds are invalid")]
    StreamBounds,
    #[error("native shared stream mapping write failed")]
    StreamWrite(#[source] io::Error),
}

#[derive(Debug, PartialEq)]
pub enum NativeCompletion {
    Response(NativeOutcome),
    Cancelled,
    Deadline,
}

#[derive(Debug, PartialEq)]
pub enum NativeDelivery {
    Request {
        id: WireCounter,
        route: NativeRouteKey,
        input: Value,
        deadline: Duration,
    },
    Event {
        receipt: WireCounter,
        route: NativeRouteKey,
        payload: Value,
    },
    CancelRequest {
        id: WireCounter,
    },
    PeerShutdown {
        cancelled_outbound: Vec<WireCounter>,
    },
    Completion {
        id: WireCounter,
        outcome: NativeCompletion,
    },
    Stream(NativeStreamDelivery),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeWrite {
    Idle,
    Sent,
    /// The owner must send this stream's mapping record before writing another frame.
    StreamOffered(WireCounter),
    Expired(WireCounter),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeRetirementReason {
    Disconnected,
    Transport,
    Protocol,
    PeerError,
    HeartbeatTimeout,
    GracefulShutdown,
    ShutdownTimeout,
}

/// One terminal report. The transport owner still holds generation resources until its
/// retirement proof. Requests cancelled earlier are absent from `unavailable`.
#[derive(Debug)]
pub struct NativeRetirement {
    pub reason: NativeRetirementReason,
    pub unavailable: Vec<WireCounter>,
    pub cancel_inbound: Vec<WireCounter>,
    pub unresolved_streams: Vec<NativeStreamReservation>,
}

/// Session core for one private control stream. Drive parsing and writes on the
/// transport owner and supply monotonic elapsed times from its own clock.
pub struct NativeSession {
    peer: NativePeer,
    identity: NativeIdentity,
    codec: NativeFraming,
    max_frame_bytes: u32,
    routes: BTreeMap<NativeRouteKey, CompiledRoute>,
    tx: CreditWindow,
    rx: CreditWindow,
    outbound: BTreeMap<WireCounter, OutboundRequest>,
    inbound: BTreeMap<WireCounter, InboundRequest>,
    last_sent_id: u64,
    last_received_id: WireCounter,
    last_receipt: u64,
    sent_events: SentEvents,
    received_events: ReceivedEvents,
    work: VecDeque<QueuedFrame>,
    control: VecDeque<QueuedFrame>,
    streams: Streams,
    lifecycle: Lifecycle,
    retirement: Option<NativeRetirement>,
}

struct QueuedFrame {
    body: QueuedBody,
    sent: Sent,
}

enum QueuedBody {
    Encoded(Vec<u8>),
    Request(NativeMessage),
}

enum Sent {
    Request(WireCounter),
    Response(WireCounter),
    Cancel(WireCounter),
    Event(u32),
    Credit(NativeCredit),
    Lifecycle(LifecycleWrite),
    Stream(StreamWrite),
}

impl NativeSession {
    /// True once the session has fenced all its routes.
    pub fn is_retired(&self) -> bool {
        matches!(self.lifecycle, Lifecycle::Retired)
    }

    /// Starts a session using an elapsed clock whose origin is session acceptance.
    pub fn new(
        peer: NativePeer,
        accepted: NativeAccept,
        schemas: Vec<NativeRouteSchemas>,
    ) -> Result<Self, NativeSessionError> {
        Self::new_at(peer, accepted, schemas, Duration::ZERO)
    }

    /// Starts a session at the current elapsed time on the owner's clock.
    pub fn new_at(
        peer: NativePeer,
        accepted: NativeAccept,
        schemas: Vec<NativeRouteSchemas>,
        now: Duration,
    ) -> Result<Self, NativeSessionError> {
        let NativeAccept {
            protocol,
            identity,
            features,
            routes: accepted_routes,
            max_frame_bytes,
            to_host_credit,
            to_helper_credit,
            ..
        } = accepted;
        if protocol.major != NATIVE_PROTOCOL.major
            || !(NATIVE_PROTOCOL.min_minor..=NATIVE_PROTOCOL.max_minor).contains(&protocol.minor)
            || validate_limits(max_frame_bytes, &[to_host_credit, to_helper_credit]).is_err()
            || accepted_routes.len() > MAX_REGISTRATIONS
            || schemas.len() > MAX_REGISTRATIONS
            || features.iter().any(|id| !feature_fits(id, protocol, max_frame_bytes))
        {
            return Err(NativeSessionError::Protocol);
        }
        let mut local = BTreeMap::new();
        for definition in schemas {
            if local.insert(definition.key.clone(), definition).is_some() {
                return Err(NativeSessionError::Schema);
            }
        }
        let mut routes = BTreeMap::new();
        for accepted in accepted_routes {
            let Some(definition) = local.remove(&accepted.key) else {
                return Err(NativeSessionError::Schema);
            };
            if native_schema_digest(&definition.input, definition.output.as_ref())
                .map_err(NativeSessionError::Payload)?
                != accepted.schema_digest
                || definition.input.packed_layout().is_some()
                || definition
                    .output
                    .as_ref()
                    .is_some_and(|schema| schema.packed_layout().is_some())
                || (accepted.key.kind == NativeRouteKind::Service) != definition.output.is_some()
            {
                return Err(NativeSessionError::Schema);
            }
            let input = definition.input.compile().map_err(NativeSessionError::Payload)?;
            let output = definition
                .output
                .map(SchemaDocument::compile)
                .transpose()
                .map_err(NativeSessionError::Payload)?
                .map(Arc::new);
            routes.insert(accepted.key, CompiledRoute { input, output });
        }
        let (tx, rx) = match peer {
            NativePeer::Host => (to_helper_credit, to_host_credit),
            NativePeer::Helper => (to_host_credit, to_helper_credit),
        };
        Ok(Self {
            peer,
            identity,
            codec: NativeFraming::new(max_frame_bytes)?,
            max_frame_bytes,
            routes,
            tx: CreditWindow::new(tx),
            rx: CreditWindow::new(rx),
            outbound: BTreeMap::new(),
            inbound: BTreeMap::new(),
            last_sent_id: 0,
            last_received_id: WireCounter::new(0),
            last_receipt: 0,
            sent_events: SentEvents::default(),
            received_events: ReceivedEvents::default(),
            work: VecDeque::new(),
            control: VecDeque::new(),
            streams: Streams::new(
                features.iter().any(|id| id.as_str() == NATIVE_SHARED_STREAM_FEATURE),
                features.iter().any(|id| id.as_str() == NATIVE_D3D11_STREAM_FEATURE),
            ),
            lifecycle: Lifecycle::active(now),
            retirement: None,
        })
    }

    pub fn identity(&self) -> &NativeIdentity {
        &self.identity
    }

    /// Returns charged send and receive windows, including queued work and reserved replies.
    pub fn outstanding(&self) -> (NativeCredit, NativeCredit) {
        (self.tx.outstanding(), self.rx.outstanding())
    }

    pub fn send_event(&mut self, route: &NativeRouteKey, payload: Value) -> Result<(), NativeSessionError> {
        self.require_active()?;
        self.validate_event(route, &payload, true)?;
        let bytes = self.encode(&NativeMessage::Event {
            route: route.clone(),
            payload,
        })?;
        let charge = body_bytes(&bytes);
        self.tx.reserve(charge)?;
        self.work.push_back(QueuedFrame {
            body: QueuedBody::Encoded(bytes),
            sent: Sent::Event(charge),
        });
        Ok(())
    }

    /// Releases an event after the local consumer completes. The peer receives the
    /// credit for the completed prefix on the next successful write.
    pub fn complete_event(&mut self, receipt: WireCounter) -> Result<(), NativeSessionError> {
        self.require_open()?;
        self.received_events.complete(receipt)
    }

    /// Writes at most one frame. Lifecycle, responses, cancellation and credit have
    /// reserved progress independent of queued work.
    pub fn write_next(&mut self, output: &mut impl Write, now: Duration) -> Result<NativeWrite, NativeSessionError> {
        self.check_lifecycle_deadline(now)?;
        let frame = if let Some((message, sent)) = self.shutdown_frame() {
            self.lifecycle_frame(message, sent)?
        } else if let Some((message, sent)) = self.heartbeat_frame(now)? {
            self.lifecycle_frame(message, sent)?
        } else if let Some(frame) = self.next_stream_close()? {
            frame
        } else if let Some(frame) = self.control.pop_front() {
            frame
        } else if let Some(returned) = self.received_events.completed_prefix() {
            let bytes = self.encode(&NativeMessage::Credit { returned })?;
            QueuedFrame {
                body: QueuedBody::Encoded(bytes),
                sent: Sent::Credit(returned),
            }
        } else if let Some(frame) = self.work.pop_front() {
            frame
        } else {
            return Ok(NativeWrite::Idle);
        };
        let bytes = match frame.body {
            QueuedBody::Encoded(bytes) => bytes,
            QueuedBody::Request(mut message) => {
                if let Some(id) = self.request_for_write(&mut message, now) {
                    return Ok(NativeWrite::Expired(id));
                }
                self.encode(&message)
                    .expect("reducing the request deadline fits its reserved frame")
            }
        };
        if let Err(error) = output.write_all(&bytes) {
            self.retire(NativeRetirementReason::Transport);
            return Err(NativeFrameError::Io(error).into());
        }
        match frame.sent {
            Sent::Request(id) => {
                let request = self.outbound.get_mut(&id).expect("queued request");
                let charge = body_bytes(&bytes) + request.terms.reply_bytes;
                self.tx.release_bytes(request.terms.charge - charge);
                request.terms.charge = charge;
                request.sent = true;
            }
            Sent::Response(id) => {
                let request = self.inbound.remove(&id).expect("queued response");
                self.rx.release_one(request.terms.charge);
            }
            Sent::Cancel(_) => {}
            Sent::Event(bytes) => self.sent_events.sent(bytes),
            Sent::Credit(returned) => {
                self.received_events.flushed(returned.frames);
                self.rx.release(returned);
            }
            Sent::Lifecycle(sent) => self.lifecycle_frame_sent(sent, now),
            Sent::Stream(sent) => {
                if let StreamWrite::Open(id) = sent {
                    self.streams.written(StreamWrite::Open(id));
                    return Ok(NativeWrite::StreamOffered(id));
                }
                self.streams.written(sent);
            }
        }
        Ok(NativeWrite::Sent)
    }

    /// Processes one frame. EOF, I/O failure and protocol violations retire this
    /// session. The owner takes the terminal report once to complete affected callers.
    pub fn read_next(
        &mut self,
        input: &mut impl Read,
        now: impl FnOnce() -> Duration,
    ) -> Result<Option<NativeDelivery>, NativeSessionError> {
        self.require_open()?;
        let read = self.read_frame(input);
        let (message, bytes) = match read {
            Ok(Some((message, bytes))) => (message, bytes),
            Ok(None) => {
                self.retire(NativeRetirementReason::Disconnected);
                return Ok(None);
            }
            Err(error) => {
                let reason = match &error {
                    NativeSessionError::Frame(NativeFrameError::Io(error))
                        if error.kind() != io::ErrorKind::UnexpectedEof =>
                    {
                        NativeRetirementReason::Transport
                    }
                    _ => NativeRetirementReason::Protocol,
                };
                self.retire(reason);
                return Err(error);
            }
        };
        let now = now();
        self.check_lifecycle_deadline(now)?;
        let result = self.receive(message, bytes, now);
        if result.is_err() {
            self.retire(NativeRetirementReason::Protocol);
        }
        result
    }

    /// Fences the generation's control state when the owner observes a disconnect.
    pub fn disconnect(&mut self) {
        self.retire(NativeRetirementReason::Disconnected);
    }

    pub fn take_retirement(&mut self) -> Option<NativeRetirement> {
        self.retirement.take()
    }

    fn retire(&mut self, reason: NativeRetirementReason) {
        if matches!(self.lifecycle, Lifecycle::Retired) {
            return;
        }
        self.lifecycle = Lifecycle::Retired;
        self.work.clear();
        self.control.clear();
        self.retirement = Some(NativeRetirement {
            reason,
            unavailable: self
                .outbound
                .iter()
                .filter_map(|(&id, call)| (!call.settled).then_some(id))
                .collect(),
            cancel_inbound: self
                .inbound
                .iter()
                .filter_map(|(&id, call)| (!call.cancelled && !call.response_queued).then_some(id))
                .collect(),
            unresolved_streams: self.streams.reservations(),
        });
    }

    fn receive(
        &mut self,
        message: NativeMessage,
        bytes: u32,
        now: Duration,
    ) -> Result<Option<NativeDelivery>, NativeSessionError> {
        match message {
            NativeMessage::Request {
                request_id,
                route,
                remaining_ms,
                reply_bytes,
                input,
            } => {
                let discard = self.discard_crossing_work()?;
                let delivery = self.receive_request(request_id, route, remaining_ms, reply_bytes, input, bytes, now)?;
                self.receive_crossing_request(delivery, discard, now)
            }
            NativeMessage::Response { request_id, outcome } => self.receive_response(request_id, outcome, bytes, now),
            NativeMessage::Event { route, payload } => {
                let discard = self.discard_crossing_work()?;
                self.validate_event(&route, &payload, false)?;
                let receipt = next_id(self.last_receipt)?;
                self.rx.reserve(bytes)?;
                self.last_receipt = receipt.get();
                self.received_events.push(receipt, bytes);
                if discard {
                    self.received_events.complete(receipt)?;
                    return Ok(None);
                }
                Ok(Some(NativeDelivery::Event {
                    receipt,
                    route,
                    payload,
                }))
            }
            NativeMessage::Cancel { request_id } => self.receive_cancel(request_id),
            NativeMessage::Credit { returned } => {
                self.sent_events.returned(returned)?;
                self.tx.release(returned);
                Ok(None)
            }
            NativeMessage::Heartbeat { sequence, reply } => {
                self.receive_heartbeat(sequence, reply, now)?;
                Ok(None)
            }
            NativeMessage::SharedStream { signal } => self.receive_stream(signal),
            NativeMessage::Shutdown {} => self.receive_shutdown(now).map(Some),
            NativeMessage::ShutdownAck {} => {
                self.receive_shutdown_ack()?;
                Ok(None)
            }
            NativeMessage::Error { .. } => {
                self.retire(NativeRetirementReason::PeerError);
                Ok(None)
            }
            _ => Err(NativeSessionError::Protocol),
        }
    }

    fn route(
        &self,
        key: &NativeRouteKey,
        kind: NativeRouteKind,
        sending: bool,
    ) -> Result<&CompiledRoute, NativeSessionError> {
        if key.kind != kind || (key.direction == self.peer.outbound()) != sending {
            return Err(NativeSessionError::Route);
        }
        self.routes.get(key).ok_or(NativeSessionError::Route)
    }

    fn validate_event(&self, key: &NativeRouteKey, payload: &Value, sending: bool) -> Result<(), NativeSessionError> {
        validate(&self.route(key, NativeRouteKind::Event, sending)?.input, payload)
    }

    fn require_open(&self) -> Result<(), NativeSessionError> {
        if matches!(self.lifecycle, Lifecycle::Retired) {
            Err(NativeSessionError::Closed)
        } else {
            Ok(())
        }
    }

    fn require_active(&self) -> Result<(), NativeSessionError> {
        match self.lifecycle {
            Lifecycle::Active(_) => Ok(()),
            Lifecycle::Closing(_) => Err(NativeSessionError::Closing),
            Lifecycle::Retired => Err(NativeSessionError::Closed),
        }
    }

    fn lifecycle_frame(&self, message: NativeMessage, sent: LifecycleWrite) -> Result<QueuedFrame, NativeFrameError> {
        Ok(QueuedFrame {
            body: QueuedBody::Encoded(self.encode(&message)?),
            sent: Sent::Lifecycle(sent),
        })
    }

    fn encode(&self, message: &NativeMessage) -> Result<Vec<u8>, NativeFrameError> {
        self.codec.encode_message(message)
    }

    fn read_frame(&self, input: &mut impl Read) -> Result<Option<(NativeMessage, u32)>, NativeSessionError> {
        match self.peer {
            NativePeer::Host => match self.codec.read(input)? {
                Some((NativeHelperFrame::Message { message }, bytes)) => Ok(Some((message, bytes))),
                None => Ok(None),
                _ => Err(NativeSessionError::Protocol),
            },
            NativePeer::Helper => match self.codec.read(input)? {
                Some((NativeHostFrame::Message { message }, bytes)) => Ok(Some((message, bytes))),
                None => Ok(None),
                _ => Err(NativeSessionError::Protocol),
            },
        }
    }
}

fn validate(schema: &CompiledSchema, value: &Value) -> Result<(), NativeSessionError> {
    schema
        .validate_scoped(value, |_| {
            Err("native control values require broker admission for references and resources".into())
        })
        .map_err(NativeSessionError::Payload)
}

fn next_id(previous: u64) -> Result<WireCounter, NativeSessionError> {
    previous
        .checked_add(1)
        .map(WireCounter::new)
        .ok_or(NativeSessionError::Protocol)
}

fn body_bytes(frame: &[u8]) -> u32 {
    (frame.len() - 4) as u32
}
