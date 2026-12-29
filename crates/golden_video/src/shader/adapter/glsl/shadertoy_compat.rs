use std::fmt::Write as _;

use super::{TEXTURE_INPUTS, TEXTURE_NAMES};

// Keep the binding and its sampling policy together when GLSL passes a sampler to a helper.
pub(super) fn samplers(source: &mut String, used_slots: [bool; TEXTURE_INPUTS], raw_inputs: [bool; TEXTURE_INPUTS]) {
    source.push_str("struct GoldenSampler2D { int slot; };\n#define sampler2D GoldenSampler2D\n");
    for slot in 0..TEXTURE_INPUTS {
        writeln!(source, "#define iChannel{slot} GoldenSampler2D({slot})").unwrap();
    }

    for (result, name, params, args, with_raw) in [
        ("vec4", "goldenSample", "vec2 uv", "uv", true),
        ("ivec2", "goldenTextureSize", "int level", "level", false),
        (
            "vec4",
            "goldenTexelFetch",
            "ivec2 pixel, int level",
            "pixel, level",
            true,
        ),
    ] {
        writeln!(source, "{result} {name}(GoldenSampler2D image, {params}) {{").unwrap();
        source.push_str("    switch (image.slot) {\n");
        for (slot, used) in used_slots.iter().copied().enumerate() {
            if used {
                let texture = TEXTURE_NAMES[slot];
                let raw = if !with_raw {
                    ""
                } else if raw_inputs[slot] {
                    ", true"
                } else {
                    ", false"
                };
                writeln!(source, "    case {slot}: return {name}({texture}{raw}, {args});").unwrap();
            }
        }
        writeln!(source, "    default: return {result}(0);\n    }}\n}}").unwrap();
    }
    source.push_str(
        "vec4 goldenSample(GoldenSampler2D image, vec2 uv, float lod) { return goldenSample(image, uv); }\n\
         vec4 goldenTextureGrad(GoldenSampler2D image, vec2 uv, vec2 dx, vec2 dy) { return goldenSample(image, uv); }\n",
    );
}

// Naga's SM5 writer has no inverse operation. Use adjugates and determinants.
pub(super) const MATRIX_INVERSE: &str = r#"
mat2 goldenInverse(mat2 m) {
    return mat2(m[1].y, -m[0].y, -m[1].x, m[0].x) * (1.0 / determinant(m));
}
mat3 goldenInverse(mat3 m) {
    mat3 cofactors = mat3(cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1]));
    return transpose(cofactors) * (1.0 / dot(m[0], cofactors[0]));
}
vec4 goldenCofactors(vec4 a, vec4 b, vec4 c) {
    return vec4(determinant(mat3(a.yzw, b.yzw, c.yzw)),
               -determinant(mat3(a.xzw, b.xzw, c.xzw)),
                determinant(mat3(a.xyw, b.xyw, c.xyw)),
               -determinant(mat3(a.xyz, b.xyz, c.xyz)));
}
mat4 goldenInverse(mat4 m) {
    mat4 cofactors = mat4(goldenCofactors(m[1], m[2], m[3]),
                         -goldenCofactors(m[0], m[2], m[3]),
                          goldenCofactors(m[0], m[1], m[3]),
                         -goldenCofactors(m[0], m[1], m[2]));
    return transpose(cofactors) * (1.0 / dot(m[0], cofactors[0]));
}
#define inverse goldenInverse
"#;

// Naga's GLSL frontend does not expose component-wise matrix multiplication.
pub(super) fn matrix_comp_mult(source: &mut String) {
    for columns in 2..=4 {
        for rows in 2..=4 {
            let ty = format!("mat{columns}x{rows}");
            write!(source, "{ty} goldenMatrixCompMult({ty} a, {ty} b) {{ return {ty}(").unwrap();
            for column in 0..columns {
                if column != 0 {
                    source.push_str(", ");
                }
                write!(source, "a[{column}] * b[{column}]").unwrap();
            }
            source.push_str("); }\n");
        }
    }
    source.push_str("#define matrixCompMult goldenMatrixCompMult\n");
}
