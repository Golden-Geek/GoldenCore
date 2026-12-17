use super::*;
use crate::compute::{ComputeDefinition, ComputeFormat, ComputePass};
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn a_retired_live_uniform_uploads_neutral_once() {
    let pass = ComputePass {
        entry: "draw".into(),
        workgroups: [1, 1, 1],
        bindings: [(0, 0), (1, 1)].into(),
    };
    let program = ComputeProgram::compile(
        "@group(0) @binding(0) var<uniform> pen: vec4f;
         @group(0) @binding(1) var output: texture_storage_2d<rgba8unorm, write>;
         @compute @workgroup_size(1) fn draw() { textureStore(output, vec2i(0), pen); }",
        ComputeDefinition {
            resources: vec![
                ComputeResource::UniformBuffer { bytes: 16 },
                ComputeResource::Texture {
                    width: 1,
                    height: 1,
                    format: ComputeFormat::Rgba8Unorm,
                },
            ],
            reset: vec![pass.clone()],
            step: vec![pass],
        },
        20,
    )
    .unwrap();
    let mut invocation = ComputeInvocation::new(program, 1).unwrap();
    let input = LiveUniform::new(16).unwrap();
    invocation.set_live_uniform(0, input.clone()).unwrap();

    let active = Arc::new(AtomicBool::new(true));
    let lease = active.clone();
    input
        .publish_while(vec![7; 16], move || lease.load(Ordering::Acquire))
        .unwrap();
    let mut uniforms = UniformState::default();
    let mut uploads = Vec::new();
    let mut tick = || {
        uniforms.update(&invocation, |index, bytes| {
            assert_eq!(index, 0);
            uploads.push(bytes.to_vec());
        })
    };
    assert!(tick());
    assert!(!tick());
    active.store(false, Ordering::Release);
    assert!(tick());
    assert!(!tick());
    assert_eq!(uploads, [vec![7; 16], vec![0; 16]]);
}
