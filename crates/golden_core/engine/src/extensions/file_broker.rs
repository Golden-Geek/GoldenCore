use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use golden_io::{
    WorkerTask,
    scoped_file::{ScopedDirectory, WriteTarget},
};
use golden_script::{BehaviorServiceReply, PendingBehaviorService};
use serde::{Deserialize, Serialize};

use super::{
    ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, LocalId, PackageSelection,
    guest::{QuotaPermit, RequestQuota},
};

const MAX_MOUNTS: usize = 512;
const MAX_SCOPES: usize = 16;
const MAX_FILES: usize = 4;
const MAX_CHUNK: usize = 4096;
const MAX_DRAFT: usize = 256 * 1024;
const MAX_REQUEST: usize = MAX_CHUNK * 4 + 512;
const MAX_PENDING: usize = 32;

/// Local access mode approved for one package's file scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileRootAccess {
    /// Read regular files in the selected directory.
    Read,
    /// Publish complete files with an atomic replacement.
    Write,
    /// Read and publish files in the selected directory.
    ReadWrite,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Read,
    Write,
}

impl FileRootAccess {
    fn allows(self, mode: Mode) -> bool {
        matches!(
            (self, mode),
            (Self::ReadWrite, _) | (Self::Read, Mode::Read) | (Self::Write, Mode::Write)
        )
    }
}

struct BoundRoot {
    directory: ScopedDirectory,
    access: FileRootAccess,
    live: AtomicBool,
}

impl BoundRoot {
    fn check(&self) -> ContractResult<()> {
        if self.live.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(error(
                DiagnosticCode::StaleTarget,
                "the selected file root has been withdrawn",
            ))
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;
type Check = Arc<dyn Fn() -> ContractResult<()> + Send + Sync>;

#[derive(Default)]
struct BrokerState {
    closed: bool,
    mounts: BTreeMap<(PackageSelection, LocalId), Arc<BoundRoot>>,
    worker: Option<WorkerTask<Job>>,
}

pub(crate) struct FileBroker {
    state: Mutex<BrokerState>,
    work: Arc<RequestQuota>,
    handles: Arc<RequestQuota>,
}

impl Default for FileBroker {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            work: Arc::new(RequestQuota::new(MAX_PENDING, 2 * 1024 * 1024)),
            handles: Arc::new(RequestQuota::new(32, 8 * 1024 * 1024)),
        }
    }
}

impl FileBroker {
    pub(crate) fn bind(
        &self,
        selection: PackageSelection,
        scope: LocalId,
        directory: &Path,
        access: FileRootAccess,
    ) -> ContractResult<()> {
        let directory = ScopedDirectory::select(directory).map_err(file_error)?;
        let mut state = self.state.lock().expect("file broker state poisoned");
        let key = (selection, scope);
        if state.closed {
            return Err(error(DiagnosticCode::Unavailable, "file broker is stopping"));
        }
        if state.mounts.len() >= MAX_MOUNTS && !state.mounts.contains_key(&key) {
            return Err(error(DiagnosticCode::Busy, "file root capacity is exhausted"));
        }
        if let Some(old) = state.mounts.insert(
            key,
            Arc::new(BoundRoot {
                directory,
                access,
                live: AtomicBool::new(true),
            }),
        ) {
            old.live.store(false, Ordering::Release);
        }
        Ok(())
    }

    pub(crate) fn unbind(&self, selection: &PackageSelection, scope: &LocalId) {
        let mut state = self.state.lock().expect("file broker state poisoned");
        if let Some(old) = state.mounts.remove(&(selection.clone(), scope.clone())) {
            old.live.store(false, Ordering::Release);
        }
    }

    pub(crate) fn shutdown(&self) {
        let mut state = self.state.lock().expect("file broker state poisoned");
        state.closed = true;
        for root in std::mem::take(&mut state.mounts).into_values() {
            root.live.store(false, Ordering::Release);
        }
        state.worker.take();
    }

    pub(super) fn turn(
        self: &Arc<Self>,
        publisher: ExtensionLease,
        scopes: &BTreeSet<LocalId>,
        writable: bool,
    ) -> ContractResult<Arc<FileTurn>> {
        let state = self.state.lock().expect("file broker state poisoned");
        if scopes.len() > MAX_SCOPES {
            return Err(error(DiagnosticCode::Rejected, "too many file scopes for one call"));
        }
        let selection = &publisher.identity().selection;
        let roots = scopes
            .iter()
            .map(|scope| {
                let root = state
                    .mounts
                    .get(&(selection.clone(), scope.clone()))
                    .ok_or_else(|| error(DiagnosticCode::Unavailable, "file scope has no selected local root"))?;
                Ok((scope.clone(), root.clone()))
            })
            .collect::<ContractResult<_>>()?;
        Ok(Arc::new(FileTurn {
            broker: self.clone(),
            publisher,
            roots,
            writable,
            live: AtomicBool::new(true),
            files: Mutex::default(),
        }))
    }

