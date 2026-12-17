// Packet rows match plan::canvas::packet and the native pattern shader.
@group(1) @binding(1) var<uniform> pattern: array<vec4u, 1002>;

fn shape_row(index: u32, row: u32) -> vec4f {
    return bitcast<vec4f>(pattern[10u + index * 13u + row]);
}

fn canvas_color(index: u32, color: u32) -> vec4f {
    return shape_row(index, 5u + color);
}

fn canvas_texel(at: vec2i) -> vec4f {
    let last = vec2i(textureDimensions(source)) - 1;
    let stored = textureLoad(source, clamp(at, vec2i(0), last), 0);
    let alpha = select(stored.a, 1.0, (layer.canvas_flags & 4u) != 0u);
    if alpha == 0.0 { return vec4f(0.0); }
    var rgb = stored.rgb;
    if (layer.canvas_flags & 2u) != 0u {
        rgb /= alpha;
    }
    if (layer.canvas_flags & 1u) != 0u {
        rgb = select(pow((rgb + 0.055) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(0.04045));
    }
    return vec4f(rgb * alpha, alpha);
}

fn canvas_image(uv: vec2f) -> vec4f {
    let texel = uv * vec2f(textureDimensions(source));
    if (layer.canvas_flags & 8u) == 0u {
        return canvas_texel(vec2i(floor(texel)));
    }
    let at = texel - 0.5;
    let first = vec2i(floor(at));
    let weight = fract(at);
    let top = mix(canvas_texel(first), canvas_texel(first + vec2i(1, 0)), weight.x);
    let bottom = mix(canvas_texel(first + vec2i(0, 1)), canvas_texel(first + 1), weight.x);
    return mix(top, bottom, weight.y);
}

fn glyph(index: u32, point: vec2f, metadata: vec4u) -> vec4f {
    let geometry = shape_row(index, 2u);
    let tile = floor(point * geometry.xy);
    if any(tile >= ceil(geometry.xy)) { return vec4f(0.0); }
    let local = point - tile / geometry.xy - shape_row(index, 3u).xy;
    if any(local < vec2f(0.0)) || local.y >= geometry.w { return vec4f(0.0); }
    let character = u32(floor(local.x / geometry.z));
    if character >= metadata.w { return vec4f(0.0); }
    let columns = u32(ceil(geometry.x));
    let offset = metadata.z + (u32(tile.y) * columns + u32(tile.x)) * metadata.w + character;
    if offset >= 8192u { return vec4f(0.0); }
    let word = pattern[426u + offset / 16u][(offset / 4u) % 4u];
    let code = (word >> ((offset % 4u) * 8u)) & 127u;
    let within = vec2f(fract(local.x / geometry.z), local.y / geometry.w);
    if metadata.y != 0u {
        if code < 32u || code > 126u { return vec4f(0.0); }
        let slot = code - 32u;
        let atlas = canvas_color(index, 1u);
        let uv = atlas.xy + (vec2f(f32(slot % 16u), f32(slot / 16u)) + within) / vec2f(16.0, 6.0) * atlas.zw;
        return canvas_color(index, 0u) * textureSampleLevel(source, source_sampler, uv, 0.0).a;
    }
    let pixel = vec2u(floor(within * vec2f(9.0, 8.0)));
    if any(pixel >= vec2u(8u)) { return vec4f(0.0); }
    let rows = canvas_font[code];
    let row = rows[pixel.y / 4u] >> ((pixel.y % 4u) * 8u);
    return select(vec4f(0.0), canvas_color(index, 0u), ((row >> pixel.x) & 1u) != 0u);
}

fn canvas_primitive(index: u32, uv: vec2f) -> vec4f {
    let bounds = shape_row(index, 1u);
    let point = (uv - bounds.xy) / bounds.zw;
    if any(point < vec2f(0.0)) || any(point > vec2f(1.0)) { return vec4f(0.0); }
    let metadata = pattern[10u + index * 13u];
    let kind = metadata.x;
    if kind == 7u { return glyph(index, point, metadata); }
    let geometry = shape_row(index, 2u);
    var coverage = 1.0;
    switch kind {
        case 1u: {
            let cell = vec2u(floor(point * geometry.xy));
            return canvas_color(index, (cell.x + cell.y) & 1u);
        }
        case 2u: {
            let phase = fract(point * geometry.xy);
            if all(min(phase, 1.0 - phase) / geometry.xy > geometry.zw) { return vec4f(0.0); }
        }
        case 3u: {
            if abs(length((point - 0.5) * 2.0) - 1.0) > geometry.x { return vec4f(0.0); }
        }
        case 4u: {
            let stroke = shape_row(index, 3u);
            let aspect = vec2f(stroke.y, 1.0);
            let offset = (point - geometry.xy) * aspect;
            let delta = (geometry.zw - geometry.xy) * aspect;
            let along = clamp(dot(offset, delta) / dot(delta, delta), 0.0, 1.0);
            if length(offset - delta * along) > stroke.x { return vec4f(0.0); }
        }
        case 5u: { return canvas_color(index, min(u32(floor(point.x * 8.0)), 7u)); }
        case 6u: { return canvas_image(geometry.xy + point * geometry.zw) * canvas_color(index, 0u).a; }
        case 8u: {
            let clip = shape_row(index, 3u);
            let distance = length((clip.xy + point * clip.zw - 0.5) * 2.0);
            if distance > 1.0 { return vec4f(0.0); }
            if geometry.x < 1.0 {
                coverage = 1.0 - smoothstep(geometry.x, 1.0, distance);
            }
        }
        default: {}
    }
    if metadata.y != 0u {
        let paint = shape_row(index, 4u);
        let hue = dot(point, paint.xy) - paint.z;
        let rgb = clamp(abs(fract(hue + vec3f(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0, vec3f(0.0), vec3f(1.0));
        return vec4f(rgb * paint.w, paint.w) * coverage;
    }
    return canvas_color(index, 0u) * coverage;
}

fn canvas_pattern(uv: vec2f) -> vec4f {
    let header = pattern[0];
    if header.x == 0u {
        let phase = fract(uv * vec2f(header.zw));
        let foreground = any(min(phase, 1.0 - phase) < vec2f(bitcast<f32>(pattern[1].x)));
        return bitcast<vec4f>(pattern[select(3u, 2u, foreground)]);
    }
    if header.x == 1u {
        return bitcast<vec4f>(pattern[2u + min(u32(floor(uv.x * 8.0)), 7u)]);
    }
    let cell = min(vec2u(floor(uv * 16.0)), vec2u(15u));
    let tile = cell.y * 16u + cell.x;
    var candidates = pattern[938u + tile / 4u][tile % 4u];
    var result = vec4f(0.0);
    while candidates != 0u {
        let index = countTrailingZeros(candidates);
        candidates &= candidates - 1u;
        let top = canvas_primitive(index, uv);
        result = top + result * (1.0 - top.a);
    }
    return result;
}
