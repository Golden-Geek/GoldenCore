use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_script::{BehaviorServiceReply, DEVICE_PACKET_BYTES, PendingBehaviorService};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, LocalId, PackageSelection,
    guest::{QuotaPermit, RequestQuota},
};

const MAX_BINDINGS: usize = 512;
const MAX_SCOPES: usize = 16;
const MAX_OPEN: usize = 4;
const MAX_EVENTS: usize = 32;
const MAX_WRITES: usize = 16;
const MAX_ENCODED: usize = DEVICE_PACKET_BYTES.div_ceil(3) * 4;
const MAX_WIRE: usize = MAX_ENCODED + 512;

/// Local access approved for a device scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceAccess {
    /// Receive events from this connection.
    Read,
    /// Send commands to this connection.
    Write,
    /// Receive events and send commands on this connection.
    ReadWrite,
}

/// A capability for an exact live device connection. Only its local owner creates it.
#[derive(Clone)]
pub struct DeviceEndpoint {
    port: Arc<Port>,
}

/// The trusted application's side of one selected device connection.
/// Dropping the owner disconnects it. A reconnection always needs a new binding.
pub struct DeviceConnection {
    endpoint: DeviceEndpoint,
}

struct Port {
    identity: LocalId,
    connected: AtomicBool,
    state: Mutex<PortState>,
    event_ready: Condvar,
    command_ready: Condvar,
}

#[derive(Default)]
struct PortState {
    readers: usize,
    next: u64,
    events: VecDeque<Arc<[u8]>>,
    next_write: u64,
    writes: VecDeque<DeviceWrite>,
    write_active: bool,
}

impl DeviceConnection {
    /// The maximum event or command size supported by this broker.
    pub const MAX_PACKET_BYTES: usize = DEVICE_PACKET_BYTES;

    /// Create a connection for an identity already selected by the local device owner.
    pub fn new(identity: LocalId) -> Self {
        Self {
            endpoint: DeviceEndpoint {
                port: Arc::new(Port {
                    identity,
                    connected: AtomicBool::new(true),
                    state: Mutex::default(),
                    event_ready: Condvar::new(),
                    command_ready: Condvar::new(),
                }),
            },
        }
    }

    /// The application-owned device identifier for this connection.
    pub fn identity(&self) -> &LocalId {
        &self.endpoint.port.identity
    }

    /// Capture this exact connection for a local extension binding.
    pub fn endpoint(&self) -> DeviceEndpoint {
        self.endpoint.clone()
    }

    /// Publish input from the device and return the number of open readers.
    /// A slow reader receives a gap error when it falls behind the bounded event history.
    pub fn publish_event(&self, bytes: &[u8]) -> ContractResult<usize> {
        if bytes.len() > DEVICE_PACKET_BYTES {
            return Err(packet_limit());
        }
        let port = &self.endpoint.port;
        let mut state = port.state.lock().expect("device state poisoned");
        if state.readers > 0 {
            state.next = state
                .next
                .checked_add(1)
                .ok_or_else(|| fault(DiagnosticCode::Unavailable, "device event sequence exhausted"))?;
            if state.events.len() == MAX_EVENTS {
                state.events.pop_front();
            }
            state.events.push_back(Arc::from(bytes));
            port.event_ready.notify_all();
        }
        Ok(state.readers)
    }

    /// Poll the next command on the device owner without waiting.
    pub fn try_write(&self) -> Option<DeviceWrite> {
        self.receive_write(Duration::ZERO)
    }

    /// Take the next command on the device owner, waiting at most `timeout`.
    /// Run its checked effect off the actor and return the result before taking another.
    pub fn receive_write(&self, timeout: Duration) -> Option<DeviceWrite> {
        let port = &self.endpoint.port;
        let state = port.state.lock().expect("device state poisoned");
        let mut state = if timeout.is_zero() {
            state
        } else {
            port.command_ready
                .wait_timeout_while(state, timeout, |state| state.write_active || state.writes.is_empty())
                .expect("device state poisoned")
                .0
        };
        if state.write_active {
            return None;
        }
        let mut write = state.writes.pop_front()?;
        state.write_active = true;
        write.slot = Some(DeviceWriteSlot(port.clone()));
        Some(write)
    }
}

