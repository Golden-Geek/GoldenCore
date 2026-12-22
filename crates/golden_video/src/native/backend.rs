use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use golden_io::WorkerNotifier;
use golden_time::{MonotonicTime, RationalRate, TimeSnapshot};
use windows::Win32::Foundation::{E_INVALIDARG, E_NOINTERFACE};
use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_INVALID_CALL, DXGI_ERROR_UNSUPPORTED};
use windows::core::HRESULT;

use crate::plan::{BlendMode, CompiledPlan, ExternalSource, SampleFilter};
use crate::runtime::backend::{Backend, BackendError};
use crate::runtime::{CompletionToken, DeviceGeneration, GenerationInfo};
use crate::{OutputId, PassId, TextureDescriptor, TextureId};

use super::completion::EventCompletion;
use super::device::Device;
use super::inputs::{CopyFrame, SourceDemands, SourcePool};
use super::outputs::scheduling::{Admission, Attempt, OutputSchedule};
use super::outputs::{OutputDemand, OutputPool};
use super::pipeline::{FIXED_BUFFER_BYTES, Pipeline};
use super::texture::Texture;
use super::timing::{
    CpuScope, DiagnosticContext, DiagnosticEvent, FrameCpuTrace, GpuTiming, GpuWork, OutputTrace, PublicationTiming,
    Recorder, SourceUseTrace,
};
use super::{D3d11Config, D3d11Control, InputLimits, NativeFailure, OutputAttachment, OutputBinding};
mod input_observation;

mod cache;
mod history;
mod presentation;
mod render;
mod resources;
mod streams;

struct NativeState {
    quiesced: bool,
    #[cfg(all(test, feature = "qualification"))]
    copy_tap: Option<tests::copy_tap::Tap>,
    textures: resources::TextureCache,
    shaders: resources::ShaderCache,
    procedures: super::pipeline::ProcedureCache,
    computes: crate::compute::InstanceCache<resources::ComputeOwner>,
    gpu_uses: Vec<(u64, super::frames::ReadLease)>,
    timing: Option<GpuTiming>,
    inputs: SourcePool,
    outputs: OutputPool,
    output_schedule: OutputSchedule,
    pipeline: Pipeline,
    completion: EventCompletion,
    // Final device drain follows the release of every native resource above.
    device: Device,
}

impl Drop for NativeState {
    fn drop(&mut self) {
        #[cfg(all(test, feature = "qualification"))]
        if let Some(tap) = &mut self.copy_tap {
            tap.finish(&self.device);
        }
        // SAFETY: core retirement has completed all uses (or confirmed removal) before this
        // owner is destroyed. Unbind before resource fields release; Device drains their
        // deferred destruction afterward, rather than flushing while they are still owned.
        unsafe {
            self.device.context.ClearState();
        }
    }
}

pub(crate) struct D3d11Backend {
    config: D3d11Config,
    fixed_outputs: usize,
    fixed_rates: usize,
    attachments: Vec<OutputAttachment>,
    highest_attachment: u64,
    output_charge: Option<u64>,
    physical: Option<super::PhysicalAdapterId>,
    control: D3d11Control,
    generation: DeviceGeneration,
    native: Option<NativeState>,
    notify: Option<WorkerNotifier>,
    diagnostics: Option<Recorder>,
    schedule_clock: super::timing::ScheduleClockSource,
    schedule_epoch: Option<golden_time::TimeEpoch>,
    raster_origin: MonotonicTime,
}

pub(crate) struct D3d11Resources {
    render_cache: RefCell<cache::Cache>,
    presentation: RefCell<presentation::Presentation>,
    content_time: Cell<Option<(TimeSnapshot, Instant)>>,
    generation: GenerationInfo,
    textures: BTreeMap<TextureId, Rc<Texture>>,
    scratch: BTreeMap<PassId, Rc<Texture>>,
    shaders: BTreeMap<PassId, Rc<super::pipeline::ShaderPass>>,
    procedures: BTreeMap<TextureId, (super::pipeline::ProcedureDraw, crate::native::Procedure)>,
    procedure_depth: BTreeMap<PassId, Rc<super::pipeline::ProcedureDepth>>,
    computes: BTreeMap<PassId, Rc<resources::ComputeOwner>>,
    history: BTreeMap<TextureId, (usize, Rc<history::History>)>,
    outputs: BTreeMap<OutputId, Rc<Texture>>,
    conversion_slots: Vec<usize>,
    presented_regions: BTreeMap<OutputId, Vec<crate::plan::RegionPlacement>>,
    input_sequences: BTreeMap<TextureId, Cell<Option<CopyFrame>>>,
    gpu_imports: RefCell<super::frames::Imports>,
    canvas_images: BTreeMap<usize, Rc<Texture>>,
    warp_meshes: BTreeMap<(PassId, usize), super::pipeline::MeshDraw>,
    _demands: Option<SourceDemands>,
}

