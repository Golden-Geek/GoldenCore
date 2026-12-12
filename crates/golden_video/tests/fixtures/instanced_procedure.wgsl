struct Instance {
    position: vec4f,
    color: vec4f,
}

@group(0) @binding(0) var<uniform> uniforms: array<vec4f, 9>;
@group(0) @binding(1) var<storage, read_write> pool: array<Instance>;
@group(0) @binding(2) var<storage, read> instances: array<Instance>;
@group(0) @binding(3) var tint: texture_2d<f32>;
@group(0) @binding(18) var empty: texture_2d<f32>;

@compute @workgroup_size(1)
fn setup() {
    let zero = vec4f(0.0);
    let fallback = all(textureDimensions(empty) == vec2u(1u)) &&
        all(textureLoad(empty, vec2i(0), 0) == zero);
    pool[0].color.b = select(1.0, 0.0, fallback);
}

@compute @workgroup_size(64)
fn advance(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= u32(uniforms[1].x) || id.x >= arrayLength(&pool) {
        return;
    }
    if uniforms[0].w > 0.0 {
        if id.x == 0u {
            let rgba = vec4f(uniforms[2].x, 0.0, pool[0].color.b, 1.0);
            pool[0] = Instance(uniforms[7], rgba);
        } else {
            let green = textureLoad(tint, vec2i(0), 0).g;
            pool[id.x] = Instance(uniforms[8], vec4f(0.0, green, 0.0, 1.0));
        }
    }
}

struct Varying {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) index: u32,
}

@vertex
fn vertex(@builtin(vertex_index) corner: u32, @builtin(instance_index) index: u32) -> Varying {
    let triangle = array<vec2f, 3>(vec2f(-0.48, -0.48), vec2f(0.48, -0.48), vec2f(0.0, 0.48));
    let eye = uniforms[3];
    let right = uniforms[4];
    let up = uniforms[5];
    let forward = uniforms[6];
    let relative = instances[index].position.xyz - eye.xyz;
    let depth = dot(relative, forward.xyz);
    let half_height = eye.w * depth + right.w;
    let offset = triangle[corner];
    let xy = vec2f((dot(relative, right.xyz) + offset.x) * forward.w / up.w,
                   dot(relative, up.xyz) + offset.y);
    let clip_depth = (depth - 0.05) / (depth + 0.05) * half_height;
    return Varying(vec4f(xy, clip_depth, half_height), index);
}

@fragment
fn pixel(fragment: Varying) -> @location(0) vec4f {
    let color = instances[fragment.index].color;
    return vec4f(color.rgb + vec3f(0.0, 0.0, uniforms[2].y), color.a);
}
