//! Portable GPU execution of Golden Video's compiled render plans.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use golden_io::WorkerNotifier;
use golden_time::TimeSnapshot;

use crate::compute::{InstanceCache, portable::PortableCompute};
use crate::plan::{CompiledPlan, ExternalSource, LayerSource, Pattern, PlanOutput, RenderOperation};
use crate::readback::{PlanReadback, ReadbackSink};
use crate::runtime::backend::{Backend, BackendError};
use crate::runtime::{CompletionToken, DeviceGeneration, GenerationInfo, PlanIdentity, RuntimeStartError};
use crate::{AlphaMode, ColorEncoding, Extent2D, OutputId, PixelFormat, TextureDescriptor};
#[cfg(feature = "extensions")]
pub(crate) use pipeline::clear as clear_rgba;

mod canvas;
mod capture;
#[cfg(all(target_os = "linux", feature = "web-linux-import"))]
mod dma_buf;
mod image;
#[cfg(all(target_os = "macos", feature = "web-macos-import"))]
mod io_surface;
mod output_windows;
mod pipeline;
mod procedure;
mod stream;
#[cfg(test)]
mod tests;
#[cfg(any(
    all(target_os = "linux", feature = "web-linux-import"),
    all(target_os = "macos", feature = "web-macos-import")
))]
mod web_frames;

use canvas::CanvasUpload;
use capture::Capture;
#[cfg(all(target_os = "linux", feature = "web-linux-import"))]
pub use dma_buf::{DmaBufAdapter, DmaBufDevice, DmaBufStatus};
use image::{ImageTexture, Upload};
#[cfg(all(target_os = "macos", feature = "web-macos-import"))]
pub use io_surface::{IoSurfaceAdapter, IoSurfaceDevice, IoSurfaceStatus};
use output_windows::WindowDraw;
pub use output_windows::WindowOutputs;
use pipeline::{CompositeDraw, Draw, LayerDraw, Pipelines};
use stream::Stream;

/// An output sent to a bounded CPU preview consumer.
pub struct ReadbackOutput {
    /// Output identity used by the logical render plan.
    pub id: OutputId,
    /// Fixed capture extent before the consumer's final aspect fit.
    pub extent: Extent2D,
    /// Nonblocking handoff of completed frames.
    pub frames: ReadbackSink,
}

/// App-neutral configuration for the portable renderer.
#[derive(Default)]
pub struct WgpuConfig {
    /// Available bindings. Allocations are made only for outputs demanded by the active plan.
    pub outputs: Vec<ReadbackOutput>,
    /// Optional independent native output windows registered by the desktop host.
    pub windows: Option<WindowOutputs>,
    /// Optional status handle for Linux DMA-BUF producer coordination.
    #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
    pub dma_buf: Option<DmaBufDevice>,
    /// Optional status handle for macOS IOSurface producer coordination.
    #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
    pub io_surface: Option<IoSurfaceDevice>,
}

impl WgpuConfig {
    pub(crate) fn validate(&self, plan_readbacks: &[PlanReadback]) -> Result<(), RuntimeStartError> {
        let mut ids = HashSet::new();
        if self.outputs.len().saturating_add(plan_readbacks.len()) > 32
            || self
                .outputs
                .iter()
                .map(|output| output.id)
                .chain(plan_readbacks.iter().map(|output| output.id))
                .any(|id| !ids.insert(id))
        {
            return Err(RuntimeStartError::InvalidConfig(
                "invalid wgpu readback output bindings",
            ));
        }
        Ok(())
    }
}

pub(crate) struct WgpuBackend {
    raster_origin: golden_time::MonotonicTime,
    outputs: HashMap<OutputId, ReadbackOutput>,
    plan_readbacks: HashMap<OutputId, ReadbackSink>,
    windows: Option<WindowOutputs>,
    device_generation: DeviceGeneration,
    device: Option<Device>,
    notify: WorkerNotifier,
    max_in_flight: NonZeroUsize,
    #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
    dma_buf: Option<DmaBufDevice>,
    #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
    io_surface: Option<IoSurfaceDevice>,
}