impl Drop for DeviceConnection {
    fn drop(&mut self) {
        let port = &self.endpoint.port;
        port.connected.store(false, Ordering::Release);
        let writes = {
            let mut state = port.state.lock().expect("device state poisoned");
            state.events.clear();
            std::mem::take(&mut state.writes)
        };
        port.event_ready.notify_all();
        drop(writes);
    }
}

impl DeviceEndpoint {
    fn check(&self) -> ContractResult<()> {
        self.port
            .connected
            .load(Ordering::Acquire)
            .then_some(())
            .ok_or_else(|| fault(DiagnosticCode::Unavailable, "the selected device disconnected"))
    }
}

type Check = Arc<dyn Fn() -> ContractResult<()> + Send + Sync>;
type Permits = [QuotaPermit; 2];
type WriteReply = (ContractResult<()>, Permits);

/// Liveness and timing to use at device I/O boundaries on the authoritative owner.
pub struct DeviceWriteGuard {
    check: Check,
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
}

impl DeviceWriteGuard {
    /// Check the current call, grant, handle, connection and deadline before a device effect.
    pub fn check(&self) -> ContractResult<()> {
        if Instant::now() >= self.deadline {
            return Err(fault(DiagnosticCode::Timeout, "device command deadline elapsed"));
        }
        (self.check)()?;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(fault(DiagnosticCode::Cancelled, "the device command was abandoned"));
        }
        Ok(())
    }

    /// The maximum time left for a cancellable device operation.
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

/// A bounded command admitted for execution on the trusted device owner.
pub struct DeviceWrite {
    id: u64,
    bytes: Vec<u8>,
    guard: DeviceWriteGuard,
    sender: mpsc::SyncSender<WriteReply>,
    permits: Permits,
    flight: WriteFlight,
    slot: Option<DeviceWriteSlot>,
}

impl DeviceWrite {
    /// Apply a command at the local device. Perform any blocking I/O off the actor,
    /// obey the guard's remaining time, and recheck it before any deferred effect.
    /// A failure or cancellation is never replayed.
    pub fn apply(self, effect: impl FnOnce(&[u8], &DeviceWriteGuard) -> io::Result<()>) -> ContractResult<()> {
        let result = self.guard.check().and_then(|()| {
            let applied = effect(&self.bytes, &self.guard);
            self.guard.check()?;
            applied.map_err(|_| fault(DiagnosticCode::Unavailable, "the device command failed"))
        });
        drop(self.flight);
        drop(self.slot);
        let _ = self.sender.try_send((result.clone(), self.permits));
        result
    }
}

struct DeviceWriteSlot(Arc<Port>);

impl Drop for DeviceWriteSlot {
    fn drop(&mut self) {
        self.0.state.lock().expect("device state poisoned").write_active = false;
        self.0.command_ready.notify_one();
    }
}

struct Binding {
    endpoint: DeviceEndpoint,
    access: DeviceAccess,
    live: AtomicBool,
}

impl Binding {
    fn check(&self) -> ContractResult<()> {
        if !self.live.load(Ordering::Acquire) {
            return Err(fault(DiagnosticCode::StaleTarget, "the device binding was withdrawn"));
        }
        self.endpoint.check()
    }
}

#[derive(Default)]
struct State {
    closed: bool,
    bindings: BTreeMap<(PackageSelection, LocalId), Arc<Binding>>,
}

pub(crate) struct DeviceBroker {
    state: Mutex<State>,
    requests: Arc<RequestQuota>,
    handles: Arc<RequestQuota>,
}

impl Default for DeviceBroker {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            requests: Arc::new(RequestQuota::new(64, 1024 * 1024)),
            handles: Arc::new(RequestQuota::new(64, 0)),
        }
    }
}

impl DeviceBroker {
    pub(crate) fn bind(
        &self,
        selection: PackageSelection,
        scope: LocalId,
        endpoint: DeviceEndpoint,
        access: DeviceAccess,
    ) -> ContractResult<()> {
        endpoint.check()?;
        let mut state = self.state.lock().expect("device broker state poisoned");
        if state.closed {
            return Err(fault(DiagnosticCode::Unavailable, "device broker is stopping"));
        }
        let key = (selection, scope);
        if state.bindings.len() >= MAX_BINDINGS && !state.bindings.contains_key(&key) {
            return Err(fault(DiagnosticCode::Busy, "device binding capacity is exhausted"));
        }
        if let Some(old) = state.bindings.remove(&key) {
            old.live.store(false, Ordering::Release);
        }
        state.bindings.insert(
            key,
            Arc::new(Binding {
                endpoint,
                access,
                live: AtomicBool::new(true),
            }),
        );
        Ok(())
    }

