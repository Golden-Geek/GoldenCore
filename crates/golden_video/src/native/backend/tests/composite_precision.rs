use crate::{
    AlphaMode, ColorEncoding, Extent2D, LinearColor, Opacity, OutputId, PassId, PixelFormat, TextureDescriptor,
    TextureId,
    plan::{BlendMode, Layer, PlanLimits, PlanOutput, RenderOperation, RenderPass, RenderPlan, SampleFilter},
};

#[test]
fn float_normal_and_additive_light_blend_without_scratch_but_multiply_keeps_it() {
    let descriptor = TextureDescriptor {
        extent: Extent2D::new(8, 8).unwrap(),
        format: PixelFormat::Rgba16Float,
        color_encoding: ColorEncoding::Linear,
        alpha_mode: AlphaMode::Premultiplied,
    };
    let source = TextureId::new(1).unwrap();
    let target = TextureId::new(2).unwrap();
    for (mode, expected) in [
        (BlendMode::Normal, None),
        (BlendMode::AdditiveLight, None),
        (BlendMode::Multiply, Some(descriptor)),
        (BlendMode::Add, Some(descriptor)),
    ] {
        let passes = vec![
            RenderPass {
                id: PassId::new(1).unwrap(),
                output: source,
                descriptor,
                operation: RenderOperation::Clear(LinearColor::TRANSPARENT),
            },
            RenderPass {
                id: PassId::new(2).unwrap(),
                output: target,
                descriptor,
                operation: RenderOperation::Composite {
                    layers: [BlendMode::Normal, mode]
                        .into_iter()
                        .map(|blend| Layer {
                            source: source.into(),
                            opacity: Opacity::new(0.5).unwrap(),
                            opacity_envelope: None,
                            blend,
                            filter: SampleFilter::Linear,
                            mapping: None,
                        })
                        .collect(),
                },
            },
        ];
        let limits = PlanLimits {
            max_passes: 2,
            max_external_textures: 0,
            max_outputs: 1,
            max_dependencies: 4,
            max_texture_dimension: 8,
            max_texture_bytes: 1024,
        };
        let plan = RenderPlan {
            passes,
            outputs: vec![PlanOutput {
                id: OutputId::new(1).unwrap(),
                source: target,
            }],
            ..Default::default()
        }
        .compile(&limits)
        .unwrap();
        let pass = plan.passes().iter().find(|pass| pass.output == target).unwrap();
        assert_eq!(super::super::resources::composite_scratch(&plan, pass), expected);
    }
}