impl D3d11Backend {
    fn replace_attachments(
        &mut self,
        request: &super::outputs::topology::Request,
        time: TimeSnapshot,
        anchor: MonotonicTime,
        byte_limit: u64,
    ) -> Result<(), String> {
        let native = self.native.as_mut().expect("active output device");
        let mut config = self.config.clone();
        config.outputs.truncate(self.fixed_outputs);
        config.output_rates.truncate(self.fixed_rates);
        let mut desired = Vec::with_capacity(request.outputs.len());
        for entry in &request.outputs {
            let id = entry.binding.id();
            let entry = if let Some(retained) = self.attachments.iter().find(|old| old.binding.id() == id) {
                retained
            } else {
                if id.get() <= self.highest_attachment {
                    return Err("A detached output ID cannot be reused".into());
                }
                if matches!(entry.binding, OutputBinding::Window { .. }) && entry.lease.is_none() {
                    return Err("A replaceable window binding requires a host window lease".into());
                }
                entry
            };
            config.outputs.push(entry.binding.clone());
            config.output_rates.push((id, entry.rate));
            desired.push(entry.clone());
        }
        config.validate(&request.runtime).map_err(|error| error.to_string())?;
        let rates = request
            .runtime
            .additional_frame_rates
            .iter()
            .copied()
            .chain(desired.iter().map(|entry| entry.rate))
            .collect::<HashSet<_>>();
        if rates.len() > 32 {
            return Err("Too many native output clocks".into());
        }
        let fixed_and_active = output_total(
            FIXED_BUFFER_BYTES + config.inputs.max_storage_bytes,
            config.outputs.iter(),
        )
        .map_err(|error| error.to_string())?;
        let removed = self
            .attachments
            .iter()
            .filter(|old| !desired.iter().any(|entry| entry.binding.id() == old.binding.id()));
        let bytes = output_total(
            fixed_and_active,
            native
                .outputs
                .retiring_attachments()
                .chain(removed)
                .map(|entry| &entry.binding),
        )
        .map_err(|error| error.to_string())?;
        if bytes > byte_limit {
            return Err("Native output attachments exceed the GPU budget while old resources are retained".into());
        }
        self.highest_attachment = desired
            .iter()
            .map(|entry| entry.binding.id().get())
            .max()
            .unwrap_or(0)
            .max(self.highest_attachment);
        native
            .outputs
            .replace_attachments(&desired, time, anchor, self.diagnostics.is_some());
        native.output_schedule.reserve(config.outputs.len());
        self.config = config;
        self.attachments = desired;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn new(config: D3d11Config, control: D3d11Control, generation: DeviceGeneration) -> Self {
        let diagnostics = config.diagnostics.map(Recorder::new);
        Self::with_diagnostics(config, control, generation, diagnostics)
    }

    pub(crate) fn with_diagnostics(
        config: D3d11Config,
        control: D3d11Control,
        generation: DeviceGeneration,
        diagnostics: Option<Recorder>,
    ) -> Self {
        control.install_diagnostics(diagnostics.clone());
        Self {
            fixed_outputs: config.outputs.len(),
            fixed_rates: config.output_rates.len(),
            config,
            attachments: Vec::new(),
            highest_attachment: 0,
            output_charge: None,
            physical: None,
            control,
            generation,
            native: None,
            notify: None,
            diagnostics,
            schedule_clock: super::timing::ScheduleClockSource::new(false),
            schedule_epoch: None,
            raster_origin: MonotonicTime::default(),
        }
    }

    pub(crate) fn with_notifier(mut self, notifier: WorkerNotifier) -> Self {
        self.notify = Some(notifier);
        self
    }

    pub(crate) fn with_schedule_clock(
        mut self,
        source: super::timing::ScheduleClockSource,
        epoch: golden_time::TimeEpoch,
    ) -> Self {
        self.schedule_clock = source;
        self.schedule_epoch = Some(epoch);
        self
    }

    fn validate(&self, plan: &CompiledPlan) -> Result<(), BackendError> {
        if plan.external_textures().iter().any(|external| match &external.source {
            Some(ExternalSource::Spout(binding)) => {
                !binding.accepts(external.descriptor)
                    || binding.descriptor.extent.width() > 16_384
                    || binding.descriptor.extent.height() > 16_384
            }
            Some(ExternalSource::Image(image)) => image.value().descriptor() != external.descriptor,
            Some(ExternalSource::Frames(stream)) => stream.descriptor() != external.descriptor,
            Some(ExternalSource::GpuFrames(stream)) => {
                stream.descriptor() != external.descriptor || stream.adapter() != self.config.adapter
            }
            None => true,
        }) {
            self.control
                .update(|state| state.failure = Some(NativeFailure::UnsupportedExternalInput));
            return Err(BackendError::UnsupportedPlan);
        }
        let spout_sources = plan
            .external_textures()
            .iter()
            .filter_map(|source| source.source.as_ref().and_then(ExternalSource::spout));
        let source_bytes = spout_sources
            .clone()
            .filter_map(|source| source.reserved_descriptor())
            .try_fold(0_u64, |total, descriptor| {
                total
                    .checked_add(
                        InputLimits::source_storage_bytes(descriptor)
                            .map_err(|_| BackendError::ResourceSizeOverflow)?,
                    )
                    .ok_or(BackendError::ResourceSizeOverflow)
            })?;
        if spout_sources.count() > self.config.inputs.max_sources || source_bytes > self.config.inputs.max_storage_bytes
        {
            return Err(BackendError::SourceCapacity);
        }
        if plan
            .outputs()
            .iter()
            .any(|output| !self.config.outputs.iter().any(|binding| binding.id() == output.id))
        {
            self.control
                .update(|state| state.failure = Some(NativeFailure::UnboundOutput));
            return Err(BackendError::UnsupportedPlan);
        }
        Ok(())
    }

    fn allocate(&mut self) -> Result<(), BackendError> {
        debug_assert!(self.native.is_none());
        self.control.clear_outputs();
        self.control.update(|state| {
            state.initialized = false;
            state.adapter = None;
            state.device = None;
            state.cached_texture_entries = 0;
            state.initialization_attempts = state.initialization_attempts.saturating_add(1);
        });
        let result = (|| {
            let selected = if let Some(key) = &self.physical {
                super::select_adapter(super::AdapterPreference::Explicit(key.clone()))
                    .map_err(|error| {
                        windows::core::Error::new(
                            windows::Win32::Graphics::Dxgi::DXGI_ERROR_NOT_FOUND,
                            error.to_string(),
                        )
                    })?
                    .id
            } else {
                self.config.adapter
            };
            #[cfg(test)]
            let gate = self
                .control
                .initialization_gate
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            #[cfg(test)]
            let selected = gate.as_ref().map_or(selected, |gate| gate.adapter(selected));
            let observed = super::identity::physical_id(selected);
            #[cfg(test)]
            let observed = match gate.as_ref().and_then(|gate| gate.identity_error()) {
                Some(error) => Err(windows::core::Error::from_hresult(error)),
                None => observed,
            };
            let physical = verify_physical_pin(self.physical.as_ref(), observed)?;
            // With no physical key we still require this exact live hardware LUID. Device::new
            // rejects missing and software adapters instead of choosing a different device.
            let device = Device::new(selected)?;
            self.physical = physical;
            self.config.adapter = selected;
            let pipeline = Pipeline::new(&device.device)?;
            let completion = EventCompletion::new(&device)?;
            let timing = self.diagnostics.as_ref().map(|recorder| {
                let mut timing = GpuTiming::new(&device.device, recorder.clone(), DiagnosticContext::Renderer);
                if self.control.profile_passes {
                    timing.enable_passes(&device.device);
                }
                timing
            });
            let mut outputs = OutputPool::new(
                &device.device,
                self.config.clone(),
                self.control.clone(),
                self.generation,
            )?;
            outputs.restore_attachment_leases(&self.attachments);
            let inputs = SourcePool::new(
                self.config.adapter,
                self.config.inputs,
                &self.control,
                self.notify.clone(),
                self.generation,
            );
            Ok::<_, windows::core::Error>(NativeState {
                quiesced: false,
                #[cfg(all(test, feature = "qualification"))]
                copy_tap: tests::copy_tap::Tap::new(&device, self.control.copy_tap.clone())?,
                textures: resources::TextureCache::new(self.control.texture_allocations.clone()),
                shaders: Default::default(),
                procedures: Default::default(),
                computes: Default::default(),
                gpu_uses: Vec::new(),
                timing,
                inputs,
                outputs,
                output_schedule: OutputSchedule::new(self.config.outputs.len()),
                pipeline,
                completion,
                device,
            })
        })();
        match result {
            Ok(native) => {
                let adapter = native.device.adapter;
                self.native = Some(native);
                self.control.update(|state| {
                    state.adapter = Some(adapter);
                    state.device = Some(self.generation);
                    state.initialized = true;
                    state.failure = None;
                    state.hresult = None;
                });
                Ok(())
            }
            Err(error) => {
                self.control.clear_outputs();
                self.control.update(|state| {
                    state.initialized = false;
                    state.adapter = None;
                    state.device = None;
                    state.failure = Some(NativeFailure::Initialization);
                    state.hresult = Some(error.code().0);
                });
                Err(initialization_error(error.code()))
            }
        }
    }
}

fn output_bytes(binding: &OutputBinding) -> Result<u64, BackendError> {
    bytes(binding.descriptor())?
        .checked_mul(binding.persistent_copies())
        .ok_or(BackendError::ResourceSizeOverflow)
}

fn output_total<'a>(base: u64, mut bindings: impl Iterator<Item = &'a OutputBinding>) -> Result<u64, BackendError> {
    bindings.try_fold(base, |total, binding| {
        total
            .checked_add(output_bytes(binding)?)
            .ok_or(BackendError::ResourceSizeOverflow)
    })
}