    pub(crate) fn unbind(&self, selection: &PackageSelection, scope: &LocalId) {
        let mut state = self.state.lock().expect("device broker state poisoned");
        if let Some(old) = state.bindings.remove(&(selection.clone(), scope.clone())) {
            old.live.store(false, Ordering::Release);
        }
    }

    pub(crate) fn shutdown(&self) {
        let mut state = self.state.lock().expect("device broker state poisoned");
        state.closed = true;
        for binding in std::mem::take(&mut state.bindings).into_values() {
            binding.live.store(false, Ordering::Release);
        }
    }

    pub(super) fn turn(
        self: &Arc<Self>,
        publisher: ExtensionLease,
        scopes: &BTreeSet<LocalId>,
        writable: bool,
    ) -> ContractResult<DeviceTurn> {
        if scopes.len() > MAX_SCOPES {
            return Err(fault(DiagnosticCode::Rejected, "too many device scopes for one call"));
        }
        let state = self.state.lock().expect("device broker state poisoned");
        let selection = &publisher.identity().selection;
        let bindings = scopes
            .iter()
            .map(|scope| {
                let binding = state
                    .bindings
                    .get(&(selection.clone(), scope.clone()))
                    .ok_or_else(|| fault(DiagnosticCode::Unavailable, "device scope has no selected connection"))?;
                binding.check()?;
                Ok((scope.clone(), binding.clone()))
            })
            .collect::<ContractResult<_>>()?;
        Ok(DeviceTurn {
            broker: self.clone(),
            publisher,
            bindings,
            writable,
            handles: Mutex::default(),
        })
    }
}

pub(super) struct DeviceTurn {
    broker: Arc<DeviceBroker>,
    publisher: ExtensionLease,
    bindings: BTreeMap<LocalId, Arc<Binding>>,
    writable: bool,
    handles: Mutex<BTreeMap<Uuid, Arc<Handle>>>,
}

struct Handle {
    binding: Arc<Binding>,
    open: AtomicBool,
    cursor: Option<Mutex<u64>>,
    writable: bool,
    reading: AtomicBool,
    writing: AtomicBool,
    _permit: QuotaPermit,
}

impl Handle {
    fn check(&self) -> ContractResult<()> {
        self.binding.check()?;
        self.open.load(Ordering::Acquire).then_some(()).ok_or_else(stale_handle)
    }

    fn close(&self) {
        if self.open.swap(false, Ordering::AcqRel) && self.cursor.is_some() {
            let port = &self.binding.endpoint.port;
            let mut state = port.state.lock().expect("device state poisoned");
            state.readers -= 1;
            if state.readers == 0 {
                state.events.clear();
            }
            port.event_ready.notify_all();
        }
    }

    fn event(&self, timeout: Duration) -> Option<ContractResult<Vec<u8>>> {
        let mut cursor = self
            .cursor
            .as_ref()
            .expect("readable device")
            .lock()
            .expect("device cursor poisoned");
        let port = &self.binding.endpoint.port;
        let state = port.state.lock().expect("device state poisoned");
        let (state, _) = port
            .event_ready
            .wait_timeout_while(state, timeout, |state| {
                *cursor == state.next && self.open.load(Ordering::Acquire) && port.connected.load(Ordering::Acquire)
            })
            .expect("device state poisoned");
        if let Err(error) = self.check() {
            return Some(Err(error));
        }
        let oldest = state.next - state.events.len() as u64;
        if *cursor < oldest {
            *cursor = state.next;
            return Some(Err(fault(
                DiagnosticCode::RevisionConflict,
                "device event history overflowed",
            )));
        }
        let bytes = state.events.get((*cursor - oldest) as usize)?.clone();
        *cursor += 1;
        drop(state);
        Some(Ok(json(STANDARD.encode(&bytes))))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.close();
    }
}

struct ReadFlight(Arc<Handle>);

impl Drop for ReadFlight {
    fn drop(&mut self) {
        self.0.reading.store(false, Ordering::Release);
    }
}

struct WriteFlight(Arc<Handle>);

