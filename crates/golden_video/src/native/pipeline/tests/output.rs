use super::*;
use crate::native::tests::pixels::readback;

#[test]
#[ignore = "requires explicitly available Windows hardware D3D11"]
fn hardware_linear_premultiplied_samples_keep_exact_half_float_rgb() {
    use crate::native::tests::pixels::readback_raw;
    let descriptor = TextureDescriptor {
        extent: Extent2D::new(8, 8).unwrap(),
        format: PixelFormat::Rgba16Float,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    // Include soft edges with very low coverage and an HDR component.
    let values: [u16; 8] = [0x0000, 0x0013, 0x1bf8, 0x2d27, 0x310b, 0x3667, 0x3883, 0x3c00];
    let mut expected = Vec::new();
    let mut bytes = Vec::new();
    for alpha in values {
        for component in values {
            let pixel = [component, alpha.min(component), alpha, alpha];
            bytes.extend(pixel.into_iter().flat_map(u16::to_le_bytes));
            let stored = if alpha == 0 { [0; 4] } else { pixel };
            expected.extend(stored.into_iter().flat_map(u16::to_le_bytes));
        }
    }
    let image = crate::image::ImageData::new(descriptor, bytes).unwrap();
    for adapter in adapters().unwrap().into_iter().filter(|adapter| !adapter.software) {
        let gpu = Device::new(adapter.id).unwrap();
        let pipeline = Pipeline::new(&gpu.device).unwrap();
        let source = Texture::from_image(&gpu.device, &image).unwrap();
        let target = Texture::new(&gpu.device, descriptor).unwrap();
        for filter in [SampleFilter::Nearest, SampleFilter::Linear] {
            pipeline.draw(
                &gpu.context,
                &source,
                None,
                (&target).into(),
                1.0,
                BlendMode::Normal,
                filter,
            );
            let actual = readback_raw::<8>(&gpu, &target);
            assert_eq!(actual.as_flattened(), &expected, "{} {filter:?}", adapter.description);
        }
        eprintln!("Exact linear premultiplied samples on {}", adapter.description);
    }
}

#[test]
#[ignore = "requires explicitly available Windows hardware D3D11"]
fn hardware_straight_srgb_output_matches_generic_color_and_alpha() {
    let extent = Extent2D::new(8, 8).unwrap();
    let descriptor = TextureDescriptor {
        extent,
        format: PixelFormat::Rgba8Unorm,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let levels = [0, 1, 5, 17, 69, 113, 210, 255];
    let pixels = levels
        .into_iter()
        .flat_map(|alpha| {
            (0..levels.len()).flat_map(move |x| {
                let channel =
                    |offset| ((u16::from(levels[(x + offset) % levels.len()]) * u16::from(alpha)) / 255) as u8;
                [channel(0), channel(3), channel(5), alpha]
            })
        })
        .collect();
    let image = crate::image::ImageData::new(descriptor, pixels).unwrap();
    let float_descriptor = TextureDescriptor {
        format: PixelFormat::Rgba16Float,
        ..descriptor
    };
    // Include a subnormal, shadow levels, partial alpha and overbright premultiplied RGB.
    let half: [u16; 8] = [0x0000, 0x0008, 0x1400, 0x1c00, 0x2400, 0x3800, 0x3c00, 0x4000];
    let wide_pixels = (0..8)
        .flat_map(|y| {
            (0..8).flat_map(move |x| {
                [half[x], half[(x + 3) % 8], half[(x + 5) % 8], half[y].min(0x3c00)]
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
            })
        })
        .collect();
    let float_image = crate::image::ImageData::new(float_descriptor, wide_pixels).unwrap();
    for adapter in adapters().unwrap().into_iter().filter(|adapter| !adapter.software) {
        let gpu = Device::new(adapter.id).unwrap();
        let mut pipeline = Pipeline::new(&gpu.device).unwrap();
        let specialized = pipeline.straight_srgb_pixel.clone();
        for image in [&image, &float_image] {
            let source = Texture::from_image(&gpu.device, image).unwrap();
            for format in [PixelFormat::Rgba8Unorm, PixelFormat::Bgra8Unorm] {
                let target = Texture::new(
                    &gpu.device,
                    TextureDescriptor {
                        format,
                        color_encoding: ColorEncoding::Srgb,
                        alpha_mode: AlphaMode::Straight,
                        ..descriptor
                    },
                )
                .unwrap();
                let draw = |pipeline: &Pipeline| {
                    pipeline.draw(
                        &gpu.context,
                        &source,
                        None,
                        (&target).into(),
                        1.0,
                        BlendMode::Normal,
                        SampleFilter::Nearest,
                    );
                    readback(&gpu, &target)
                };
                pipeline.straight_srgb_pixel = pipeline.pixel.clone();
                let expected = draw(&pipeline);
                pipeline.straight_srgb_pixel = specialized.clone();
                let actual = draw(&pipeline);
                assert!(
                    actual == expected,
                    "{}: {:?} to straight sRGB {format:?} color and alpha",
                    adapter.description,
                    image.descriptor().format,
                );
            }
        }
        eprintln!("Exact straight sRGB output on {}", adapter.description);
    }
}
