use std::os::unix::fs::{FileTypeExt, MetadataExt};

use ash::{ext, vk};
use wgpu::hal::{self, api::Vulkan};

use crate::PixelFormat;
use crate::plan::SampleFilter;
use crate::runtime::DeviceGeneration;
use crate::runtime::backend::BackendError;
use crate::web::dma_buf::Image;

use super::pipeline::{self, Pipelines};
use super::web_frames::{DeviceBinding, DeviceStatus, Update};

/// The exact DRM device used by a live portable renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufAdapter {
    /// Minor number of `/dev/dri/renderD*` used for shared texture allocation.
    pub render_node: u16,
    /// Invalidate browser exports when the render device changes, even on the same render node.
    pub generation: DeviceGeneration,
}

/// Live DMA-BUF capability and adapter binding.
pub type DmaBufStatus = DeviceStatus<DmaBufAdapter>;

/// Optional status supplied to the renderer and read by the browser host.
pub type DmaBufDevice = DeviceBinding<DmaBufAdapter>;

pub(super) fn open(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Option<(wgpu::Device, wgpu::Queue, u16)> {
    let features = descriptor.required_features | wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF;
    if !adapter.features().contains(features) {
        return None;
    }
    let (device, render_node) = {
        // SAFETY: the HAL adapter is borrowed for the physical properties query and device open.
        let hal = unsafe { adapter.as_hal::<Vulkan>() }?;
        let capabilities = hal.physical_device_capabilities();
        if !capabilities.supports_extension(ext::physical_device_drm::NAME)
            || !capabilities.supports_extension(ext::queue_family_foreign::NAME)
        {
            return None;
        }
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
        let render_node = unsafe {
            hal.shared_instance()
                .raw_instance()
                .get_physical_device_properties2(hal.raw_physical_device(), &mut properties);
            render_node(&drm)
        }?;
        let device = unsafe {
            hal.open_with_callback(
                features,
                &descriptor.required_limits,
                &descriptor.memory_hints,
                Some(Box::new(|args| {
                    args.extensions.push(ext::queue_family_foreign::NAME);
                })),
            )
        }
        .inspect_err(|error| eprintln!("[golden-video] Vulkan DMA-BUF device: {error}"))
        .ok()?;
        (device, render_node)
    };
    let descriptor = wgpu::DeviceDescriptor {
        required_features: features,
        ..descriptor.clone()
    };
    // SAFETY: the HAL device was opened above using the same adapter, features and limits.
    let (device, queue) = unsafe { adapter.create_device_from_hal::<Vulkan>(device, &descriptor) }
        .inspect_err(|error| eprintln!("[golden-video] wgpu DMA-BUF device: {error}"))
        .ok()?;
    Some((device, queue, render_node))
}

fn render_node(drm: &vk::PhysicalDeviceDrmPropertiesEXT<'_>) -> Option<u16> {
    if drm.has_render != vk::TRUE || drm.render_minor < 128 {
        return None;
    }
    let minor = u16::try_from(drm.render_minor).ok()?;
    let major = u32::try_from(drm.render_major).ok()?;
    let node = std::fs::metadata(format!("/dev/dri/renderD{minor}")).ok()?;
    (node.file_type().is_char_device()
        && rustix::fs::major(node.rdev()) == major
        && rustix::fs::minor(node.rdev()) == u32::from(minor))
    .then_some(minor)
}

pub(super) struct NativeFrame {
    image: vk::Image,
    pub source: wgpu::BindGroup,
}

pub(super) fn import(gpu: &wgpu::Device, pipelines: &Pipelines, image: &Image) -> Result<NativeFrame, String> {
    let layout = image.descriptor();
    let format = match layout.format {
        PixelFormat::Bgra8Unorm => wgpu::TextureFormat::Bgra8Unorm,
        PixelFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        _ => return Err("invalid browser image pixel format".into()),
    };
    let size = pipeline::size(layout.extent);
    let desc = wgpu::TextureDescriptor {
        label: Some("Golden Video browser DMA-BUF"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    let (raw, hal_texture) = {
        // SAFETY: the HAL handle is borrowed for the capability query and one bounded import.
        let hal = unsafe { gpu.as_hal::<Vulkan>() }.ok_or("no Vulkan device")?;
        let (plane, fd) = image.planes().next().ok_or("missing browser DMA-BUF plane")?;
        check_image(&hal, image, format)?;
        let fd = fd.try_clone_to_owned().map_err(|error| error.to_string())?;
        let hal_desc = hal::TextureDescriptor {
            label: desc.label,
            size,
            mip_level_count: desc.mip_level_count,
            sample_count: desc.sample_count,
            dimension: desc.dimension,
            format,
            usage: wgpu::TextureUses::RESOURCE,
            memory_flags: hal::MemoryFlags::empty(),
            view_formats: vec![],
        };
        // SAFETY: the producer offers its finished texture with exact DRM plane layout, and the
        // physical device has confirmed importable sampling for this format and modifier.
        let texture =
            unsafe { hal.texture_from_dmabuf_fd(fd, &hal_desc, image.modifier(), plane.pitch.into(), plane.offset) }
                .map_err(|error| error.to_string())?;
        (unsafe { texture.raw_handle() }, texture)
    };
    // The external image is in GENERAL. The raw encoder acquires queue ownership without a
    // layout change, then wgpu transitions from GENERAL to its sampled layout. The initial
    // storage-read state describes only the Vulkan layout and access, not a permitted binding.
    // SAFETY: the imported image is initialized, matches desc and is never used before acquire.
    let texture =
        unsafe { gpu.create_texture_from_hal::<Vulkan>(hal_texture, &desc, wgpu::TextureUses::STORAGE_READ_ONLY) };
    let source = pipelines.bind(gpu, &texture.create_view(&Default::default()), SampleFilter::Nearest);
    Ok(NativeFrame { image: raw, source })
}

fn check_image(device: &hal::vulkan::Device, image: &Image, format: wgpu::TextureFormat) -> Result<(), String> {
    let mut modifier = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(image.modifier())
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let format = match format {
        wgpu::TextureFormat::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
        wgpu::TextureFormat::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        _ => unreachable!("browser DMA-BUF format"),
    };
    let query = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::SAMPLED)
        .push_next(&mut modifier)
        .push_next(&mut external);
    let mut importable = vk::ExternalImageFormatProperties::default();
    let mut properties = vk::ImageFormatProperties2::default().push_next(&mut importable);
    // SAFETY: the Vulkan device and its instance are live, and query's chained structures are local.
    unsafe {
        device
            .shared_instance()
            .raw_instance()
            .get_physical_device_image_format_properties2(device.raw_physical_device(), &query, &mut properties)
    }
    .map_err(|error| {
        format!(
            "sampled Vulkan image format {format:?}, modifier {:#x}: {error}",
            image.modifier()
        )
    })?;
    let extent = image.descriptor().extent;
    let max = properties.image_format_properties.max_extent;
    if extent.width() > max.width
        || extent.height() > max.height
        || !importable
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
    {
        return Err("DMA-BUF exceeds the GPU's sampled image format limits".into());
    }
    Ok(())
}

pub(super) fn transfers(
    gpu: &wgpu::Device,
    updates: &[Option<Update>],
) -> Result<Option<(wgpu::CommandBuffer, wgpu::CommandEncoder)>, BackendError> {
    let mut acquire = Vec::new();
    let mut release = Vec::new();
    if !updates.iter().flatten().any(|update| update.imported.is_some()) {
        return Ok(None);
    }
    // SAFETY: successful imports came from this Vulkan device, and both encoders are raw-only.
    let hal = unsafe { gpu.as_hal::<Vulkan>() }.ok_or(BackendError::DeviceLost)?;
    let family = hal.queue_family_index();
    for imported in updates.iter().flatten().filter_map(|update| update.imported.as_ref()) {
        let barrier = vk::ImageMemoryBarrier::default()
            .image(imported.native.image)
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            });
        acquire.push(
            barrier
                .dst_access_mask(vk::AccessFlags::MEMORY_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .dst_queue_family_index(family),
        );
        release.push(
            barrier
                .src_access_mask(vk::AccessFlags::SHADER_READ)
                .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT),
        );
    }
    let encode = |images: &[_], from, to| {
        let mut encoder = gpu.create_command_encoder(&Default::default());
        // SAFETY: every acquired image belongs to this device, is held through submission and
        // stays leased to the renderer through completion of the matching release barrier.
        unsafe {
            encoder.as_hal_mut::<Vulkan, _, _>(|encoder| {
                let raw = encoder.ok_or(BackendError::AllocationFailed)?.raw_handle();
                hal.raw_device()
                    .cmd_pipeline_barrier(raw, from, to, vk::DependencyFlags::empty(), &[], &[], images);
                Ok(())
            })?;
        }
        Ok::<_, BackendError>(encoder)
    };
    let acquire = encode(
        &acquire,
        vk::PipelineStageFlags::TOP_OF_PIPE,
        vk::PipelineStageFlags::ALL_COMMANDS,
    )?;
    let release = encode(
        &release,
        vk::PipelineStageFlags::FRAGMENT_SHADER,
        vk::PipelineStageFlags::BOTTOM_OF_PIPE,
    )?;
    Ok(Some((acquire.finish(), release)))
}
