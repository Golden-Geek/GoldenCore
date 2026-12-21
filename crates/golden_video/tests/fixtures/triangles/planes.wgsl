@group(0) @binding(0) var<uniform> frame: array<vec4f, 3>;
@group(0) @binding(1) var<storage, read_write> planes: array<vec4f>;
@group(0) @binding(2) var<storage, read> geometry: array<vec4f>;

@compute @workgroup_size(64)
fn advance(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= u32(frame[1].x) { return; }
    // Draw the near plane first. A painter's algorithm would completely hide it.
    planes[id.x] = select(vec4f(0, 1, 0, 0.75), vec4f(1, 0, 0, 0.25), id.x == 0u);
}

struct Output {
    @builtin(position) clip: vec4f,
    @location(0) color: vec3f,
}

@vertex
fn vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) index: u32) -> Output {
    let point = array<vec2f, 3>(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    let plane = geometry[index];
    let limit = select(1.0, 0.25, index == 0u);
    return Output(vec4f(point[corner] * limit, plane.w, 1), plane.xyz);
}

@fragment
fn pixel(in: Output) -> @location(0) vec4f {
    let extent = frame[0].xy;
    if frame[2].x > 0.5 { return vec4f(vec3f(in.clip.z), 1); }
    return vec4f(in.color * select(0.0, 1.0, extent.x > extent.y), 1);
}
