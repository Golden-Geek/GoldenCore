use std::{
    collections::BTreeMap,
    num::{NonZeroU32, NonZeroU64},
    sync::mpsc,
    time::{Duration, Instant},
};

use golden_io::owned_process::{ControlPipe, OwnedProcess, shared_mapping::SharedMappingReader};

use super::{STREAMS_PER_HELPER, StreamRequest, issue};
use crate::extensions::{
    ContractResult, Diagnostic, DiagnosticCode, WireCounter,
    native_helper::{
        NATIVE_HANDSHAKE_TIMEOUT, NativeSession, NativeSessionError, NativeStreamDelivery, NativeStreamFrame,
        NativeStreamOffer,
    },
};

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

pub(in super::super) struct OwnerStreams {
    inbound: mpsc::Receiver<StreamRequest>,
    entries: BTreeMap<WireCounter, MappedStream>,
    last_key: u64,
}

struct MappedStream {
    // Unmap before the request drops its permits.
    mapping: SharedMappingReader,
    request: StreamRequest,
    key: NonZeroU64,
    closing: bool,
    deadline: Option<Instant>,
}

impl OwnerStreams {
    pub(in super::super) fn new(inbound: mpsc::Receiver<StreamRequest>) -> Self {
        Self {
            inbound,
            entries: BTreeMap::new(),
            last_key: 0,
        }
    }

    pub(in super::super) fn advance(&mut self, session: &mut NativeSession, live: bool) -> ContractResult<()> {
        let now = Instant::now();
        for (&id, entry) in &mut self.entries {
            let (closed, released) = {
                let mut mailbox = entry.request.mailbox.lock().expect("native stream mailbox poisoned");
                if !live {
                    mailbox.close();
                }
                (mailbox.closed, std::mem::take(&mut mailbox.released))
            };
            if closed && !entry.closing {
                session.close_stream(id).map_err(protocol)?;
                entry.closing = true;
                entry.deadline.get_or_insert(now + CLOSE_TIMEOUT);
            }
            for frame in released {
                session.release_stream_frame(id, frame).map_err(protocol)?;
            }
            if entry.deadline.is_some_and(|deadline| now >= deadline) {
                return Err(issue(
                    DiagnosticCode::Unavailable,
                    "native shared stream acknowledgement expired",
                ));
            }
        }
        for _ in 0..STREAMS_PER_HELPER {
            let Ok(request) = self.inbound.try_recv() else { break };
            if !live {
                request.fail(issue(DiagnosticCode::Unavailable, "native helper is retiring"));
            } else if !request.is_closed() {
                self.open(session, request);
            }
        }
        Ok(())
    }

    fn open(&mut self, session: &mut NativeSession, request: StreamRequest) {
        let bytes = request
            .layout
            .capacity_bytes()
            .and_then(NonZeroU32::new)
            .expect("admitted stream layout");
        let Some(key) = self.last_key.checked_add(1).and_then(NonZeroU64::new) else {
            request.fail(issue(
                DiagnosticCode::Unavailable,
                "native shared stream mapping identifiers exhausted",
            ));
            return;
        };
        let mapping = match SharedMappingReader::create(bytes) {
            Ok(mapping) => mapping,
            Err(error) => {
                request.fail(issue(
                    DiagnosticCode::Unavailable,
                    format!("native shared mapping failed: {error}"),
                ));
                return;
            }
        };
        let offer = NativeStreamOffer {
            mapping_key: WireCounter::new(key.get()),
            scope: request.scope.clone(),
            layout: request.layout.clone(),
            d3d11: None,
        };
        match session.open_stream(offer) {
            Ok(id) => {
                self.last_key = key.get();
                self.entries.insert(
                    id,
                    MappedStream {
                        mapping,
                        request,
                        key,
                        closing: false,
                        deadline: Some(Instant::now() + NATIVE_HANDSHAKE_TIMEOUT),
                    },
                );
            }
            Err(error) => request.fail(issue(
                if matches!(error, NativeSessionError::Busy) {
                    DiagnosticCode::Busy
                } else {
                    DiagnosticCode::Unavailable
                },
                format!("native shared stream offer was refused: {error}"),
            )),
        }
    }

