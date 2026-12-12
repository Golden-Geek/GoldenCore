use crate::plan::canvas::{TextSource, packet::PatternParameters};
use crate::plan::{CanvasPattern, CanvasShape, Pattern, SampleFilter};
use crate::runtime::backend::BackendError;
use crate::{AlphaMode, ColorEncoding, PixelFormat, TextureDescriptor, image::ImageData};
use golden_time::TimeSnapshot;
use wgpu::util::DeviceExt;

use super::{image, pipeline};

pub(super) const PACKET_BYTES: u64 = size_of::<PatternParameters>() as u64;

pub(super) fn supports(pattern: &Pattern) -> bool {
    let Pattern::Canvas(canvas) = pattern else { return true };
    canvas.primitives().iter().all(|primitive| {
        primitive
            .text
            .as_ref()
            .is_none_or(|text| !matches!(text.source, TextSource::LocalTime | TextSource::FrameRate))
    })
}

pub(super) fn pattern_bytes(pattern: &Pattern, max_in_flight: u64) -> u64 {
    PACKET_BYTES * (1 + if animated(pattern) { max_in_flight } else { 0 })
}

fn animated(pattern: &Pattern) -> bool {
    matches!(pattern, Pattern::Canvas(canvas) if canvas.primitives().iter().any(|primitive| {
        primitive.shape != CanvasShape::Text && primitive.paint.rainbow.is_some()
    }))
}

pub(super) fn flags(descriptor: Option<TextureDescriptor>, filter: SampleFilter) -> u32 {
    let filter = u32::from(filter == SampleFilter::Linear) << 3;
    descriptor.map_or(0, |descriptor| {
        filter
            | u32::from(descriptor.color_encoding == ColorEncoding::Srgb)
            | (u32::from(descriptor.alpha_mode == AlphaMode::Premultiplied) << 1)
            | (u32::from(descriptor.alpha_mode == AlphaMode::Opaque) << 2)
    })
}

pub(super) struct PatternDraw {
    pub buffer: wgpu::Buffer,
    animation: Option<CanvasPattern>,
}

impl PatternDraw {
    pub fn new(device: &wgpu::Device, pattern: &Pattern) -> Self {
        let data = PatternParameters::pack(pattern, false, |_| b"");
        let animation = match pattern {
            Pattern::Canvas(canvas) if animated(pattern) => Some(canvas.clone()),
            _ => None,
        };
        let usage = if animation.is_some() {
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST
        } else {
            wgpu::BufferUsages::UNIFORM
        };
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Golden Video canvas pattern"),
            contents: data.as_bytes(),
            usage,
        });
        Self { buffer, animation }
    }

    pub fn update(&self, queue: &wgpu::Queue, now: TimeSnapshot) {
        if let Some(mut canvas) = self.animation.clone() {
            canvas.sample_time(now);
            let data = PatternParameters::pack(&Pattern::Canvas(canvas), false, |_| b"");
            queue.write_buffer(&self.buffer, 0, data.as_bytes());
        }
    }
}

pub(super) struct CanvasUpload {
    texture: wgpu::Texture,
    extent: crate::Extent2D,
    staging: wgpu::Buffer,
}

impl CanvasUpload {
    pub fn resource_bytes(descriptor: TextureDescriptor) -> u64 {
        Self::staging_bytes(descriptor)
            + u64::from(descriptor.extent.width()) * u64::from(descriptor.extent.height()) * 4
    }

    pub fn staging_bytes(descriptor: TextureDescriptor) -> u64 {
        u64::from(image::row_pitch(descriptor.extent)) * u64::from(descriptor.extent.height())
    }

    pub fn new(device: &wgpu::Device, image: &ImageData) -> Result<Self, BackendError> {
        let descriptor = image.descriptor();
        let extent = descriptor.extent;
        let format = match descriptor.format {
            PixelFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
            PixelFormat::Bgra8Unorm => wgpu::TextureFormat::Bgra8Unorm,
            _ => return Err(BackendError::UnsupportedPlan),
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Golden Video canvas bitmap"),
            size: pipeline::size(extent),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        Ok(Self {
            texture,
            extent,
            staging: image::ImageTexture::prepare(device, image)?,
        })
    }

    pub fn view(&self) -> wgpu::TextureView {
        self.texture.create_view(&Default::default())
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        image::copy_staged(encoder, &self.staging, &self.texture, self.extent);
    }
}
