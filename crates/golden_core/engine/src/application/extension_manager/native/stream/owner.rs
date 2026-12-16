use std::{
    collections::BTreeMap,
    num::{NonZeroU32, NonZeroU64},
    sync::mpsc,
    time::{Duration, Instant},
};

use golden_io::owned_process::{ControlPipe, OwnedProcess, shared_mapping::SharedMappingReader};

#[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
use super::gpu::{GpuEvent, GpuWorker, Prepared};
use super::{RequestBacking, STREAMS_PER_HELPER, StreamRequest, issue};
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
    entries: BTreeMap<WireCounter, Entry>,
    last_key: u64,
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    preparing: Vec<Preparing>,
}

struct Entry {
    // Drop resources and finish the GPU worker before the request drops its permits.
    backing: OwnerBacking,
    request: StreamRequest,
    key: NonZeroU64,
    closing: bool,
    deadline: Option<Instant>,
}

enum OwnerBacking {
    Mapping(SharedMappingReader),
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    Gpu {
        worker: GpuWorker,
        prepared: Option<Prepared>,
    },
}

#[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
struct Preparing {
    worker: GpuWorker,
    request: StreamRequest,
    deadline: Instant,
}

impl OwnerStreams {
    pub(in super::super) fn new(inbound: mpsc::Receiver<StreamRequest>) -> Self {
        Self {
            inbound,
            entries: BTreeMap::new(),
            last_key: 0,
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            preparing: Vec::new(),
        }
    }

    pub(in super::super) fn advance(&mut self, session: &mut NativeSession, live: bool) -> ContractResult<()> {
        let now = Instant::now();
        for (&id, entry) in &mut self.entries {
            if !live {
                entry.request.close();
            }
            if entry.request.is_closed() && !entry.closing {
                session.close_stream(id).map_err(protocol)?;
                entry.closing = true;
                entry.deadline.get_or_insert(now + CLOSE_TIMEOUT);
            }
            entry.release_completed(session, id)?;
            if entry.deadline.is_some_and(|deadline| now >= deadline) {
                return Err(issue(
                    DiagnosticCode::Unavailable,
                    "native shared stream acknowledgement expired",
                ));
            }
        }
        #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
        self.advance_preparing(session, live, now)?;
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
        #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
        if let RequestBacking::Gpu(gpu) = &request.backing {
            match GpuWorker::start(gpu.clone()) {
                Ok(worker) => self.preparing.push(Preparing {
                    worker,
                    request,
                    deadline: Instant::now() + NATIVE_HANDSHAKE_TIMEOUT,
                }),
                Err(fault) => request.fail(fault),
            }
            return;
        }
        let bytes = request
            .layout
            .capacity_bytes()
            .and_then(NonZeroU32::new)
            .expect("admitted stream layout");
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
        self.offer(session, request, OwnerBacking::Mapping(mapping));
    }