    fn submit(&self, work: Job) -> ContractResult<()> {
        let mut state = self.state.lock().expect("file broker state poisoned");
        if state.closed {
            return Err(error(DiagnosticCode::Unavailable, "file broker is stopping"));
        }
        if state.worker.is_none() {
            state.worker = Some(
                WorkerTask::<Job>::spawn_with_capacity("golden-extension-files", MAX_PENDING, |queue| {
                    for work in queue {
                        work();
                    }
                })
                .map_err(file_error)?,
            );
        }
        state
            .worker
            .as_ref()
            .expect("file worker started")
            .send(work)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => self::error(DiagnosticCode::Busy, "file work queue is full"),
                mpsc::TrySendError::Disconnected(_) => {
                    self::error(DiagnosticCode::Unavailable, "file worker disconnected")
                }
            })
    }
}

pub(super) struct FileTurn {
    broker: Arc<FileBroker>,
    publisher: ExtensionLease,
    roots: BTreeMap<LocalId, Arc<BoundRoot>>,
    writable: bool,
    live: AtomicBool,
    files: Mutex<BTreeMap<uuid::Uuid, Resource>>,
}

struct Resource {
    root: Arc<BoundRoot>,
    file: OpenFile,
    _permits: [QuotaPermit; 2],
}

enum OpenFile {
    Reader(File),
    Writer(WriteTarget, Vec<u8>),
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Operation {
    Open { scope: LocalId, path: String, mode: Mode },
    Read { id: uuid::Uuid, length: usize },
    Write { id: uuid::Uuid, bytes: Vec<u8> },
    Close { id: uuid::Uuid },
    Discard { id: uuid::Uuid },
}

impl FileTurn {
    pub(super) fn end(&self) {
        self.live.store(false, Ordering::Release);
    }

    pub(super) fn start(
        self: &Arc<Self>,
        input: Vec<u8>,
        check: Check,
    ) -> ContractResult<Box<dyn PendingBehaviorService>> {
        self.check(&check)?;
        if input.len() > MAX_REQUEST {
            return Err(error(
                DiagnosticCode::InvalidPayload,
                "file request exceeds its wire limit",
            ));
        }
        let weight = input.len() + MAX_REQUEST;
        let permits = [
            self.broker.work.reserve(weight)?,
            self.publisher.reserve_request(weight)?,
        ];
        let operation: Operation = serde_json::from_slice(&input)
            .map_err(|_| error(DiagnosticCode::InvalidPayload, "invalid file request"))?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let turn = self.clone();
        let authority = check.clone();
        let abandoned = Arc::new(AtomicBool::new(false));
        let cancellation = abandoned.clone();
        self.broker.submit(Box::new(move || {
            let guard = || {
                if cancellation.load(Ordering::Acquire) {
                    return Err(error(DiagnosticCode::Cancelled, "file request was abandoned"));
                }
                turn.check(&authority)
            };
            let result = guard().and_then(|()| turn.execute(operation, &guard));
            let _ = sender.try_send((result, permits));
        }))?;
        Ok(Box::new(Pending {
            turn: self.clone(),
            receiver,
            check,
            abandoned,
            reply: None,
        }))
    }

    fn check(&self, check: &Check) -> ContractResult<()> {
        check()?;
        self.publisher.check()?;
        if !self.live.load(Ordering::Acquire) {
            return Err(error(DiagnosticCode::Cancelled, "file call has finished"));
        }
        Ok(())
    }