fn verify_physical_pin(
    pinned: Option<&super::PhysicalAdapterId>,
    observed: windows::core::Result<super::PhysicalAdapterId>,
) -> windows::core::Result<Option<super::PhysicalAdapterId>> {
    let Some(pinned) = pinned else {
        return Ok(observed.ok());
    };
    let observed = observed?;
    if pinned != &observed {
        return Err(windows::core::Error::from_hresult(E_INVALIDARG));
    }
    Ok(Some(observed))
}

impl D3d11Backend {
    fn close_diagnostics(&mut self) {
        if let Some(native) = &mut self.native
            && let Some(timing) = &mut native.timing
        {
            if native.device.removed() {
                timing.abandon();
            } else if let Ok(done) = native.completion.completed(&native.device, self.generation) {
                timing.finish(&native.device.context, done);
            } else {
                timing.abandon();
            }
        }
    }
}

impl Backend for D3d11Backend {
    type Resources = D3d11Resources;

    fn service_outputs(
        &mut self,
        time: TimeSnapshot,
        anchor: MonotonicTime,
        byte_limit: u64,
    ) -> Option<(u64, Vec<RationalRate>)> {
        self.native.as_ref().filter(|native| !native.quiesced)?;
        let mut changed = false;
        if let Some(request) = self.control.topology.take() {
            let result = self.replace_attachments(&request, time, anchor, byte_limit);
            changed = result.is_ok();
            let _ = request.result.send(result);
        } else if self.output_charge.is_none() {
            return None;
        }
        let native = self.native.as_ref().unwrap();
        let bytes = self.base_resource_bytes().ok()?
            + native
                .outputs
                .retiring_attachments()
                .map(|entry| output_bytes(&entry.binding).expect("admitted output"))
                .sum::<u64>();
        if !changed && self.output_charge == Some(bytes) {
            return None;
        }
        self.output_charge = Some(bytes);
        Some((bytes, self.attachments.iter().map(|entry| entry.rate).collect()))
    }