struct Device {
    adapter: wgpu::Adapter,
    gpu: wgpu::Device,
    queue: wgpu::Queue,
    pipelines: Pipelines,
    procedures: procedure::Cache,
    computes: InstanceCache<RefCell<PortableCompute>>,
    completed: Arc<AtomicU64>,
    lost: Arc<AtomicBool>,
    #[cfg(any(
        all(target_os = "linux", feature = "web-linux-import"),
        all(target_os = "macos", feature = "web-macos-import")
    ))]
    browser_generation: Option<DeviceGeneration>,
}

pub(crate) struct Resources {
    plan: PlanIdentity,
    uploads: RefCell<Vec<Upload>>,
    canvas_uploads: RefCell<Vec<CanvasUpload>>,
    streams: Vec<Stream>,
    #[cfg(any(
        all(target_os = "linux", feature = "web-linux-import"),
        all(target_os = "macos", feature = "web-macos-import")
    ))]
    browser_streams: Vec<web_frames::Stream>,
    draws: Vec<Draw>,
    outputs: Vec<Capture>,
    windows: Vec<WindowDraw>,
}

impl WgpuBackend {
    pub(crate) fn new(
        config: WgpuConfig,
        plan_readbacks: Vec<PlanReadback>,
        device_generation: DeviceGeneration,
        notify: WorkerNotifier,
        max_in_flight: NonZeroUsize,
    ) -> Self {
        Self {
            outputs: config.outputs.into_iter().map(|output| (output.id, output)).collect(),
            plan_readbacks: plan_readbacks
                .into_iter()
                .map(|output| (output.id, output.frames))
                .collect(),
            windows: config.windows,
            raster_origin: golden_time::MonotonicTime::default(),
            device_generation,
            device: None,
            notify,
            max_in_flight,
            #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
            dma_buf: config.dma_buf,
            #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
            io_surface: config.io_surface,
        }
    }
}

fn readback_for<'a>(
    fixed: &'a HashMap<OutputId, ReadbackOutput>,
    variable: &'a HashMap<OutputId, ReadbackSink>,
    plan: &CompiledPlan,
    output: &PlanOutput,
) -> Result<Option<(Extent2D, &'a ReadbackSink)>, BackendError> {
    if let Some(binding) = fixed.get(&output.id) {
        return Ok(Some((binding.extent, &binding.frames)));
    }
    let Some(sink) = variable.get(&output.id) else {
        return Ok(None);
    };
    let extent = plan
        .passes()
        .iter()
        .find(|pass| pass.output == output.source)
        .map(|pass| pass.descriptor.extent)
        .or_else(|| {
            plan.external_textures()
                .iter()
                .find(|texture| texture.id == output.source)
                .map(|texture| texture.descriptor.extent)
        })
        .ok_or(BackendError::UnsupportedPlan)?;
    Ok(Some((extent, sink)))
}

impl Backend for WgpuBackend {
    type Resources = Resources;

    fn reset_output_cadence(&mut self, origin: TimeSnapshot) {
        self.raster_origin = origin.monotonic();
    }

    fn base_resource_bytes(&self) -> Result<u64, BackendError> {
        Ok(canvas::PACKET_BYTES + 4)
    }

