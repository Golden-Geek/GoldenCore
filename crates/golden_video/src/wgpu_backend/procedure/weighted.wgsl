@group(0) @binding(0) var weighted_color: texture_2d<f32>;
@group(0) @binding(1) var optical_depth: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    return vec4f(select(-1.0, 3.0, id == 1u), select(-1.0, 3.0, id == 2u), 0.0, 1.0);
}

@fragment
fn resolve(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = vec2i(position.xy);
    let sum = min(textureLoad(weighted_color, pixel, 0), vec4f(65504.0));
    if sum.a <= 0.0 { return vec4f(0.0); }
    let alpha = saturate(1.0 - exp2(-textureLoad(optical_depth, pixel, 0).r));
    return vec4f(min(sum.rgb / sum.a, vec3f(65504.0)) * alpha, alpha);
}