    fn observe_install(&mut self, generation: GenerationInfo) {
        use crate::runtime::PlanObserver;
        if let Some(recorder) = &self.diagnostics {
            recorder.observe(generation.identity, crate::runtime::PlanStage::Installed { generation });
        }
    }

    fn reset_output_cadence(&mut self, origin: TimeSnapshot) {
        self.raster_origin = origin.monotonic();
        if let Some(native) = &mut self.native {
            native.outputs.reset_cadence(origin);
        }
    }

    fn observes_schedule(&self) -> bool {
        self.diagnostics.is_some()
    }

    fn observe_schedule(
        &mut self,
        device: DeviceGeneration,
        schedule: crate::runtime::FrameSchedule,
        admission: crate::runtime::FrameAdmission,
    ) {
        use super::timing::{ScheduleClock, ScheduleClockError, ScheduleDisposition, ScheduleTrace};
        use crate::runtime::FrameAdmission;
        let Some(recorder) = &self.diagnostics else {
            return;
        };
        let (token, disposition) = match admission {
            FrameAdmission::Submitted(token) => (Some(token), ScheduleDisposition::Submitted),
            FrameAdmission::Busy => (None, ScheduleDisposition::Busy),
            FrameAdmission::NoDemand => (None, ScheduleDisposition::NoDemand),
            FrameAdmission::Rejected => (None, ScheduleDisposition::Rejected),
            FrameAdmission::Fence => (None, ScheduleDisposition::Fence),
        };
        let clock = self.schedule_epoch.map_or(
            ScheduleClock::Unavailable {
                reason: ScheduleClockError::InitializationUnavailable,
            },
            |epoch| self.schedule_clock.project(schedule, epoch),
        );
        recorder.push(super::timing::DiagnosticEvent::Schedule(ScheduleTrace {
            device,
            token,
            cadence: schedule.cadence,
            frame_index: schedule.frame_index,
            anchor_monotonic_ns: schedule.anchor.as_nanos(),
            slot_start_monotonic_ns: schedule.slot_start.as_nanos(),
            slot_end_monotonic_ns: schedule.slot_end.as_nanos(),
            observed_monotonic_ns: schedule.observed.monotonic().as_nanos(),
            rate_numerator: schedule.rate.numerator(),
            rate_denominator: schedule.rate.denominator(),
            coalesced_slots: schedule.coalesced_slots,
            skipped_slots: schedule.skipped_slots,
            epoch_generation: schedule.observed.epoch().generation(),
            clock,
            disposition,
            recorded_qpc: recorder.stamp(),
        }));
    }

    fn base_resource_bytes(&self) -> Result<u64, BackendError> {
        // This accounts every owned texture pool and the constant buffer. DXGI/driver physical
        // residency, alignment and native-object overhead need separate measured qualification.
        let base = FIXED_BUFFER_BYTES
            .checked_add(self.config.inputs.max_storage_bytes)
            .ok_or(BackendError::ResourceSizeOverflow)?;
        output_total(base, self.config.outputs.iter())
    }

    fn initialize(&mut self) -> Result<(), BackendError> {
        if self.native.is_some() { Ok(()) } else { self.allocate() }
    }

    fn quiesce(&mut self) {
        if let Some(native) = &mut self.native
            && !native.quiesced
        {
            native.quiesced = true;
            native.inputs.quiesce();
            native.outputs.quiesce();
            // No further submissions follow quiescence. Release the context's indirect
            // view references before draining/destroying large plan textures. Core still
            // retains every resource until its original GPU completion (or confirmed loss);
            // neither unbinding nor Flush certifies that completion.
            // SAFETY: this worker exclusively owns the retained immediate context.
            unsafe {
                native.device.context.ClearState();
                native.device.context.Flush();
            }
        }
    }

    fn resource_bytes(&self, plan: &CompiledPlan) -> Result<u64, BackendError> {
        self.validate(plan)?;
        let mut total = plan
            .footprint()
            .total_texture_bytes
            .checked_add(plan.compute_buffer_bytes())
            .ok_or(BackendError::ResourceSizeOverflow)?;
        for pass in plan.passes() {
            if let crate::plan::RenderOperation::Procedure(procedure) = &pass.operation {
                if procedure.d3d11().is_none() {
                    return Err(BackendError::UnsupportedPlan);
                }
                total = total
                    .checked_add(procedure.gpu_bytes())
                    .ok_or(BackendError::ResourceSizeOverflow)?;
            }
        }
        for mesh in plan.passes().iter().flat_map(|pass| pass.operation.warp_meshes()) {
            total = total
                .checked_add(mesh.byte_len())
                .ok_or(BackendError::ResourceSizeOverflow)?;
        }
        let mut scratch = HashSet::new();
        for descriptor in plan
            .passes()
            .iter()
            .filter_map(|pass| resources::composite_scratch(plan, pass))
        {
            if scratch.insert(descriptor) {
                total = total
                    .checked_add(bytes(descriptor)?)
                    .ok_or(BackendError::ResourceSizeOverflow)?;
            }
        }
        let mut conversions = HashSet::new();
        for output in plan.outputs() {
            let binding = self
                .config
                .outputs
                .iter()
                .find(|binding| binding.id() == output.id)
                .unwrap();
            if binding.needs_conversion_texture() && conversions.insert((output.source, binding.descriptor())) {
                total = total
                    .checked_add(bytes(binding.descriptor())?)
                    .ok_or(BackendError::ResourceSizeOverflow)?;
            }
        }
        Ok(total)
    }