    fn initialize(&mut self) -> Result<(), BackendError> {
        let instance = self
            .windows
            .as_ref()
            .map_or_else(wgpu::Instance::default, WindowOutputs::instance);
        let mut adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|error| {
            eprintln!("[golden-video] wgpu adapter: {error}");
            BackendError::UnsupportedInitialization
        })?;
        if cfg!(all(target_os = "linux", target_arch = "arm")) {
            let info = adapter.get_info();
            // Mesa software Vulkan can abort during ordinary draws on 32-bit ARM.
            if info.backend == wgpu::Backend::Vulkan
                && info.device_type == wgpu::DeviceType::Cpu
                && info.driver == "llvmpipe"
                && let Some(gl) = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::GL))
                    .into_iter()
                    .find(|gl| self.windows.as_ref().is_none_or(|windows| windows.supports_adapter(gl)))
            {
                eprintln!("[golden-video] using OpenGL in place of Mesa software Vulkan on 32-bit ARM");
                adapter = gl;
            }
        }
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("Golden Video"),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        };
        let request = || {
            pollster::block_on(adapter.request_device(&descriptor)).map_err(|error| {
                eprintln!("[golden-video] wgpu device: {error}");
                BackendError::UnsupportedInitialization
            })
        };
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        let (gpu, queue, render_node) = match self.dma_buf.as_ref().and_then(|_| dma_buf::open(&adapter, &descriptor)) {
            Some((gpu, queue, node)) => (gpu, queue, Some(node)),
            None => {
                let (gpu, queue) = request()?;
                (gpu, queue, None)
            }
        };
        #[cfg(not(all(target_os = "linux", feature = "web-linux-import")))]
        let (gpu, queue) = request()?;
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        let registry_id = self.io_surface.as_ref().and_then(|_| io_surface::registry_id(&gpu));
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        let browser_generation = registry_id.map(|_| self.device_generation);
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        let browser_generation = render_node.map(|_| self.device_generation);
        let lost = Arc::new(AtomicBool::new(false));
        let device_lost = lost.clone();
        let wake = self.notify.clone();
        gpu.set_device_lost_callback(move |_, _| {
            device_lost.store(true, Ordering::Release);
            wake.notify();
        });
        self.device = Some(Device {
            pipelines: Pipelines::new(&gpu),
            procedures: procedure::Cache::default(),
            computes: InstanceCache::default(),
            adapter,
            gpu,
            queue,
            completed: Arc::new(AtomicU64::new(0)),
            lost,
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux-import"),
                all(target_os = "macos", feature = "web-macos-import")
            ))]
            browser_generation,
        });
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        if let Some(status) = &self.dma_buf {
            status.update(render_node.map_or(DmaBufStatus::Unavailable, |render_node| {
                DmaBufStatus::Ready(DmaBufAdapter {
                    render_node,
                    generation: self.device_generation,
                })
            }));
        }
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        if let Some(status) = &self.io_surface {
            status.update(registry_id.map_or(IoSurfaceStatus::Unavailable, |registry_id| {
                IoSurfaceStatus::Ready(IoSurfaceAdapter {
                    registry_id,
                    generation: self.device_generation,
                })
            }));
        }
        Ok(())
    }

    fn quiesce(&mut self) {
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        if let Some(status) = &self.dma_buf {
            status.update(DmaBufStatus::Unavailable);
        }
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        if let Some(status) = &self.io_surface {
            status.update(IoSurfaceStatus::Unavailable);
        }
    }

    fn resource_bytes(&self, plan: &CompiledPlan) -> Result<u64, BackendError> {
        let device = self.device.as_ref().ok_or(BackendError::DeviceLost)?;
        let limits = device.gpu.limits();
        let mut bytes = 0_u64;
        let mut data_inputs = HashSet::new();
        for external in plan.external_textures() {
            let extent = external.descriptor.extent;
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux-import"),
                all(target_os = "macos", feature = "web-macos-import")
            ))]
            if browser_stream(external.source.as_ref()).is_some() {
                if !fits(extent, limits.max_texture_dimension_2d) {
                    return Err(BackendError::UnsupportedPlan);
                }
                bytes = bytes
                    .checked_add(web_frames::resource_bytes(extent, self.max_in_flight.get() as u64))
                    .ok_or(BackendError::ResourceSizeOverflow)?;
                continue;
            }
            let uploads_in_flight = match external.source {
                Some(ExternalSource::Image(_)) => 1,
                Some(ExternalSource::Frames(_)) => self.max_in_flight.get() as u64,
                _ => return Err(BackendError::UnsupportedPlan),
            };
            if !ImageTexture::accepts(external.descriptor)
                || !fits(extent, limits.max_texture_dimension_2d)
                || ImageTexture::staging_bytes(external.descriptor) > limits.max_buffer_size
            {
                return Err(BackendError::UnsupportedPlan);
            }
            if ImageTexture::is_data(external.descriptor) {
                let features = device.adapter.get_texture_format_features(ImageTexture::DATA_FORMAT);
                if !features.allowed_usages.contains(ImageTexture::DATA_USAGES) {
                    return Err(BackendError::UnsupportedPlan);
                }
                data_inputs.insert(external.id);
            }
            bytes = bytes
                .checked_add(ImageTexture::resource_bytes(external.descriptor, uploads_in_flight))
                .ok_or(BackendError::ResourceSizeOverflow)?;
        }
        let procedure_flags = wgpu::DownlevelFlags::COMPUTE_SHADERS
            | wgpu::DownlevelFlags::VERTEX_STORAGE
            | wgpu::DownlevelFlags::FRAGMENT_STORAGE;
        let mut procedure_uniforms = HashMap::new();
        let mut canvas_images = HashSet::new();
        for pass in plan.passes() {
            if !matches!(
                pass.operation,
                RenderOperation::Procedure(_) | RenderOperation::ProcedureRaster(_)
            ) && pass.operation.sources().any(|id| data_inputs.contains(&id))
            {
                return Err(BackendError::UnsupportedPlan);
            }
            for image in pass.operation.canvas_images() {
                if canvas_images.insert(Arc::as_ptr(image)) {
                    let descriptor = image.descriptor();
                    if !fits(descriptor.extent, limits.max_texture_dimension_2d)
                        || CanvasUpload::staging_bytes(descriptor) > limits.max_buffer_size
                    {
                        return Err(BackendError::UnsupportedPlan);
                    }
                    bytes = bytes
                        .checked_add(CanvasUpload::resource_bytes(descriptor))
                        .ok_or(BackendError::ResourceSizeOverflow)?;
                }
            }
            for mesh in pass.operation.warp_meshes() {
                if mesh.byte_len() > limits.max_buffer_size {
                    return Err(BackendError::UnsupportedPlan);
                }
                bytes = bytes
                    .checked_add(mesh.byte_len())
                    .ok_or(BackendError::ResourceSizeOverflow)?;
            }
            let format = texture_format(pass.descriptor).ok_or(BackendError::UnsupportedPlan)?;
            if !fits(pass.descriptor.extent, limits.max_texture_dimension_2d) {
                return Err(BackendError::UnsupportedPlan);
            }
            let target_bytes = pass
                .descriptor
                .byte_len()
                .map_err(|_| BackendError::ResourceSizeOverflow)?;
            let (layers, scratch) = match &pass.operation {
                RenderOperation::Compute(invocation) => {
                    if !device
                        .adapter
                        .get_downlevel_capabilities()
                        .flags
                        .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
                        || !PortableCompute::supports(&device.gpu, invocation)
                    {
                        return Err(BackendError::UnsupportedPlan);
                    }
                    bytes = bytes
                        .checked_add(invocation.texture_bytes())
                        .and_then(|bytes| bytes.checked_add(invocation.buffer_bytes()))
                        .ok_or(BackendError::ResourceSizeOverflow)?;
                    continue;
                }
                RenderOperation::Clear(_) | RenderOperation::Sample { .. } => (0, 0),
                RenderOperation::Procedure(invocation) => {
                    if invocation.wgsl().is_none_or(|code| {
                        code.textures.count_ones().max(code.raster_textures.count_ones())
                            > limits.max_sampled_textures_per_shader_stage
                    }) || !device
                        .adapter
                        .get_downlevel_capabilities()
                        .flags
                        .contains(procedure_flags)
                        || u64::from(invocation.layout.bytes()) > limits.max_buffer_size
                        || u64::from(invocation.layout.bytes()) > limits.max_storage_buffer_binding_size
                    {
                        return Err(BackendError::UnsupportedPlan);
                    }
                    procedure_uniforms.insert(pass.output, u64::from(invocation.constant_bytes()));
                    bytes = bytes
                        .checked_add(invocation.gpu_bytes())
                        .ok_or(BackendError::ResourceSizeOverflow)?;
                    (0, 0)
                }
                RenderOperation::ProcedureView { source, .. } => {
                    let uniforms = procedure_uniforms
                        .get(source)
                        .copied()
                        .ok_or(BackendError::UnsupportedPlan)?;
                    bytes = bytes.checked_add(uniforms).ok_or(BackendError::ResourceSizeOverflow)?;
                    (0, 0)
                }
                RenderOperation::ProcedureRaster(draw) => {
                    bytes = draw
                        .attachment_bytes(pass.descriptor.extent)
                        .and_then(|depth| bytes.checked_add(depth))
                        .ok_or(BackendError::ResourceSizeOverflow)?;
                    for (index, source) in draw.sources.iter().enumerate() {
                        let uniforms = procedure_uniforms.get(source).ok_or(BackendError::UnsupportedPlan)?;
                        let count = draw.tile_count() as u64
                            + u64::from(draw.mode.weighted())
                            + u64::from(draw.deferred && index == 0);
                        bytes = uniforms
                            .checked_mul(count)
                            .and_then(|n| bytes.checked_add(n))
                            .ok_or(BackendError::ResourceSizeOverflow)?;
                    }
                    (0, 0)
                }
                RenderOperation::Composite { layers } => {
                    for layer in layers {
                        if let LayerSource::Pattern(pattern) = &layer.source {
                            if !canvas::supports(pattern) {
                                return Err(BackendError::UnsupportedPlan);
                            }
                            bytes = bytes
                                .checked_add(canvas::pattern_bytes(pattern, self.max_in_flight.get() as u64))
                                .ok_or(BackendError::ResourceSizeOverflow)?;
                        }
                    }
                    (
                        layers.len() as u64,
                        u64::from(
                            layers
                                .iter()
                                .any(|layer| CompositeDraw::needs_backdrop(format, layer.blend)),
                        ),
                    )
                }
                _ => return Err(BackendError::UnsupportedPlan),
            };
            bytes = bytes
                .checked_add(
                    target_bytes
                        .checked_mul(1 + scratch)
                        .ok_or(BackendError::ResourceSizeOverflow)?,
                )
                .and_then(|bytes| {
                    layers
                        .checked_mul(LayerDraw::resource_bytes(self.max_in_flight.get() as u64))
                        .and_then(|layer_bytes| bytes.checked_add(layer_bytes))
                })
                .ok_or(BackendError::ResourceSizeOverflow)?;
        }
        for output in plan.outputs() {
            if data_inputs.contains(&output.source) {
                return Err(BackendError::UnsupportedPlan);
            }
            let charge = if let Some((extent, _)) = readback_for(&self.outputs, &self.plan_readbacks, plan, output)? {
                if !fits(extent, limits.max_texture_dimension_2d)
                    || Capture::staging_bytes(extent) > limits.max_buffer_size
                {
                    return Err(BackendError::UnsupportedPlan);
                }
                Capture::resource_bytes(extent)
            } else {
                let endpoint = self
                    .windows
                    .as_ref()
                    .and_then(|windows| windows.endpoint(output.id))
                    .ok_or(BackendError::UnsupportedPlan)?;
                if !fits(endpoint.extent(), limits.max_texture_dimension_2d) {
                    return Err(BackendError::UnsupportedPlan);
                }
                endpoint.resource_bytes()
            };
            bytes = bytes.checked_add(charge).ok_or(BackendError::ResourceSizeOverflow)?;
        }
        Ok(bytes)
    }

    fn prepare(&mut self, plan: &CompiledPlan, generation: GenerationInfo) -> Result<Resources, BackendError> {
        let device = self.device.as_mut().ok_or(BackendError::DeviceLost)?;
        device.procedures.prune();
        let mut textures = HashMap::with_capacity(plan.passes().len() + plan.external_textures().len());
        let mut uploads = Vec::new();
        let mut streams = Vec::new();
        #[cfg(any(
            all(target_os = "linux", feature = "web-linux-import"),
            all(target_os = "macos", feature = "web-macos-import")
        ))]
        let mut browser_streams = HashMap::<_, web_frames::Stream>::new();
        for external in plan.external_textures() {
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux-import"),
                all(target_os = "macos", feature = "web-macos-import")
            ))]
            if let Some(source) = browser_stream(external.source.as_ref()) {
                let stream = browser_streams
                    .entry(source.id())
                    .or_insert_with(|| web_frames::Stream::new(&device.gpu, source.clone()));
                textures.insert(external.id, stream.view().clone());
                continue;
            }
            let view = match &external.source {
                Some(ExternalSource::Image(image)) => {
                    let upload = Upload::new(&device.gpu, &device.pipelines, image.value())?;
                    let view = upload.view().clone();
                    uploads.push(upload);
                    view
                }
                Some(ExternalSource::Frames(source)) => {
                    let stream = Stream::new(&device.gpu, &device.pipelines, source.clone());
                    let view = stream.view().clone();
                    streams.push(stream);
                    view
                }
                _ => return Err(BackendError::UnsupportedPlan),
            };
            textures.insert(external.id, view);
        }
        let mut canvas_uploads = Vec::new();
        let mut canvas_views = HashMap::new();
        for image in plan.passes().iter().flat_map(|pass| pass.operation.canvas_images()) {
            if let std::collections::hash_map::Entry::Vacant(slot) = canvas_views.entry(Arc::as_ptr(image)) {
                let upload = CanvasUpload::new(&device.gpu, image)?;
                slot.insert(upload.view());
                canvas_uploads.push(upload);
            }
        }
        let mut draws = Vec::with_capacity(plan.passes().len());
        let mut procedures = HashMap::new();
        device.computes.prune();
        for pass in plan.passes() {
            if let RenderOperation::Compute(invocation) = &pass.operation {
                let owner = device
                    .computes
                    .prepare(generation.identity.project, pass.id, invocation, || {
                        PortableCompute::for_invocation(&device.gpu, invocation).map(RefCell::new)
                    })
                    .map_err(|_| BackendError::AllocationFailed)?;
                textures.insert(pass.output, owner.borrow().output(invocation));
                let input = invocation
                    .texture_input()
                    .map(|(_, id)| textures[&id].texture().clone());
                draws.push(Draw::Compute(owner, invocation.clone(), input));
                continue;
            }
            let format = texture_format(pass.descriptor).ok_or(BackendError::UnsupportedPlan)?;
            let target = pipeline::texture(
                &device.gpu,
                pass.descriptor.extent,
                format,
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            );
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            let draw = match &pass.operation {
                RenderOperation::Clear(color) => Draw::Clear(view.clone(), pipeline::to_wgpu_color(*color)),
                RenderOperation::Procedure(invocation) => {
                    let owner = device
                        .procedures
                        .owner(&device.gpu, generation.identity.project, pass.id, invocation);
                    procedures.insert(pass.output, owner.clone());
                    Draw::Procedure(
                        device
                            .procedures
                            .draw(&device.gpu, owner, view.clone(), None, &textures)?,
                    )
                }
                RenderOperation::ProcedureView { source, parameters } => {
                    let owner = procedures.get(source).cloned().ok_or(BackendError::UnsupportedPlan)?;
                    Draw::Procedure(device.procedures.draw(
                        &device.gpu,
                        owner,
                        view.clone(),
                        Some(parameters.clone()),
                        &textures,
                    )?)
                }
                RenderOperation::ProcedureRaster(draw) => Draw::ProcedureBatch(device.procedures.batch(
                    &device.gpu,
                    &procedures,
                    view.clone(),
                    draw,
                    &textures,
                )?),
                RenderOperation::Sample { source, filter } => Draw::Sample {
                    target: view.clone(),
                    pipeline: device.pipelines.sample_for(format).clone(),
                    source: device.pipelines.bind(
                        &device.gpu,
                        textures.get(source).ok_or(BackendError::UnsupportedPlan)?,
                        *filter,
                    ),
                },
                RenderOperation::Composite { layers } => {
                    let inputs = layers
                        .iter()
                        .map(|layer| {
                            let view = match &layer.source {
                                LayerSource::Texture(source) => textures.get(source),
                                LayerSource::Pattern(Pattern::Canvas(canvas)) => match canvas.image() {
                                    Some(image) => canvas_views.get(&Arc::as_ptr(image)),
                                    None => Some(&device.pipelines.blank_canvas),
                                },
                                LayerSource::Pattern(_) => Some(&device.pipelines.blank_canvas),
                            };
                            view.map(|view| (layer, view)).ok_or(BackendError::UnsupportedPlan)
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Draw::Composite(CompositeDraw::new(
                        &device.gpu,
                        &device.pipelines,
                        view.clone(),
                        pass.descriptor.extent,
                        format,
                        inputs.into_iter(),
                    ))
                }
                _ => return Err(BackendError::UnsupportedPlan),
            };
            textures.insert(pass.output, view);
            draws.push(draw);
        }
        let mut outputs = Vec::new();
        let mut windows = Vec::new();
        for output in plan.outputs() {
            let source = textures.get(&output.source).ok_or(BackendError::UnsupportedPlan)?;
            if let Some((extent, sink)) = readback_for(&self.outputs, &self.plan_readbacks, plan, output)? {
                outputs.push(Capture::new(&device.gpu, &device.pipelines, extent, sink, source));
            } else {
                let endpoint = self
                    .windows
                    .as_ref()
                    .and_then(|windows| windows.endpoint(output.id))
                    .ok_or(BackendError::UnsupportedPlan)?;
                windows.push(WindowDraw::new(
                    &device.gpu,
                    &device.adapter,
                    &device.pipelines,
                    endpoint,
                    source,
                )?);
            }
        }
        Ok(Resources {
            plan: generation.identity,
            uploads: RefCell::new(uploads),
            canvas_uploads: RefCell::new(canvas_uploads),
            streams,
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux-import"),
                all(target_os = "macos", feature = "web-macos-import")
            ))]
            browser_streams: browser_streams.into_values().collect(),
            draws,
            outputs,
            windows,
        })
    }

    fn submit(
        &mut self,
        resources: &Resources,
        plan: &CompiledPlan,
        token: CompletionToken,
        now: TimeSnapshot,
    ) -> Result<(), BackendError> {
        self.submit_tick(resources, plan, token, now, true)
    }

    fn submit_tick(
        &mut self,
        resources: &Resources,
        _: &CompiledPlan,
        token: CompletionToken,
        now: TimeSnapshot,
        primary: bool,
    ) -> Result<(), BackendError> {
        let device = self.device.as_ref().ok_or(BackendError::DeviceLost)?;
        if device.lost.load(Ordering::Acquire) {
            return Err(BackendError::DeviceLost);
        }
        let updates = resources
            .streams
            .iter()
            .map(|stream| stream.prepare(&device.gpu, now))
            .collect::<Result<Vec<_>, _>>()?;
        #[cfg(any(
            all(target_os = "linux", feature = "web-linux-import"),
            all(target_os = "macos", feature = "web-macos-import")
        ))]
        let browser_updates = resources
            .browser_streams
            .iter()
            .map(|stream| stream.prepare(&device.gpu, &device.pipelines, device.browser_generation))
            .collect::<Vec<_>>();
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        let dma_transfers = dma_buf::transfers(&device.gpu, &browser_updates)?;
        let mut encoder = device
            .gpu
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        for upload in resources.uploads.borrow_mut().drain(..) {
            upload.encode(&mut encoder, &device.pipelines);
        }
        for upload in resources.canvas_uploads.borrow_mut().drain(..) {
            upload.encode(&mut encoder);
        }
        for (stream, update) in resources.streams.iter().zip(&updates) {
            if let Some(update) = update {
                stream.encode(&mut encoder, &device.pipelines, update);
            }
        }
        #[cfg(any(
            all(target_os = "linux", feature = "web-linux-import"),
            all(target_os = "macos", feature = "web-macos-import")
        ))]
        for (stream, update) in resources.browser_streams.iter().zip(&browser_updates) {
            if let Some(update) = update {
                stream.encode(&mut encoder, &device.pipelines, update);
                stream.submitted(update);
            }
        }
        for draw in &resources.draws {
            if let Draw::ProcedureBatch(batch) = draw
                && !batch.due(now, self.raster_origin)
            {
                continue;
            }
            draw.encode(&mut encoder, &device.queue, now, primary);
        }
        for output in &resources.outputs {
            output.encode(&mut encoder, &device.pipelines, resources.plan, token);
        }
        let window_frames = resources
            .windows
            .iter()
            .filter_map(|window| window.encode(&device.gpu, &mut encoder))
            .collect::<Vec<_>>();
        let completed = device.completed.clone();
        let wake = self.notify.clone();
        let done = move || {
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux-import"),
                all(target_os = "macos", feature = "web-macos-import")
            ))]
            // Keep imported storage and producer leases through the GPU completion.
            drop(browser_updates);
            completed.fetch_max(token.serial, Ordering::Release);
            wake.notify();
        };
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        if let Some((acquire, release)) = dma_transfers {
            // Complete only after the raw barrier returns foreign queue ownership.
            release.on_submitted_work_done(done);
            device.queue.submit([acquire, encoder.finish(), release.finish()]);
        } else {
            encoder.on_submitted_work_done(done);
            device.queue.submit(Some(encoder.finish()));
        }
        #[cfg(not(all(target_os = "linux", feature = "web-linux-import")))]
        {
            encoder.on_submitted_work_done(done);
            device.queue.submit(Some(encoder.finish()));
        }
        for frame in window_frames {
            device.queue.present(frame);
        }
        for (stream, update) in resources.streams.iter().zip(updates) {
            if let Some(update) = update {
                stream.submitted(update);
            }
        }
        Ok(())
    }

    fn completion(&mut self) -> Result<CompletionToken, BackendError> {
        let device = self.device.as_ref().ok_or(BackendError::DeviceLost)?;
        device
            .gpu
            .poll(wgpu::PollType::Poll)
            .map_err(|_| BackendError::DeviceLost)?;
        if device.lost.load(Ordering::Acquire) {
            return Err(BackendError::DeviceLost);
        }
        Ok(CompletionToken {
            device: self.device_generation,
            serial: device.completed.load(Ordering::Acquire),
        })
    }

    fn wait_for_completion(&mut self, timeout: Duration) -> Result<(), BackendError> {
        let device = self.device.as_ref().ok_or(BackendError::DeviceLost)?;
        let result = device.gpu.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(timeout),
        });
        if device.lost.load(Ordering::Acquire) {
            return Err(BackendError::DeviceLost);
        }
        result.map(|_| ()).map_err(|_| BackendError::SubmissionFailed)
    }

    fn reset(&mut self, device: DeviceGeneration) -> Result<(), BackendError> {
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        if let Some(status) = &self.dma_buf {
            status.update(DmaBufStatus::Starting);
        }
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        if let Some(status) = &self.io_surface {
            status.update(IoSurfaceStatus::Starting);
        }
        self.device = None;
        self.device_generation = device;
        self.initialize()
    }
}

#[cfg(any(
    all(target_os = "linux", feature = "web-linux-import"),
    all(target_os = "macos", feature = "web-macos-import")
))]
fn browser_stream(source: Option<&ExternalSource>) -> Option<&web_frames::FrameStream> {
    match source {
        #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
        Some(ExternalSource::DmaBufFrames(stream)) => Some(stream),
        #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
        Some(ExternalSource::IoSurfaceFrames(stream)) => Some(stream),
        _ => None,
    }
}

fn fits(extent: Extent2D, maximum: u32) -> bool {
    extent.width() <= maximum && extent.height() <= maximum
}

fn texture_format(descriptor: TextureDescriptor) -> Option<wgpu::TextureFormat> {
    if descriptor.color_encoding != ColorEncoding::Linear || descriptor.alpha_mode != AlphaMode::Premultiplied {
        return None;
    }
    match descriptor.format {
        PixelFormat::Rgba8Unorm => Some(wgpu::TextureFormat::Rgba8Unorm),
        PixelFormat::Rgba16Float => Some(wgpu::TextureFormat::Rgba16Float),
        _ => None,
    }
}