impl Drop for WriteFlight {
    fn drop(&mut self) {
        self.0.writing.store(false, Ordering::Release);
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Operation {
    Open { scope: LocalId },
    Receive { id: Uuid },
    Send { id: Uuid, bytes: String },
    Close { id: Uuid },
}

impl DeviceTurn {
    pub(super) fn end(&self) {
        let handles = std::mem::take(&mut *self.handles.lock().expect("device handles poisoned"));
        for handle in handles.into_values() {
            handle.close();
        }
    }

    pub(super) fn start(
        &self,
        input: Vec<u8>,
        check: Check,
        deadline: Instant,
    ) -> ContractResult<Box<dyn PendingBehaviorService>> {
        check()?;
        if input.len() > MAX_WIRE {
            return Err(packet_limit());
        }
        let op = serde_json::from_slice(&input)
            .map_err(|_| fault(DiagnosticCode::InvalidPayload, "invalid device request"))?;
        match op {
            Operation::Open { scope } => self.open(&scope, check),
            Operation::Close { id } => {
                let handle = self
                    .handles
                    .lock()
                    .expect("device handles poisoned")
                    .remove(&id)
                    .ok_or_else(stale_handle)?;
                handle.close();
                Ok(ready((), check))
            }
            Operation::Receive { id } => self.receive(id, check),
            Operation::Send { id, bytes } => self.send(id, bytes, check, deadline),
        }
    }

    fn open(&self, scope: &LocalId, check: Check) -> ContractResult<Box<dyn PendingBehaviorService>> {
        let binding = self.bindings.get(scope).ok_or_else(no_access)?;
        binding.check()?;
        let readable = binding.access != DeviceAccess::Write;
        let writable = self.writable && binding.access != DeviceAccess::Read;
        if !readable && !writable {
            return Err(no_access());
        }
        let mut handles = self.handles.lock().expect("device handles poisoned");
        let id = Uuid::new_v4();
        if handles.len() >= MAX_OPEN || handles.contains_key(&id) {
            return Err(fault(DiagnosticCode::Busy, "device handle capacity exhausted"));
        }
        let permit = self.broker.handles.reserve(0)?;
        let cursor = readable.then(|| {
            let mut state = binding.endpoint.port.state.lock().expect("device state poisoned");
            state.readers += 1;
            Mutex::new(state.next)
        });
        let handle = Arc::new(Handle {
            binding: binding.clone(),
            open: AtomicBool::new(true),
            cursor,
            writable,
            reading: AtomicBool::new(false),
            writing: AtomicBool::new(false),
            _permit: permit,
        });
        handles.insert(id, handle.clone());
        Ok(ready(id, with_handle(check, handle)))
    }

    fn receive(&self, id: Uuid, check: Check) -> ContractResult<Box<dyn PendingBehaviorService>> {
        let handle = self.handle(id)?;
        let check = with_handle(check, handle.clone());
        check()?;
        if handle.cursor.is_none() {
            return Err(no_access());
        }
        let permits = self.reserve(MAX_WIRE + DEVICE_PACKET_BYTES)?;
        if handle.reading.swap(true, Ordering::AcqRel) {
            return Err(fault(
                DiagnosticCode::Busy,
                "device handle already has a pending receive",
            ));
        }
        Ok(Box::new(PendingDevice {
            reply: Reply::Event {
                flight: ReadFlight(handle),
                _permits: permits,
            },
            check,
        }))
    }

    fn send(
        &self,
        id: Uuid,
        body: String,
        check: Check,
        deadline: Instant,
    ) -> ContractResult<Box<dyn PendingBehaviorService>> {
        let handle = self.handle(id)?;
        let check = with_handle(check, handle.clone());
        check()?;
        if !handle.writable {
            return Err(no_access());
        }
        if body.len() > MAX_ENCODED {
            return Err(packet_limit());
        }
        let permits = self.reserve(body.len() + DEVICE_PACKET_BYTES + 512)?;
        let bytes = STANDARD.decode(body).map_err(|_| packet_limit())?;
        if bytes.len() > DEVICE_PACKET_BYTES {
            return Err(packet_limit());
        }
        if handle.writing.swap(true, Ordering::AcqRel) {
            return Err(fault(DiagnosticCode::Busy, "device handle already has a pending send"));
        }
        let endpoint = handle.binding.endpoint.clone();
        let flight = WriteFlight(handle);
        let (sender, receiver) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let guard = DeviceWriteGuard {
            check: check.clone(),
            cancelled: cancelled.clone(),
            deadline,
        };
        let id = {
            let mut state = endpoint.port.state.lock().expect("device state poisoned");
            check()?;
            if state.writes.len() >= MAX_WRITES {
                return Err(fault(DiagnosticCode::Busy, "device command queue is full"));
            }
            let id = state.next_write;
            state.next_write = id
                .checked_add(1)
                .ok_or_else(|| fault(DiagnosticCode::Unavailable, "device command sequence exhausted"))?;
            state.writes.push_back(DeviceWrite {
                id,
                bytes,
                guard,
                sender,
                permits,
                flight,
                slot: None,
            });
            endpoint.port.command_ready.notify_one();
            id
        };
        Ok(Box::new(PendingDevice {
            reply: Reply::Command {
                id,
                endpoint,
                receiver,
                cancelled,
                retained: None,
            },
            check,
        }))
    }

    fn handle(&self, id: Uuid) -> ContractResult<Arc<Handle>> {
        self.handles
            .lock()
            .expect("device handles poisoned")
            .get(&id)
            .cloned()
            .ok_or_else(stale_handle)
    }

    fn reserve(&self, bytes: usize) -> ContractResult<Permits> {
        Ok([
            self.broker.requests.reserve(bytes)?,
            self.publisher.reserve_request(bytes)?,
        ])
    }
}

enum Reply {
    Ready(Option<Vec<u8>>),
    Event {
        flight: ReadFlight,
        _permits: Permits,
    },
    Command {
        id: u64,
        endpoint: DeviceEndpoint,
        receiver: mpsc::Receiver<WriteReply>,
        cancelled: Arc<AtomicBool>,
        retained: Option<Permits>,
    },
}

struct PendingDevice {
    reply: Reply,
    check: Check,
}

impl PendingBehaviorService for PendingDevice {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        if let Err(error) = (self.check)() {
            return Some(Err(wire(error)));
        }
        match &mut self.reply {
            Reply::Ready(reply) => reply.take().map(Ok),
            Reply::Event { flight, .. } => flight.0.event(timeout).map(|result| result.map_err(wire)),
            Reply::Command { receiver, retained, .. } => match receiver.recv_timeout(timeout) {
                Ok((result, permits)) => {
                    *retained = Some(permits);
                    Some(result.map(json).map_err(wire))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(wire(fault(
                    DiagnosticCode::Unavailable,
                    "device command could not complete",
                )))),
            },
        }
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        (self.check)().map_err(wire)
    }
}

impl Drop for PendingDevice {
    fn drop(&mut self) {
        if let Reply::Command {
            id,
            endpoint,
            cancelled,
            ..
        } = &self.reply
        {
            cancelled.store(true, Ordering::Release);
            let removed = {
                let mut state = endpoint.port.state.lock().expect("device state poisoned");
                let position = state.writes.iter().position(|write| write.id == *id);
                position.and_then(|position| state.writes.remove(position))
            };
            drop(removed);
        }
    }
}

fn ready(value: impl Serialize, check: Check) -> Box<dyn PendingBehaviorService> {
    Box::new(PendingDevice {
        reply: Reply::Ready(Some(json(value))),
        check,
    })
}

fn with_handle(check: Check, handle: Arc<Handle>) -> Check {
    Arc::new(move || {
        check()?;
        handle.check()
    })
}

fn fault(code: DiagnosticCode, message: &'static str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}

fn json(value: impl Serialize) -> Vec<u8> {
    serde_json::to_vec(&value).expect("serializable device response")
}

fn wire(error: Box<Diagnostic>) -> Vec<u8> {
    json(error.as_ref())
}

fn no_access() -> Box<Diagnostic> {
    fault(
        DiagnosticCode::PermissionDenied,
        "device scope or mode is not approved for this call",
    )
}

fn stale_handle() -> Box<Diagnostic> {
    fault(
        DiagnosticCode::StaleTarget,
        "device handle is closed or belongs to another call",
    )
}

fn packet_limit() -> Box<Diagnostic> {
    fault(
        DiagnosticCode::InvalidPayload,
        "device packet must be at most 4096 bytes",
    )
}