    fn prepare(&mut self, plan: &CompiledPlan, generation: GenerationInfo) -> Result<Self::Resources, BackendError> {
        let recorder = self.diagnostics.clone();
        let begin = recorder.as_ref().and_then(Recorder::stamp);
        let mut counts = resources::PreparationCounts::default();
        let prepared = (|| {
            self.validate(plan)?;
            if generation.device != self.generation {
                return Err(BackendError::DeviceLost);
            }
            let native = self.native.as_mut().ok_or(BackendError::DeviceLost)?;
            if native.device.removed() {
                self.control.withdraw_shared_texture_target();
                return Err(BackendError::DeviceLost);
            }
            native.inputs.ensure(plan)?;
            let prepared = resources::prepare(
                native,
                plan,
                generation,
                &mut counts,
                self.notify.clone(),
                self.diagnostics.as_ref(),
            )
            .map_err(|_| {
                if native.device.removed() {
                    self.control.withdraw_shared_texture_target();
                    BackendError::DeviceLost
                } else {
                    BackendError::AllocationFailed
                }
            });
            native.textures.prune();
            native.procedures.prune();
            prepared
        })();
        let cache_entries = self.native.as_ref().map_or(0, |native| native.textures.len());
        self.control.update(|state| {
            state.created_textures = state.created_textures.saturating_add(counts.created);
            state.reused_textures = state.reused_textures.saturating_add(counts.reused);
            state.cached_texture_entries = cache_entries;
            state.uploaded_images = state.uploaded_images.saturating_add(counts.uploaded_images);
            state.uploaded_image_bytes = state.uploaded_image_bytes.saturating_add(counts.uploaded_bytes);
        });
        if let Some(recorder) = &recorder {
            recorder.push(DiagnosticEvent::Preparation(super::timing::PreparationTrace {
                generation,
                wall: recorder.interval(begin),
                succeeded: prepared.is_ok(),
                created_textures: counts.created,
                reused_textures: counts.reused,
                cache_entries,
            }));
        }
        prepared
    }

    fn submit(
        &mut self,
        resources: &Self::Resources,
        plan: &CompiledPlan,
        token: CompletionToken,
        time: TimeSnapshot,
    ) -> Result<(), BackendError> {
        self.submit_tick(resources, plan, token, time, true)
    }

    fn submit_tick(
        &mut self,
        resources: &Self::Resources,
        plan: &CompiledPlan,
        token: CompletionToken,
        time: TimeSnapshot,
        primary: bool,
    ) -> Result<(), BackendError> {
        self.submit_work(resources, plan, token, time, false, primary)
    }

    fn primary_compute_pending(&self, resources: &Self::Resources) -> bool {
        self.native.as_ref().is_some_and(|native| !native.quiesced)
            && resources.presentation.borrow().has_primary_compute()
    }

    fn presentation_pending(&self, resources: &Self::Resources) -> bool {
        self.native.as_ref().is_some_and(|native| !native.quiesced) && resources.presentation.borrow().pending()
    }
    fn submission_due(
        &self,
        resources: &Self::Resources,
        plan: &CompiledPlan,
        time: TimeSnapshot,
        presentation: bool,
    ) -> bool {
        let Some(native) = self.native.as_ref().filter(|native| !native.quiesced) else {
            return false;
        };
        if presentation {
            resources
                .presentation
                .borrow()
                .pending_outputs()
                .any(|(id, window_retry)| {
                    if window_retry {
                        native.outputs.window_retry_ready(id)
                    } else {
                        native.outputs.ready(id, time)
                    }
                })
        } else {
            plan.outputs()
                .iter()
                .any(|output| native.outputs.ready(output.id, time))
        }
    }

    fn presentation_retry_delay(&self, resources: &Self::Resources) -> Option<Duration> {
        let native = self.native.as_ref().filter(|native| !native.quiesced)?;
        if self
            .config
            .outputs
            .iter()
            .any(|binding| native.outputs.readback_pending(binding.id()))
        {
            return Some(Duration::from_millis(1));
        }
        resources
            .presentation
            .borrow()
            .pending_outputs()
            .map(|(output, _)| native.outputs.presentation_retry_delay(output))
            .min()
    }

    fn present(
        &mut self,
        resources: &Self::Resources,
        plan: &CompiledPlan,
        token: CompletionToken,
        time: TimeSnapshot,
    ) -> Result<(), BackendError> {
        self.submit_work(resources, plan, token, time, true, false)
    }

    fn completion(&mut self) -> Result<CompletionToken, BackendError> {
        self.observe_completion()
    }

    fn wait_for_completion(&mut self, timeout: Duration) -> Result<(), BackendError> {
        self.wait_native_completion(timeout)
    }