    fn execute(&self, operation: Operation, guard: &impl Fn() -> ContractResult<()>) -> ContractResult<Reply> {
        let mut files = self.files.lock().expect("file handles poisoned");
        if let Operation::Open { scope, path, mode } = operation {
            let root = self
                .roots
                .get(&scope)
                .filter(|root| root.access.allows(mode) && (self.writable || matches!(mode, Mode::Read)))
                .ok_or_else(|| {
                    error(
                        DiagnosticCode::PermissionDenied,
                        "file scope or access mode is not approved for this call",
                    )
                })?;
            guard()?;
            root.check()?;
            if files.len() == MAX_FILES {
                return Err(error(DiagnosticCode::Busy, "too many open files in this call"));
            }
            let weight = if matches!(mode, Mode::Write) { MAX_DRAFT } else { 0 };
            let permits = [
                self.broker.handles.reserve(weight)?,
                self.publisher.reserve_request(weight)?,
            ];
            let file = match mode {
                Mode::Read => OpenFile::Reader(root.directory.open_read(&path).map_err(file_error)?),
                Mode::Write => OpenFile::Writer(
                    root.directory.write_target(&path).map_err(file_error)?,
                    Vec::with_capacity(MAX_DRAFT),
                ),
            };
            guard()?;
            root.check()?;
            let id = uuid::Uuid::new_v4();
            if files.contains_key(&id) {
                return Err(error(DiagnosticCode::Busy, "file handle identifier collision"));
            }
            files.insert(
                id,
                Resource {
                    root: root.clone(),
                    file,
                    _permits: permits,
                },
            );
            return reply(id, root.clone());
        }
        let id = match operation {
            Operation::Read { id, .. }
            | Operation::Write { id, .. }
            | Operation::Close { id }
            | Operation::Discard { id } => id,
            Operation::Open { .. } => unreachable!(),
        };
        let resource = files.get_mut(&id).ok_or_else(|| {
            error(
                DiagnosticCode::StaleTarget,
                "file handle is closed or belongs to another call",
            )
        })?;
        let root = resource.root.clone();
        let live = || {
            guard()?;
            root.check()
        };
        match operation {
            Operation::Read { length, .. } => {
                live()?;
                if !(1..=MAX_CHUNK).contains(&length) {
                    return Err(chunk_error());
                }
                let OpenFile::Reader(reader) = &mut resource.file else {
                    return Err(access_error());
                };
                let mut bytes = vec![0; length];
                let count = reader.read(&mut bytes).map_err(file_error)?;
                bytes.truncate(count);
                live()?;
                reply(bytes, root)
            }
            Operation::Write { bytes, .. } => {
                live()?;
                if bytes.len() > MAX_CHUNK {
                    return Err(chunk_error());
                }
                let OpenFile::Writer(_, draft) = &mut resource.file else {
                    return Err(access_error());
                };
                if bytes.len() > MAX_DRAFT - draft.len() {
                    return Err(error(DiagnosticCode::Rejected, "file draft exceeds its byte limit"));
                }
                draft.extend_from_slice(&bytes);
                reply((), root)
            }
            Operation::Close { .. } => {
                let resource = files.remove(&id).expect("validated file handle");
                if let OpenFile::Writer(target, bytes) = &resource.file {
                    live()?;
                    let mut refused = None;
                    let saved = target.replace(bytes, || {
                        if let Err(fault) = live() {
                            refused = Some(fault);
                            return Err(io::Error::from(io::ErrorKind::Interrupted));
                        }
                        Ok(())
                    });
                    if let Some(fault) = refused {
                        return Err(fault);
                    }
                    saved.map_err(file_error)?;
                }
                reply((), root)
            }
            Operation::Discard { .. } => {
                files.remove(&id);
                reply((), root)
            }
            Operation::Open { .. } => unreachable!(),
        }
    }
}

struct Reply {
    bytes: Vec<u8>,
    root: Arc<BoundRoot>,
}
type ReservedReply = (ContractResult<Reply>, [QuotaPermit; 2]);

struct Pending {
    turn: Arc<FileTurn>,
    receiver: mpsc::Receiver<ReservedReply>,
    check: Check,
    abandoned: Arc<AtomicBool>,
    reply: Option<(Arc<BoundRoot>, [QuotaPermit; 2])>,
}

impl PendingBehaviorService for Pending {
    fn receive(&mut self, timeout: Duration) -> Option<BehaviorServiceReply> {
        let (result, permits) = match self.receiver.recv_timeout(timeout) {
            Ok(reply) => reply,
            Err(mpsc::RecvTimeoutError::Timeout) => return None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Some(Err(wire(error(
                    DiagnosticCode::Unavailable,
                    "file reply was disconnected",
                ))));
            }
        };
        Some(
            result
                .map(|reply| {
                    self.reply = Some((reply.root, permits));
                    reply.bytes
                })
                .map_err(wire),
        )
    }

    fn validate_reply(&self) -> Result<(), Vec<u8>> {
        self.turn.check(&self.check).map_err(wire)?;
        self.reply.as_ref().expect("checked file reply").0.check().map_err(wire)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::Release);
    }
}

fn reply(value: impl Serialize, root: Arc<BoundRoot>) -> ContractResult<Reply> {
    Ok(Reply {
        bytes: serde_json::to_vec(&value).expect("serializable file response"),
        root,
    })
}

fn wire(fault: Box<Diagnostic>) -> Vec<u8> {
    serde_json::to_vec(fault.as_ref()).expect("serializable file diagnostic")
}

fn file_error(fault: io::Error) -> Box<Diagnostic> {
    match fault.kind() {
        io::ErrorKind::PermissionDenied => error(DiagnosticCode::PermissionDenied, "file operation was denied"),
        io::ErrorKind::InvalidInput => error(DiagnosticCode::Rejected, "file path or target is invalid"),
        io::ErrorKind::NotFound => error(DiagnosticCode::Unavailable, "file or directory does not exist"),
        _ => error(DiagnosticCode::Unavailable, "file operation could not complete"),
    }
}

fn chunk_error() -> Box<Diagnostic> {
    error(DiagnosticCode::InvalidPayload, "file chunk exceeds its limit")
}
fn access_error() -> Box<Diagnostic> {
    error(DiagnosticCode::PermissionDenied, "file was opened in another mode")
}
fn error(code: DiagnosticCode, message: &'static str) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message))
}
