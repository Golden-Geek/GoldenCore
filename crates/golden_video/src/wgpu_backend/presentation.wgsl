struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

struct Layer {
    inverse_x: vec4f,
    inverse_y: vec4f,
    inverse_w: vec4f,
    crop: vec4f,
    opacity: f32,
    blend_mode: u32,
    has_pattern: u32,
    canvas_flags: u32,
}

@group(1) @binding(0) var<uniform> layer: Layer;
@group(2) @binding(0) var backdrop: texture_2d<f32>;

@vertex
fn fullscreen(@builtin(vertex_index) index: u32) -> Vertex {
    let uv = array(vec2f(0.0, 0.0), vec2f(2.0, 0.0), vec2f(0.0, 2.0))[index];
    return Vertex(vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0), uv);
}

@vertex
fn mesh(@location(0) position: vec3f, @location(1) uv: vec2f) -> Vertex {
    return Vertex(vec4f(position.xy, 0.0, position.z), uv);
}

@fragment
fn sample(vertex: Vertex) -> @location(0) vec4f {
    return textureSample(source, source_sampler, vertex.uv);
}

@fragment
fn premultiply(vertex: Vertex) -> @location(0) vec4f {
    let color = textureSample(source, source_sampler, vertex.uv);
    return vec4f(color.rgb * color.a, color.a);
}

@fragment
fn browser(vertex: Vertex) -> @location(0) vec4f {
    let encoded = textureSample(source, source_sampler, vertex.uv).rgb;
    let linear = select(pow((encoded + 0.055) / 1.055, vec3f(2.4)), encoded / 12.92, encoded <= vec3f(0.04045));
    return vec4f(linear, 1.0);
}

fn layer_color(vertex: Vertex) -> vec4f {
    let point = vec3f(vertex.uv, 1.0);
    let w = dot(layer.inverse_w.xyz, point);
    if w <= 0.0 {
        return vec4f(0.0);
    }
    let local = vec2f(dot(layer.inverse_x.xyz, point), dot(layer.inverse_y.xyz, point)) / w;
    if any(local < vec2f(0.0)) || any(local > vec2f(1.0)) {
        return vec4f(0.0);
    }
    let uv = layer.crop.xy + local * layer.crop.zw;
    if layer.has_pattern != 0u {
        return canvas_pattern(uv) * layer.opacity;
    }
    return textureSampleLevel(source, source_sampler, uv, 0.0) * layer.opacity;
}

@fragment
fn composite(vertex: Vertex) -> @location(0) vec4f {
    return layer_color(vertex);
}

@fragment
fn copy_backdrop(vertex: Vertex) -> @location(0) vec4f {
    return textureLoad(backdrop, vec2i(vertex.position.xy), 0);
}

@fragment
fn blend(vertex: Vertex) -> @location(0) vec4f {
    let color = layer_color(vertex);
    let dest = textureLoad(backdrop, vec2i(vertex.position.xy), 0);
    if layer.blend_mode == 1u {
        return clamp(color + dest, vec4f(0.0), vec4f(1.0));
    }
    let coverage = color.a + dest.a * (1.0 - color.a);
    switch layer.blend_mode {
        case 2u: {
            let rgb = color.rgb * (1.0 - dest.a) + dest.rgb * (1.0 - color.a) + color.rgb * dest.rgb;
            return vec4f(rgb, coverage);
        }
        case 3u: {
            return vec4f(color.rgb + dest.rgb - color.rgb * dest.rgb, coverage);
        }
        default: {
            return vec4f(color.rgb + dest.rgb * (1.0 - color.a), coverage);
        }
    }
}

@fragment
fn capture(vertex: Vertex) -> @location(0) vec4f {
    let color = textureSample(source, source_sampler, vertex.uv);
    // The input is premultiplied, so its RGB is already composited on black.
    return vec4f(color.rgb, 1.0);
}