    fn reset(&mut self, device: DeviceGeneration) -> Result<(), BackendError> {
        self.reset_native(device)
    }
}

impl D3d11Backend {
    fn submit_work(
        &mut self,
        resources: &D3d11Resources,
        plan: &CompiledPlan,
        token: CompletionToken,
        time: TimeSnapshot,
        presentation_only: bool,
        primary: bool,
    ) -> Result<(), BackendError> {
        let output_time = time;
        let prior_content = resources.content_time.get();
        let time = if presentation_only {
            prior_content.ok_or(BackendError::UnsupportedPlan)?.0
        } else {
            time
        };
        let native = self.native.as_mut().ok_or(BackendError::DeviceLost)?;
        if token.device != self.generation {
            return Err(BackendError::DeviceLost);
        }
        if native.device.removed() {
            self.control.withdraw_shared_texture_target();
            return Err(BackendError::DeviceLost);
        }
        if !native.completion.can_submit() {
            return Err(BackendError::SubmissionFailed);
        }
        let recorder = self.diagnostics.as_ref();
        let cpu = recorder.map(CpuScope::new);
        let mut presentation = resources.presentation.borrow_mut();
        presentation.begin(presentation_only, |id, window_retry| {
            native.outputs.demand(id, output_time, window_retry)
        });
        if primary {
            presentation.demand_primary_compute();
        }
        let submission = native.completion.begin(&native.device, token);
        let context = &native.device.context;
        let mut gpu = native.timing.as_mut().map(|timing| timing.begin(context, token));
        let inputs_begin = recorder.and_then(Recorder::stamp);
        let pipeline = &native.pipeline;
        pipeline.begin_frame(time);
        let input_instant = Instant::now();
        let sources = if presentation_only {
            &[][..]
        } else {
            resources.content_time.set(Some((time, input_instant)));
            plan.external_textures()
        };
        let observations = input_observation::capture(sources, time, input_instant, |id| {
            prior_content.map(|(_, at)| (resources.textures[&id].image_visible.get(), at))
        });
        for (external, observed) in sources.iter().zip(observations) {
            if let input_observation::Observation::Gpu {
                stream,
                sample: sampled,
            } = observed
            {
                resources.gpu_imports.borrow_mut().prune();
                let target = &resources.textures[&external.id];
                let sequence = &target.source_sequence;
                if sequence.get().is_none() {
                    unsafe { context.ClearRenderTargetView(&target.rtv, &[0.0; 4]) };
                    target.last_write.set(Some(token));
                    sequence.set(Some(0));
                }
                let requested_sequence = sampled.as_ref().map(|sample| sample.sequence);
                let requested_position_nanos = sampled
                    .as_ref()
                    .and_then(|sample| sample.position)
                    .map(|position| position.position.as_nanos());
                if let Some(sample) = sampled
                    && sequence.get() != Some(sample.sequence)
                {
                    if let Some(image) = sample.image {
                        match resources
                            .gpu_imports
                            .borrow_mut()
                            .acquire(&native.device, target, image.clone())
                        {
                            Ok(Some(reader)) => {
                                native.gpu_uses.push((token.serial, reader));
                                native.gpu_uses.last().unwrap().1.copy_to(&native.device, target);
                                target.last_write.set(Some(token));
                                target.software_upload.set(image.software_upload);
                                target.gpu_submission.set(image.submission.as_deref().copied());
                                target.timed_frame.set(sample.frame);
                                target.image_visible.set(sample.sequence);
                                sequence.set(Some(sample.sequence));
                            }
                            Ok(None) => {} // Zero-timeout contention retains the prior image.
                            Err(error) => {
                                image.fail(error.code().0);
                                target.software_upload.set(None);
                                target.gpu_submission.set(None);
                                target.timed_frame.set(None);
                                target.image_visible.set(0);
                                unsafe { context.ClearRenderTargetView(&target.rtv, &[0.0; 4]) };
                                target.last_write.set(Some(token));
                                sequence.set(Some(sample.sequence));
                            }
                        }
                    } else {
                        target.software_upload.set(None);
                        target.gpu_submission.set(None);
                        target.timed_frame.set(None);
                        target.image_visible.set(0);
                        unsafe { context.ClearRenderTargetView(&target.rtv, &[0.0; 4]) };
                        target.last_write.set(Some(token));
                        sequence.set(Some(sample.sequence));
                    }
                }
                if let Some(recorder) = recorder {
                    let upload = target.software_upload.get();
                    recorder.push(DiagnosticEvent::SourceUse(SourceUseTrace {
                        token,
                        texture: external.id,
                        descriptor: target.descriptor,
                        sequence: target.image_visible.get(),
                        stream: Some(stream.id()),
                        publication: target.gpu_submission.get().map(|source_token| PublicationTiming {
                            source_token,
                            receive_begin_qpc: None,
                            publication_qpc: None,
                            spout_image: None,
                        }),
                        software_upload: upload,
                        frame: target.timed_frame.get(),
                        requested_sequence,
                        requested_position_nanos,
                    }));
                }
                continue;
            }
            if let input_observation::Observation::Image(observed) = observed {
                streams::update(
                    context,
                    &resources.textures[&external.id],
                    external.id,
                    observed,
                    token,
                    recorder,
                );
                continue;
            }
            if !matches!(external.source, Some(ExternalSource::Spout(_))) {
                continue;
            }
            let target = &resources.textures[&external.id];
            let sequence = &resources.input_sequences[&external.id];
            if sequence.get().is_none() {
                // Absent input has deterministic zero storage (opaque descriptors read black).
                unsafe {
                    context.ClearRenderTargetView(&target.rtv, &[0.0; 4]);
                }
                sequence.set(Some(CopyFrame::default()));
                target.last_write.set(Some(token));
            }
            match native.inputs.copy(
                external.id,
                &native.device,
                target,
                token.serial,
                sequence.get().unwrap(),
            ) {
                Ok(Some(next)) => {
                    if sequence.get() != Some(next) {
                        target.last_write.set(Some(token));
                    }
                    sequence.set(Some(next));
                }
                Ok(None) => {
                    if sequence.get().is_some_and(|frame| frame.sequence != 0) {
                        unsafe {
                            context.ClearRenderTargetView(&target.rtv, &[0.0; 4]);
                        }
                        sequence.set(Some(CopyFrame::default()));
                        target.last_write.set(Some(token));
                    }
                }
                Err(error) => {
                    native.inputs.fault(external.id, error);
                    unsafe {
                        context.ClearRenderTargetView(&target.rtv, &[0.0; 4]);
                    }
                    sequence.set(Some(CopyFrame::default()));
                    target.last_write.set(Some(token));
                }
            }
            if let Some(recorder) = recorder {
                let frame = sequence.get().unwrap_or_default();
                recorder.push(DiagnosticEvent::SourceUse(SourceUseTrace {
                    token,
                    texture: external.id,
                    descriptor: target.descriptor,
                    sequence: frame.sequence,
                    stream: None,
                    publication: frame.timing,
                    software_upload: None,
                    frame: None,
                    requested_sequence: None,
                    requested_position_nanos: None,
                }));
            }
        }
        if let Some(gpu) = &mut gpu {
            gpu.inputs_complete();
        }
        let inputs = recorder.and_then(|recorder| recorder.interval(inputs_begin));
        let render_begin = recorder.and_then(Recorder::stamp);
        // Every fallible native allocation/view lookup completed during preparation. From the
        // first command onward, output errors are observations and this token is always marked.
        let pass_work = render::execute(
            resources,
            plan,
            super::pipeline::ProcedureFrame {
                token,
                time,
                presentation_only,
            },
            context,
            pipeline,
            &presentation,
            self.raster_origin,
            gpu.as_ref().and_then(|gpu| gpu.passes()),
            primary,
        );
        if let Some(gpu) = &mut gpu {
            gpu.render_complete();
        }
        let render = recorder.and_then(|recorder| recorder.interval(render_begin));
        let passes = gpu.as_ref().and_then(|gpu| gpu.passes());
        native.output_schedule.submit(plan.outputs().len(), |index, attempt| {
            let demand = presentation.output(index);
            if demand == OutputDemand::None {
                return Attempt::Complete;
            }
            let output = &plan.outputs()[index];
            let converted = resources.outputs.get(&output.id).map(Rc::as_ref);
            let conversion_slot = resources.conversion_slots[index];
            let descriptor = native.outputs.descriptor(output.id).expect("validated native output");
            let admission_begin = recorder.and_then(Recorder::stamp);
            let admission = native
                .outputs
                .admit(output.id, context, descriptor, token, attempt, demand);
            let mut consumer_api = None;
            let mut window_present = None;
            let mut publication_queue = None;
            let mut conversion_reused = false;
            let (conversion, delivery, outcome, spout_image) = match admission {
                Err(super::outputs::Delivery::Busy) if attempt == Admission::Poll => {
                    return Attempt::DeferredWindow;
                }
                Err(outcome) => (
                    None,
                    recorder.and_then(|recorder| recorder.interval(admission_begin)),
                    outcome,
                    None,
                ),
                Ok(mut admitted) => {
                    let source = &resources.textures[&output.source];
                    let written = |id| resources.textures[&id].last_write.get();
                    let mut cache = resources.render_cache.borrow_mut();
                    conversion_reused = converted.is_some_and(|target| {
                        !cache.needs_conversion(conversion_slot, target.last_write.get(), written)
                    });
                    let conversion = if conversion_reused {
                        None
                    } else {
                        let conversion_begin = recorder.and_then(Recorder::stamp);
                        // Persistent conversion targets can reuse pixels. Window back buffers
                        // still draw on each admitted Present, independently of source cadence.
                        let target = admitted.render_target(converted);
                        let filter = if source.descriptor.extent == target.descriptor.extent {
                            SampleFilter::Nearest
                        } else {
                            SampleFilter::Linear
                        };
                        let span = passes.and_then(|p| p.span(context, GpuWork::Convert(output.id, output.source)));
                        pipeline.draw(context, source, None, target, 1.0, BlendMode::Normal, filter);
                        drop(span);
                        if let Some(target) = converted {
                            target.last_write.set(Some(token));
                            cache.converted(conversion_slot, token, written);
                        }
                        recorder.and_then(|recorder| recorder.interval(conversion_begin))
                    };
                    drop(cache);
                    #[cfg(all(test, feature = "qualification"))]
                    if let Some(tap) = &mut native.copy_tap
                        && let Some(converted) = converted
                    {
                        let input = &resources.textures[&plan.external_textures()[0].id];
                        tap.record(context, input, converted, token);
                    }
                    let delivery_begin = recorder.and_then(Recorder::stamp);
                    let span = passes.and_then(|p| p.span(context, GpuWork::Deliver(output.id, output.source)));
                    let delivered = admitted.deliver(
                        converted,
                        recorder,
                        &mut consumer_api,
                        context,
                        resources.generation.identity,
                    );
                    drop(span);
                    window_present = delivered.window_present;
                    publication_queue = delivered.publication_queue;
                    let delivery = recorder.and_then(|recorder| recorder.interval(delivery_begin));
                    (conversion, delivery, delivered.outcome, delivered.spout_image)
                }
            };
            if native.outputs.is_window(output.id) {
                presentation.window_retry(index, outcome == super::outputs::Delivery::Busy);
            }
            if outcome == super::outputs::Delivery::Accepted {
                presentation.accepted(index);
                for placement in &resources.presented_regions[&output.id] {
                    placement.mark_presented(output.id, token);
                }
            }
            if let Some(recorder) = recorder {
                recorder.push(DiagnosticEvent::Output(OutputTrace {
                    token,
                    output: output.id,
                    conversion,
                    conversion_reused,
                    delivery,
                    consumer_api,
                    outcome: outcome.into(),
                    spout_image,
                    window_present,
                    publication_queue,
                }));
            }
            Attempt::Complete
        });
        drop(gpu);
        let completion_begin = recorder.and_then(Recorder::stamp);
        drop(submission);
        let completion = recorder.and_then(|recorder| recorder.interval(completion_begin));
        self.control
            .update(|state| state.submitted = state.submitted.saturating_add(1));
        let removed = native.device.removed();
        if !removed {
            pipeline.submitted(time);
        }
        if let Some(cpu) = cpu {
            let measured = cpu.finish();
            recorder.unwrap().push(DiagnosticEvent::FrameCpu(FrameCpuTrace {
                rendered_passes: pass_work.rendered,
                reused_passes: pass_work.reused,
                generation: resources.generation,
                token,
                wall: measured.wall,
                thread_cpu: measured.thread_cpu,
                inputs,
                render,
                completion,
            }));
        }
        if removed {
            self.control.withdraw_shared_texture_target();
            return Err(BackendError::DeviceLost);
        }
        Ok(())
    }

