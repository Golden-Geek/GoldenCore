use crate::image::ImageData;
use crate::plan::SampleFilter;
use crate::runtime::backend::BackendError;
use crate::{AlphaMode, ColorEncoding, Extent2D, PixelFormat, TextureDescriptor};

use super::pipeline::{self, Pipelines};

pub(super) struct Upload {
    texture: ImageTexture,
    staging: wgpu::Buffer,
}

impl Upload {
    pub fn new(gpu: &wgpu::Device, pipelines: &Pipelines, image: &ImageData) -> Result<Self, BackendError> {
        let staging = ImageTexture::prepare(gpu, image)?;
        let texture = ImageTexture::new(gpu, pipelines, image.descriptor());
        Ok(Self { texture, staging })
    }

    pub fn view(&self) -> &wgpu::TextureView {
        self.texture.view()
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, pipelines: &Pipelines) {
        self.texture.encode(encoder, pipelines, Some(&self.staging));
    }
}

pub(super) struct ImageTexture {
    descriptor: TextureDescriptor,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    premultiply: Option<wgpu::BindGroup>,
}

impl ImageTexture {
    pub const DATA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
    pub const DATA_USAGES: wgpu::TextureUsages =
        wgpu::TextureUsages::COPY_DST.union(wgpu::TextureUsages::TEXTURE_BINDING);

    pub fn accepts(descriptor: TextureDescriptor) -> bool {
        Self::is_data(descriptor)
            || (descriptor.format == PixelFormat::Rgba8Unorm
                && descriptor.color_encoding == ColorEncoding::Srgb
                && descriptor.alpha_mode == AlphaMode::Straight)
    }

    pub fn is_data(descriptor: TextureDescriptor) -> bool {
        descriptor.format == PixelFormat::Rgba32Float
            && descriptor.color_encoding == ColorEncoding::Linear
            && descriptor.alpha_mode == AlphaMode::Opaque
    }

    pub fn staging_bytes(descriptor: TextureDescriptor) -> u64 {
        u64::from(upload_pitch(descriptor)) * u64::from(descriptor.extent.height())
    }

    pub fn resource_bytes(descriptor: TextureDescriptor, uploads_in_flight: u64) -> u64 {
        let extent = descriptor.extent;
        // Straight sRGBA8 input plus a filterable, premultiplied linear RGBA16F texture.
        let texel_bytes = if Self::is_data(descriptor) { 16 } else { 12 };
        Self::staging_bytes(descriptor) * uploads_in_flight
            + u64::from(extent.width()) * u64::from(extent.height()) * texel_bytes
    }

    pub fn prepare(gpu: &wgpu::Device, image: &ImageData) -> Result<wgpu::Buffer, BackendError> {
        let descriptor = image.descriptor();
        let staging = pipeline::upload_buffer(gpu, "Golden Video image upload", Self::staging_bytes(descriptor));
        {
            let mut mapped = staging
                .get_mapped_range_mut(..)
                .map_err(|_| BackendError::AllocationFailed)?;
            let row_bytes = descriptor.extent.width() as usize * descriptor.format.bytes_per_pixel() as usize;
            let pitch = upload_pitch(descriptor) as usize;
            for (row, source) in image.pixels().chunks_exact(row_bytes).enumerate() {
                let offset = row * pitch;
                mapped.slice(offset..offset + row_bytes).copy_from_slice(source);
            }
        }
        staging.unmap();
        Ok(staging)
    }

    pub fn new(gpu: &wgpu::Device, pipelines: &Pipelines, descriptor: TextureDescriptor) -> Self {
        let extent = descriptor.extent;
        if Self::is_data(descriptor) {
            // Procedural textures carry four independent floats, including the fourth component.
            let texture = gpu.create_texture(&wgpu::TextureDescriptor {
                label: Some("Golden Video procedural data"),
                size: pipeline::size(extent),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: Self::DATA_FORMAT,
                usage: Self::DATA_USAGES,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            return Self {
                descriptor,
                texture,
                view,
                premultiply: None,
            };
        }
        let encoded = gpu.create_texture(&wgpu::TextureDescriptor {
            label: Some("Golden Video straight sRGBA8 image"),
            size: pipeline::size(extent),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let source = pipelines.bind(
            gpu,
            &encoded.create_view(&wgpu::TextureViewDescriptor::default()),
            SampleFilter::Nearest,
        );
        let linear = pipeline::texture(
            gpu,
            extent,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        )
        .create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            descriptor,
            texture: encoded,
            view: linear,
            premultiply: Some(source),
        }
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn prepare_clear(&self, gpu: &wgpu::Device) -> Option<wgpu::Buffer> {
        // Copy zeroes into data textures so they can be sampled on adapters
        // that cannot use their format as a color attachment.
        Self::is_data(self.descriptor).then(|| {
            gpu.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Golden Video procedural data clear"),
                size: Self::staging_bytes(self.descriptor),
                usage: wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        })
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, pipelines: &Pipelines, staging: Option<&wgpu::Buffer>) {
        let Some(staging) = staging else {
            pipeline::clear(encoder, &self.view, wgpu::Color::TRANSPARENT);
            return;
        };
        copy_rows(
            encoder,
            staging,
            &self.texture,
            self.descriptor.extent,
            upload_pitch(self.descriptor),
        );
        if let Some(source) = &self.premultiply {
            pipeline::sample(encoder, &self.view, &pipelines.premultiply, source);
        }
    }
}

pub(super) fn copy_staged(
    encoder: &mut wgpu::CommandEncoder,
    staging: &wgpu::Buffer,
    texture: &wgpu::Texture,
    extent: Extent2D,
) {
    copy_rows(encoder, staging, texture, extent, row_pitch(extent));
}

fn copy_rows(
    encoder: &mut wgpu::CommandEncoder,
    staging: &wgpu::Buffer,
    texture: &wgpu::Texture,
    extent: Extent2D,
    pitch: u32,
) {
    encoder.copy_buffer_to_texture(
        wgpu::TexelCopyBufferInfo {
            buffer: staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        texture.as_image_copy(),
        pipeline::size(extent),
    );
}

pub(super) fn row_pitch(extent: Extent2D) -> u32 {
    (extent.width() * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

fn upload_pitch(descriptor: TextureDescriptor) -> u32 {
    (descriptor.extent.width() * descriptor.format.bytes_per_pixel() as u32)
        .next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}
