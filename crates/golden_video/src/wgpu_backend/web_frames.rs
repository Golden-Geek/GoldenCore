use std::cell::Cell;
use std::sync::{Arc, Mutex};

use golden_io::WorkerNotifier;

use crate::Extent2D;
use crate::runtime::DeviceGeneration;
use crate::web::frame_stream::{FrameSample, ReadLease};

#[cfg(target_os = "linux")]
pub(super) use crate::web::dma_buf::FrameStream;
#[cfg(target_os = "linux")]
use crate::web::dma_buf::Image;
#[cfg(target_os = "macos")]
use crate::web::io_surface::Frame as Image;
#[cfg(target_os = "macos")]
pub(super) use crate::web::io_surface::FrameStream;

#[cfg(target_os = "linux")]
use super::dma_buf::{self as platform, NativeFrame};
#[cfg(target_os = "macos")]
use super::io_surface::{self as platform, NativeFrame};
use super::pipeline::{self, Pipelines};

/// GPU import capability and the active adapter's device lifetime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceStatus<T> {
    /// The GPU worker is opening or recovering its device.
    #[default]
    Starting,
    /// The selected GPU cannot import the helper's frames.
    Unavailable,
    /// The helper can allocate frames for this particular renderer.
    Ready(T),
}

/// Shared GPU binding for the renderer and its browser helper owner.
#[derive(Clone)]
pub struct DeviceBinding<T> {
    status: Arc<Mutex<DeviceStatus<T>>>,
    notify: Option<WorkerNotifier>,
}

impl<T: Copy + PartialEq> DeviceBinding<T> {
    /// Create a status handle and optionally wake the owner on a capability or device change.
    pub fn new(notify: Option<WorkerNotifier>) -> Self {
        Self {
            status: Arc::new(Mutex::new(DeviceStatus::Starting)),
            notify,
        }
    }

    /// Read the current GPU binding.
    pub fn status(&self) -> DeviceStatus<T> {
        *self.status.lock().unwrap()
    }

    pub(super) fn update(&self, status: DeviceStatus<T>) {
        let mut current = self.status.lock().unwrap();
        if *current == status {
            return;
        }
        *current = status;
        drop(current);
        if let Some(notify) = &self.notify {
            notify.notify();
        }
    }
}

impl<T: Copy + PartialEq> Default for DeviceBinding<T> {
    fn default() -> Self {
        Self::new(None)
    }
}

pub(super) struct Stream {
    source: FrameStream,
    linear: wgpu::TextureView,
    submitted: Cell<Option<u64>>,
    rejected: Cell<bool>,
}

pub(super) struct Update {
    sequence: u64,
    pub imported: Option<Imported>,
}

pub(super) struct Imported {
    pub native: NativeFrame,
    _lease: ReadLease<Image>,
}

impl Stream {
    pub fn new(gpu: &wgpu::Device, source: FrameStream) -> Self {
        let linear = pipeline::texture(
            gpu,
            source.descriptor().extent,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        )
        .create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            source,
            linear,
            submitted: Cell::new(None),
            rejected: Cell::new(false),
        }
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.linear
    }

    pub fn prepare(
        &self,
        gpu: &wgpu::Device,
        pipelines: &Pipelines,
        generation: Option<DeviceGeneration>,
    ) -> Option<Update> {
        let sample = self
            .source
            .sample()
            .filter(|sample| Some(sample.sequence) != self.submitted.get())?;
        let FrameSample { sequence, .. } = sample;
        let imported = if generation == Some(self.source.generation()) {
            sample.try_read().ok()?.and_then(|lease| {
                let imported = platform::import(gpu, pipelines, lease.image());
                let rejected = self.rejected.replace(imported.is_err());
                if let Err(error) = &imported
                    && !rejected
                {
                    eprintln!("[golden-video] Browser frame rejected: {error}");
                }
                imported.ok().map(|native| Imported { native, _lease: lease })
            })
        } else {
            None
        };
        Some(Update { sequence, imported })
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, pipelines: &Pipelines, update: &Update) {
        if let Some(imported) = &update.imported {
            pipeline::sample(encoder, &self.linear, &pipelines.web_opaque, &imported.native.source);
        } else {
            pipeline::clear(encoder, &self.linear, wgpu::Color::TRANSPARENT);
        }
    }

    pub fn submitted(&self, update: &Update) {
        self.submitted.set(Some(update.sequence));
    }
}

pub(super) fn resource_bytes(extent: Extent2D, max_in_flight: u64) -> u64 {
    // Persistent linear compositing texture plus the imported 32-bit surfaces in flight.
    u64::from(extent.width()) * u64::from(extent.height()) * (8 + max_in_flight * 4)
}