    fn observe_completion(&mut self) -> Result<CompletionToken, BackendError> {
        let native = self.native.as_mut().ok_or(BackendError::DeviceLost)?;
        if native.device.removed() {
            self.control.withdraw_shared_texture_target();
            return Err(BackendError::DeviceLost);
        }
        let completed = native
            .completion
            .completed(&native.device, self.generation)
            .map_err(|_| {
                if native.device.removed() {
                    self.control.withdraw_shared_texture_target();
                    BackendError::DeviceLost
                } else {
                    BackendError::SubmissionFailed
                }
            })?;
        #[cfg(all(test, feature = "qualification"))]
        let completed = self.control.completion_gate.observe(completed);
        native.inputs.retire(completed.serial);
        native.gpu_uses.retain(|(serial, _)| *serial > completed.serial);
        if !native.quiesced {
            native.outputs.poll_readbacks(&native.device.context, completed);
        }
        native.outputs.retire(completed.serial);
        if let Some(timing) = &mut native.timing {
            timing.poll(&native.device.context, completed);
        }
        Ok(completed)
    }

    fn wait_native_completion(&mut self, timeout: Duration) -> Result<(), BackendError> {
        self.completion()?;
        std::thread::sleep(timeout.min(Duration::from_millis(20)));
        Ok(())
    }

