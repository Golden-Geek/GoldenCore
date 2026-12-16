@group(0) @binding(0) var<storage, read_write> state: array<u32>;
@group(0) @binding(1) var output: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(1)
fn initialize() {
    state[0] = 1u;
    textureStore(output, vec2<i32>(0), vec4<f32>(0.0625, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(1)
fn advance() {
    let value = state[0] + 1u;
    state[0] = value;
    textureStore(output, vec2<i32>(0), vec4<f32>(f32(value) * 0.0625, 0.0, 0.0, 1.0));
}
