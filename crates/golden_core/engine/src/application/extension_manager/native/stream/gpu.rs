use std::{
    collections::{BTreeSet, VecDeque},
    os::windows::io::OwnedHandle,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use golden_video::{
    AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor,
    native::{
        D3d11Control, GpuFrameBudget, GpuFrameStream, SharedTextureError, SharedTextureReader, SharedTextureTarget,
    },
};

use super::{RequestBacking, StreamTraffic, issue};
use crate::extensions::{
    ContractResult, Diagnostic, DiagnosticCode, ExtensionLease, LocalId,
    native_helper::{
        NATIVE_D3D11_STREAM_FORMAT, NativeD3d11Stream, NativeStreamFrame, NativeStreamLayout, NativeStreamOverflow,
    },
};

const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(in super::super) struct Backends(Mutex<Option<Arc<Backend>>>);

struct Backend {
    renderer: D3d11Control,
    budget: GpuFrameBudget,
    active: AtomicBool,
}

impl Backends {
    pub(in super::super) fn set(&self, backend: Option<(D3d11Control, GpuFrameBudget)>) {
        let mut current = self.0.lock().expect("native GPU backend lock poisoned");
        if let Some(old) = current.take() {
            old.active.store(false, Ordering::Release);
        }
        *current = backend.map(|(renderer, budget)| {
            Arc::new(Backend {
                renderer,
                budget,
                active: AtomicBool::new(true),
            })
        });
    }

    fn capture(&self) -> Option<(Arc<Backend>, SharedTextureTarget)> {
        let current = self.0.lock().expect("native GPU backend lock poisoned");
        let backend = current.as_ref()?;
        Some((backend.clone(), backend.renderer.shared_texture_target()?))
    }
}

pub(in super::super) struct GpuTraffic {
    scopes: BTreeSet<LocalId>,
    backends: Arc<Backends>,
    negotiated: AtomicBool,
}

impl GpuTraffic {
    pub(in super::super) fn new(scopes: BTreeSet<LocalId>, backends: Arc<Backends>) -> Self {
        Self {
            scopes,
            backends,
            negotiated: AtomicBool::new(false),
        }
    }

    pub(in super::super) fn can_offer(&self) -> bool {
        !self.scopes.is_empty() && self.backends.capture().is_some()
    }

    pub(in super::super) fn set_negotiated(&self, negotiated: bool) {
        self.negotiated.store(negotiated, Ordering::Release);
    }
}

/// A guarded D3D11 source from an approved, published native helper.
/// Keep the subscription while the render plan uses it. Dropping it withdraws the image and closes the stream.
pub struct NativeD3d11Subscription {
    request: GpuRequest,
}

impl NativeD3d11Subscription {
    /// Returns the renderer-facing source after the helper has imported and accepted its slots.
    pub fn try_stream(&self) -> ContractResult<Option<GpuFrameStream>> {
        self.request.lease.check()?;
        let stream = self
            .request
            .mailbox
            .stream
            .lock()
            .expect("native GPU mailbox poisoned")
            .clone()?;
        if !self.request.is_live() {
            return Err(issue(
                DiagnosticCode::Unavailable,
                "native D3D11 renderer lifetime ended",
            ));
        }
        Ok(stream)
    }
}

impl Drop for NativeD3d11Subscription {
    fn drop(&mut self) {
        self.request.close();
    }
}

struct Mailbox {
    closed: AtomicBool,
    stream: Mutex<ContractResult<Option<GpuFrameStream>>>,
}

#[derive(Clone)]
pub(super) struct GpuRequest {
    lease: ExtensionLease,
    backend: Arc<Backend>,
    target: SharedTextureTarget,
    descriptor: TextureDescriptor,
    slots: u8,
    mailbox: Arc<Mailbox>,
}

impl StreamTraffic {
    pub(in super::super) fn subscribe_d3d11(
        &self,
        lease: &ExtensionLease,
        scope: &LocalId,
        extent: Extent2D,
        slots: u8,
    ) -> ContractResult<NativeD3d11Subscription> {
        lease.check()?;
        if !self.gpu.scopes.contains(scope) {
            return Err(issue(
                DiagnosticCode::PermissionDenied,
                "native D3D11 scope requires GPU, shared stream and external handle grants",
            ));
        }
        if !self.gpu.negotiated.load(Ordering::Acquire) {
            return Err(issue(
                DiagnosticCode::Unavailable,
                "helper did not negotiate D3D11 sharing",
            ));
        }
        let (backend, target) = self
            .gpu
            .backends
            .capture()
            .ok_or_else(|| issue(DiagnosticCode::Unavailable, "no live D3D11 renderer is bound"))?;
        let descriptor = TextureDescriptor {
            extent,
            format: PixelFormat::Bgra8Unorm,
            color_encoding: ColorEncoding::Srgb,
            alpha_mode: AlphaMode::Straight,
        };
        let bytes = SharedTextureReader::required_storage_bytes(descriptor, usize::from(slots)).map_err(video_error)?;
        let slot_bytes = descriptor
            .byte_len()
            .ok()
            .and_then(|bytes| u32::try_from(bytes).ok())
            .ok_or_else(|| issue(DiagnosticCode::Rejected, "native D3D11 image size is out of bounds"))?;
        let layout = NativeStreamLayout {
            format: NATIVE_D3D11_STREAM_FORMAT.parse().expect("validated D3D11 format"),
            slots,
            slot_bytes,
            overflow: NativeStreamOverflow::DropNewest,
        };
        let request = GpuRequest {
            lease: lease.clone(),
            backend,
            target,
            descriptor,
            slots,
            mailbox: Arc::new(Mailbox {
                closed: AtomicBool::new(false),
                stream: Mutex::new(Ok(None)),
            }),
        };
        self.enqueue(scope, layout, RequestBacking::Gpu(request.clone()), bytes as usize)?;
        let subscription = NativeD3d11Subscription { request };
        lease.check()?;
        Ok(subscription)
    }
}

impl GpuRequest {
    pub(super) fn wire(&self) -> NativeD3d11Stream {
        let adapter = self.target.adapter();
        NativeD3d11Stream {
            adapter_low: adapter.low,
            adapter_high: adapter.high,
            width: self.descriptor.extent.width(),
            height: self.descriptor.extent.height(),
        }
    }

    pub(super) fn is_live(&self) -> bool {
        !self.mailbox.closed.load(Ordering::Acquire) && self.binding_live()
    }

    pub(super) fn binding_live(&self) -> bool {
        self.lease.is_live() && self.backend.active.load(Ordering::Acquire) && self.target.is_live()
    }

    pub(super) fn close(&self) {
        self.mailbox.closed.store(true, Ordering::Release);
        let mut stream = self.mailbox.stream.lock().expect("native GPU mailbox poisoned");
        if let Ok(stream) = &mut *stream {
            stream.take();
        }
    }

    pub(super) fn fail(&self, fault: Box<Diagnostic>) {
        self.mailbox.closed.store(true, Ordering::Release);
        *self.mailbox.stream.lock().expect("native GPU mailbox poisoned") = Err(fault);
    }

    pub(super) fn accepted(&self, stream: GpuFrameStream) {
        let mut published = self.mailbox.stream.lock().expect("native GPU mailbox poisoned");
        if self.is_live() {
            *published = Ok(Some(stream));
        }
    }

    fn render_view(&self, stream: GpuFrameStream) -> GpuFrameStream {
        let lease = self.lease.clone();
        let target = self.target.clone();
        let backend = Arc::downgrade(&self.backend);
        let mailbox = Arc::downgrade(&self.mailbox);
        stream.guarded_by(move || {
            lease.is_live()
                && target.is_live()
                && backend
                    .upgrade()
                    .is_some_and(|backend| backend.active.load(Ordering::Acquire))
                && mailbox
                    .upgrade()
                    .is_some_and(|mailbox| !mailbox.closed.load(Ordering::Acquire))
        })
    }
}

pub(super) struct GpuWorker {
    commands: Option<mpsc::SyncSender<FrameWork>>,
    messages: mpsc::Receiver<ContractResult<GpuEvent>>,
    thread: Option<JoinHandle<()>>,
    outstanding: VecDeque<(NativeStreamFrame, Instant)>,
}

struct FrameWork {
    frame: NativeStreamFrame,
    discard: bool,
    deadline: Instant,
}

pub(super) enum GpuEvent {
    Prepared(Prepared),
    Released(NativeStreamFrame),
}

pub(super) struct Prepared {
    pub(super) handles: Vec<OwnedHandle>,
    pub(super) stream: GpuFrameStream,
}

impl GpuWorker {
    pub(super) fn start(request: GpuRequest) -> ContractResult<Self> {
        let (commands, queue) = mpsc::sync_channel(usize::from(request.slots));
        let (report, messages) = mpsc::sync_channel(usize::from(request.slots) + 1);
        let thread = thread::Builder::new()
            .name("golden-native-d3d11".into())
            .spawn(move || {
                if let Err(fault) = run_gpu(&request, &queue, &report) {
                    let _ = report.try_send(Err(fault));
                }
            })
            .map_err(|error| {
                issue(
                    DiagnosticCode::Unavailable,
                    format!("native D3D11 worker failed to start: {error}"),
                )
            })?;
        Ok(Self {
            commands: Some(commands),
            messages,
            thread: Some(thread),
            outstanding: VecDeque::new(),
        })
    }

    pub(super) fn receive(&mut self) -> ContractResult<Option<GpuEvent>> {
        match self.messages.try_recv() {
            Ok(Ok(GpuEvent::Released(frame))) => {
                if self
                    .outstanding
                    .pop_front()
                    .is_none_or(|(expected, _)| frame != expected)
                {
                    return Err(issue(DiagnosticCode::Rejected, "unexpected native D3D11 frame release"));
                }
                Ok(Some(GpuEvent::Released(frame)))
            }
            Ok(message) => message.map(Some),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(issue(DiagnosticCode::Unavailable, "native D3D11 worker disconnected"))
            }
            Err(mpsc::TryRecvError::Empty)
                if self
                    .outstanding
                    .front()
                    .is_some_and(|(_, deadline)| Instant::now() >= *deadline) =>
            {
                Err(issue(DiagnosticCode::Unavailable, "native D3D11 frame handoff expired"))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
        }
    }

    pub(super) fn ready(&mut self, frame: NativeStreamFrame, discard: bool) -> ContractResult<()> {
        let deadline = Instant::now() + FRAME_TIMEOUT;
        self.commands
            .as_ref()
            .expect("live D3D11 worker")
            .try_send(FrameWork {
                frame,
                discard,
                deadline,
            })
            .map_err(|_| issue(DiagnosticCode::Unavailable, "native D3D11 frame queue is unavailable"))?;
        self.outstanding.push_back((frame, deadline));
        Ok(())
    }
}

impl Drop for GpuWorker {
    fn drop(&mut self) {
        self.commands.take();
        if let Some(thread) = self.thread.take() {
            // The control owner drops an offered worker only after detach or tree retirement.
            // A GPU copy still completing retains its resources and the owner's budget.
            let _ = thread.join();
        }
    }
}

fn run_gpu(
    request: &GpuRequest,
    queue: &mpsc::Receiver<FrameWork>,
    report: &mpsc::SyncSender<ContractResult<GpuEvent>>,
) -> ContractResult<()> {
    if !request.is_live() {
        return Err(issue(
            DiagnosticCode::Unavailable,
            "native D3D11 renderer lifetime ended",
        ));
    }
    let mut reader = SharedTextureReader::new(
        request.target.adapter(),
        request.descriptor,
        usize::from(request.slots),
        &request.backend.budget,
    )
    .map_err(video_error)?;
    let handles = reader.duplicate_handles().map_err(|error| {
        issue(
            DiagnosticCode::Unavailable,
            format!("could not duplicate native D3D11 handles: {error}"),
        )
    })?;
    let stream = request.render_view(reader.stream());
    if report
        .try_send(Ok(GpuEvent::Prepared(Prepared { handles, stream })))
        .is_err()
    {
        return Ok(());
    }
    if let Err(fault) = drive_gpu(request, queue, report, &mut reader) {
        let _ = report.try_send(Err(fault));
        // The helper may still hold imported textures. Keep the reader and its
        // device budget until the control owner confirms detach or tree retirement.
        for _ in queue {}
    }
    Ok(())
}

fn drive_gpu(
    request: &GpuRequest,
    queue: &mpsc::Receiver<FrameWork>,
    report: &mpsc::SyncSender<ContractResult<GpuEvent>>,
    reader: &mut SharedTextureReader,
) -> ContractResult<()> {
    for work in queue {
        let slot = work.frame.slot;
        loop {
            if Instant::now() >= work.deadline {
                return Err(issue(DiagnosticCode::Unavailable, "native D3D11 keyed handoff expired"));
            }
            if (!work.discard && request.is_live() && reader.copy_frame(slot).map_err(video_error)?)
                || reader.discard_frame(slot).map_err(video_error)?
            {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        if report.try_send(Ok(GpuEvent::Released(work.frame))).is_err() {
            break;
        }
    }
    Ok(())
}

fn video_error(error: SharedTextureError) -> Box<Diagnostic> {
    let code = match error {
        SharedTextureError::Capacity => DiagnosticCode::Busy,
        SharedTextureError::Layout | SharedTextureError::Adapter => DiagnosticCode::Rejected,
        _ => DiagnosticCode::Unavailable,
    };
    issue(code, format!("native D3D11 resource failed: {error}"))
}
