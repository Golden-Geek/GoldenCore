struct Tile { center: vec4f, diffuse: vec4f }
@group(0) @binding(0) var<uniform> settings: array<vec4f, 4>;
@group(0) @binding(1) var<storage, read_write> tiles: array<Tile>;
@group(0) @binding(2) var<storage, read> layout_data: array<Tile>;
@group(0) @binding(3) var source: texture_2d<f32>;

@compute @workgroup_size(64)
fn advance(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= u32(settings[1].x) { return; }
    let texel = textureLoad(source, vec2i(0), 0);
    tiles[id.x] = Tile(vec4f(settings[3].xy, texel.x, 1), vec4f(0, 0, texel.z, 1));
}

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let corners = array<vec2f, 6>(vec2f(-1, -1), vec2f(1, -1), vec2f(-1, 1),
                                  vec2f(-1, 1), vec2f(1, -1), vec2f(1, 1));
    return layout_data[0].center + vec4f(corners[i] * settings[3].zw, 0, 0);
}

@fragment
fn pixel(@builtin(position) point: vec4f) -> @location(0) vec4f {
    return select(layout_data[0].diffuse, vec4f(vec3f(point.z), 1.0), settings[2].x > 0.5);
}