    fn reset_native(&mut self, device: DeviceGeneration) -> Result<(), BackendError> {
        self.control.withdraw_shared_texture_target();
        // SAFETY: metadata query on this worker's retained old device, before its destruction.
        #[cfg(all(test, feature = "qualification"))]
        if let Some(native) = &self.native
            && let Err(error) = unsafe { native.device.device.GetDeviceRemovedReason() }
        {
            self.control.completion_gate.removed(self.generation, error.code().0);
        }
        // Core calls only after confirmed removal and old generation disposal. The baseline
        // reservation survives this destruction/recreation, including unsuccessful attempts.
        self.close_diagnostics();
        self.native = None;
        self.generation = device;
        self.allocate()
    }
}

impl Drop for D3d11Backend {
    fn drop(&mut self) {
        self.control.withdraw_shared_texture_target();
        if let Some(request) = self.control.topology.take() {
            let _ = request
                .result
                .send(Err("The native renderer stopped during the output update".into()));
        }
        self.close_diagnostics();
        self.native = None;
        self.control.clear_outputs();
        self.control.update(|state| {
            state.initialized = false;
            state.adapter = None;
            state.device = None;
        });
    }
}

fn initialization_error(error: HRESULT) -> BackendError {
    match error {
        DXGI_ERROR_INVALID_CALL | DXGI_ERROR_UNSUPPORTED | E_INVALIDARG | E_NOINTERFACE => {
            BackendError::UnsupportedInitialization
        }
        // Missing selected hardware and transient driver/allocation failures can recover on
        // the same admitted baseline. No initialization HRESULT establishes device loss.
        _ => BackendError::AllocationFailed,
    }
}

fn bytes(descriptor: TextureDescriptor) -> Result<u64, BackendError> {
    descriptor.byte_len().map_err(|_| BackendError::ResourceSizeOverflow)
}

#[cfg(test)]
pub(in crate::native) mod tests;