    fn offer(&mut self, session: &mut NativeSession, request: StreamRequest, backing: OwnerBacking) {
        let Some(key) = self.last_key.checked_add(1).and_then(NonZeroU64::new) else {
            request.fail(issue(
                DiagnosticCode::Unavailable,
                "native shared stream mapping identifiers exhausted",
            ));
            return;
        };
        let d3d11 = match &request.backing {
            RequestBacking::Mapping(_) => None,
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            RequestBacking::Gpu(gpu) => Some(gpu.wire()),
        };
        let offer = NativeStreamOffer {
            mapping_key: WireCounter::new(key.get()),
            scope: request.scope.clone(),
            layout: request.layout.clone(),
            d3d11,
        };
        match session.open_stream(offer) {
            Ok(id) => {
                self.last_key = key.get();
                self.entries.insert(
                    id,
                    Entry {
                        backing,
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

    #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
    fn advance_preparing(&mut self, session: &mut NativeSession, live: bool, now: Instant) -> ContractResult<()> {
        let mut index = 0;
        while let Some(pending) = self.preparing.get_mut(index) {
            if !live {
                pending.request.close();
            }
            match pending.worker.receive() {
                Ok(Some(GpuEvent::Prepared(prepared))) => {
                    let pending = self.preparing.swap_remove(index);
                    if !pending.request.is_closed() {
                        self.offer(
                            session,
                            pending.request,
                            OwnerBacking::Gpu {
                                worker: pending.worker,
                                prepared: Some(prepared),
                            },
                        );
                    }
                }
                Err(fault) => self.preparing.swap_remove(index).request.fail(fault),
                Ok(None) if now >= pending.deadline => {
                    return Err(issue(DiagnosticCode::Unavailable, "native D3D11 preparation expired"));
                }
                Ok(None) => index += 1,
                Ok(Some(GpuEvent::Released(_))) => return Err(unknown_stream()),
            }
        }
        Ok(())
    }

    pub(in super::super) fn send_backing(
        &mut self,
        id: WireCounter,
        process: &OwnedProcess,
        pipe: &mut ControlPipe,
        deadline: Instant,
    ) -> ContractResult<()> {
        let entry = self.entries.get_mut(&id).ok_or_else(unknown_stream)?;
        let sent = match &mut entry.backing {
            OwnerBacking::Mapping(mapping) => mapping.send_to(process, pipe, entry.key, deadline),
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            OwnerBacking::Gpu { prepared, .. } => {
                use std::os::windows::io::AsHandle;
                let RequestBacking::Gpu(gpu) = &entry.request.backing else {
                    return Err(unknown_stream());
                };
                if !gpu.binding_live() {
                    return Err(issue(
                        DiagnosticCode::Unavailable,
                        "native D3D11 lifetime ended before handle transfer",
                    ));
                }
                let prepared = prepared.as_mut().ok_or_else(unknown_stream)?;
                let handles: Vec<_> = prepared.handles.iter().map(AsHandle::as_handle).collect();
                let sent = golden_io::owned_process::shared_handles::send(process, pipe, entry.key, &handles, deadline);
                prepared.handles.clear();
                sent
            }
        };
        sent.map_err(|error| {
            issue(
                DiagnosticCode::Unavailable,
                format!("native shared stream backing transfer failed: {error}"),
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
                #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
                if let (RequestBacking::Gpu(gpu), OwnerBacking::Gpu { prepared, .. }) =
                    (&entry.request.backing, &mut entry.backing)
                {
                    gpu.accepted(prepared.take().ok_or_else(unknown_stream)?.stream);
                }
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
            NativeStreamDelivery::Ready {
                stream_id,
                frame,
                discard,
            } => {
                let entry = self.entries.get_mut(&stream_id).ok_or_else(unknown_stream)?;
                entry.ready(session, stream_id, frame, discard)?;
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
        #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
        for pending in &self.preparing {
            pending.request.fail(fault());
        }
        // Keep outstanding entries in this owner until the process tree has retired.
    }
}

impl StreamRequest {
    fn is_closed(&self) -> bool {
        match &self.backing {
            RequestBacking::Mapping(mailbox) => mailbox.lock().expect("native stream mailbox poisoned").closed,
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            RequestBacking::Gpu(gpu) => !gpu.is_live(),
        }
    }

    fn close(&self) {
        match &self.backing {
            RequestBacking::Mapping(mailbox) => mailbox.lock().expect("native stream mailbox poisoned").close(),
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            RequestBacking::Gpu(gpu) => gpu.close(),
        }
    }

    fn fail(&self, fault: Box<Diagnostic>) {
        match &self.backing {
            RequestBacking::Mapping(mailbox) => {
                let mut mailbox = mailbox.lock().expect("native stream mailbox poisoned");
                mailbox.close();
                mailbox.fault = Some(fault);
            }
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            RequestBacking::Gpu(gpu) => gpu.fail(fault),
        }
    }
}

impl Entry {
    fn release_completed(&mut self, session: &mut NativeSession, id: WireCounter) -> ContractResult<()> {
        match (&self.request.backing, &mut self.backing) {
            (RequestBacking::Mapping(mailbox), OwnerBacking::Mapping(_)) => {
                let released = std::mem::take(&mut mailbox.lock().expect("native stream mailbox poisoned").released);
                for frame in released {
                    session.release_stream_frame(id, frame).map_err(protocol)?;
                }
            }
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            (RequestBacking::Gpu(_), OwnerBacking::Gpu { worker, .. }) => {
                while let Some(event) = worker.receive()? {
                    let GpuEvent::Released(frame) = event else {
                        return Err(unknown_stream());
                    };
                    session.release_stream_frame(id, frame).map_err(protocol)?;
                }
            }
            #[allow(unreachable_patterns)]
            _ => return Err(unknown_stream()),
        }
        Ok(())
    }

    fn ready(
        &mut self,
        session: &mut NativeSession,
        id: WireCounter,
        frame: NativeStreamFrame,
        discard: bool,
    ) -> ContractResult<()> {
        match (&self.request.backing, &mut self.backing) {
            (RequestBacking::Mapping(mailbox), OwnerBacking::Mapping(mapping)) => {
                if !discard && !mailbox.lock().expect("native stream mailbox poisoned").closed {
                    let slot = self.request.layout.slot_range(frame.slot).ok_or_else(unknown_stream)?;
                    let mut bytes = vec![0; frame.bytes as usize];
                    mapping.read_at(slot.start as usize, &mut bytes).map_err(|error| {
                        issue(
                            DiagnosticCode::Unavailable,
                            format!("native shared mapping read failed: {error}"),
                        )
                    })?;
                    let mut mailbox = mailbox.lock().expect("native stream mailbox poisoned");
                    if !mailbox.closed {
                        mailbox.frames.push_back((frame, bytes));
                        return Ok(());
                    }
                }
                session.release_stream_frame(id, frame).map_err(protocol)
            }
            #[cfg(all(windows, target_arch = "x86_64", feature = "native-d3d11-streams"))]
            (RequestBacking::Gpu(gpu), OwnerBacking::Gpu { worker, .. }) => {
                worker.ready(frame, discard || !gpu.is_live())
            }
            #[allow(unreachable_patterns)]
            _ => Err(unknown_stream()),
        }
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