    pub(in super::super) fn send_mapping(
        &self,
        id: WireCounter,
        process: &OwnedProcess,
        pipe: &mut ControlPipe,
        deadline: Instant,
    ) -> ContractResult<()> {
        let entry = self.entries.get(&id).ok_or_else(unknown_stream)?;
        entry
            .mapping
            .send_to(process, pipe, entry.key, deadline)
            .map_err(|error| {
                issue(
                    DiagnosticCode::Unavailable,
                    format!("native shared mapping transfer failed: {error}"),
                )
            })
    }

    pub(in super::super) fn deliver(
        &mut self,
        session: &mut NativeSession,
        delivery: NativeStreamDelivery,
    ) -> ContractResult<()> {
        match delivery {
            NativeStreamDelivery::Opened {
                stream_id,
                accepted: true,
            } => {
                let entry = self.entries.get_mut(&stream_id).ok_or_else(unknown_stream)?;
                entry.deadline = entry.closing.then(|| Instant::now() + CLOSE_TIMEOUT);
            }
            NativeStreamDelivery::Opened {
                stream_id,
                accepted: false,
            } => {
                let entry = self.entries.remove(&stream_id).ok_or_else(unknown_stream)?;
                entry.request.fail(issue(
                    DiagnosticCode::Unavailable,
                    "helper declined the native shared stream",
                ));
            }
            NativeStreamDelivery::Ready { stream_id, frame, .. } => {
                let entry = self.entries.get(&stream_id).ok_or_else(unknown_stream)?;
                if !entry.copy_frame(frame)? {
                    session.release_stream_frame(stream_id, frame).map_err(protocol)?;
                }
            }
            NativeStreamDelivery::Closed { stream_id } => {
                let entry = self.entries.remove(&stream_id).ok_or_else(unknown_stream)?;
                entry
                    .request
                    .fail(issue(DiagnosticCode::Unavailable, "native shared stream detached"));
            }
            NativeStreamDelivery::Offer { .. } | NativeStreamDelivery::Close { .. } => {
                return Err(issue(
                    DiagnosticCode::Rejected,
                    "unexpected native shared stream direction",
                ));
            }
        }
        Ok(())
    }

    pub(in super::super) fn disconnect(&self) {
        let fault = || issue(DiagnosticCode::Unavailable, "native shared stream owner disconnected");
        for entry in self.entries.values() {
            entry.request.fail(fault());
        }
        for request in self.inbound.try_iter() {
            request.fail(fault());
        }
        // Keep outstanding entries in this owner until the process tree has retired.
    }
}

impl StreamRequest {
    fn is_closed(&self) -> bool {
        self.mailbox.lock().expect("native stream mailbox poisoned").closed
    }

    fn fail(&self, fault: Box<Diagnostic>) {
        let mut mailbox = self.mailbox.lock().expect("native stream mailbox poisoned");
        mailbox.close();
        mailbox.fault = Some(fault);
    }
}

impl MappedStream {
    fn copy_frame(&self, frame: NativeStreamFrame) -> ContractResult<bool> {
        if self.request.is_closed() {
            return Ok(false);
        }
        let slot = self.request.layout.slot_range(frame.slot).ok_or_else(unknown_stream)?;
        let mut bytes = vec![0; frame.bytes as usize];
        self.mapping.read_at(slot.start as usize, &mut bytes).map_err(|error| {
            issue(
                DiagnosticCode::Unavailable,
                format!("native shared mapping read failed: {error}"),
            )
        })?;
        let mut mailbox = self.request.mailbox.lock().expect("native stream mailbox poisoned");
        if mailbox.closed {
            return Ok(false);
        }
        mailbox.frames.push_back((frame, bytes));
        Ok(true)
    }
}

fn protocol(error: NativeSessionError) -> Box<Diagnostic> {
    issue(
        DiagnosticCode::Rejected,
        format!("native shared stream protocol: {error}"),
    )
}

fn unknown_stream() -> Box<Diagnostic> {
    issue(DiagnosticCode::Rejected, "unknown native shared stream")
}
