@group(0) @binding(0) var<storage, read_write> agents: array<vec4i>;
@group(0) @binding(1) var<storage, read_write> deposit: array<atomic<u32>>;
@group(0) @binding(2) var trail: texture_2d<f32>;
@group(0) @binding(3) var next_trail: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var output: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(5) var<uniform> settings: vec4u;

const side = 32;
const directions = array<vec2i, 4>(vec2i(1, 0), vec2i(0, 1), vec2i(-1, 0), vec2i(0, -1));

fn wrapped(position: vec2i) -> vec2i {
    return (position + vec2i(side)) % vec2i(side);
}

fn load(position: vec2i) -> f32 {
    return textureLoad(trail, wrapped(position), 0).x;
}

fn color(value: f32) -> vec4f {
    return vec4f(clamp(value, 0.0, 1.0), 0.0, 0.0, 1.0);
}

@compute @workgroup_size(64)
fn reset_agents(@builtin(global_invocation_id) id: vec3u) {
    agents[id.x] = vec4i(i32(id.x % 16u), 8, 0, 0);
}

@compute @workgroup_size(8, 8)
fn reset_field(@builtin(global_invocation_id) id: vec3u) {
    let position = vec2i(id.xy);
    let seed = select(0.0, 0.5, all(position == vec2i(16, 16)));
    atomicStore(&deposit[id.x + id.y * u32(side)], 0u);
    textureStore(next_trail, position, vec4f(seed, 0.0, 0.0, 1.0));
    textureStore(output, position, color(seed));
}

@compute @workgroup_size(64)
fn move_and_deposit(@builtin(global_invocation_id) id: vec3u) {
    let agent = agents[id.x];
    let left = (agent.z + 3) % 4;
    let right = (agent.z + 1) % 4;
    let sense = i32(settings.y);
    let front_value = load(agent.xy + directions[agent.z] * sense);
    let left_value = load(agent.xy + directions[left] * sense);
    let right_value = load(agent.xy + directions[right] * sense);
    var direction = agent.z;
    if left_value > front_value && left_value > right_value {
        direction = left;
    } else if right_value > front_value {
        direction = right;
    }
    let position = wrapped(agent.xy + directions[direction] * i32(settings.x));
    agents[id.x] = vec4i(position, direction, 0);
    atomicAdd(&deposit[u32(position.x + position.y * side)], 1u);
}

@compute @workgroup_size(8, 8)
fn diffuse_and_decay(@builtin(global_invocation_id) id: vec3u) {
    let position = vec2i(id.xy);
    let neighbors = load(position + directions[0]) + load(position + directions[1])
                  + load(position + directions[2]) + load(position + directions[3]);
    let material = atomicExchange(&deposit[id.x + id.y * u32(side)], 0u);
    let trail_value = (load(position) * 4.0 + neighbors) * f32(settings.z) / 2048.0;
    textureStore(next_trail, position, vec4f(trail_value + f32(material) / 64.0, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(8, 8)
fn publish_field(@builtin(global_invocation_id) id: vec3u) {
    let position = vec2i(id.xy);
    let value = load(position);
    textureStore(next_trail, position, vec4f(value, 0.0, 0.0, 1.0));
    textureStore(output, position, color(value));
}
