@group(0) @binding(0) var<uniform> frame: array<vec4f, 2>;
@group(0) @binding(1) var<storage, read_write> depths: array<f32>;
@group(0) @binding(2) var<storage, read> geometry: array<f32>;
@group(0) @binding(20) var picture: texture_2d<f32>;

@compute @workgroup_size(64)
fn advance(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= u32(frame[1].x) { return; }
    depths[id.x] = 0.4;
}

@vertex
fn vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) index: u32) -> @builtin(position) vec4f {
    let points = array<vec2f, 3>(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(points[corner], geometry[index], 1);
}

@fragment
fn pixel() -> @location(0) vec4f {
    let size = textureDimensions(picture);
    return textureLoad(picture, vec2i(size) - vec2i(1), 0);
}
