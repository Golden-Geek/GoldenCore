#![cfg(feature = "wgpu-backend")]

use golden_video::procedure::ProcedureProgram;
use golden_video::shader::lower_glsl_functions_wgsl;

const LIBRARY: &str = r#"
struct Particle { vec3 position; };
const float SCALE = 0.5;
void helper(inout Particle p, float amount) { p.position.xy += vec2(amount * SCALE, 0.0); }
void wrap(inout vec3 position, float amount) {
    Particle p = Particle(position);
    helper(p, amount);
    position = p.position;
}
"#;

#[test]
fn portable_library_keeps_inout_and_namespaces_multiple_glsl_modules() {
    let a = lower_glsl_functions_wgsl(LIBRARY, "gHook1", "wrap").unwrap();
    let b = lower_glsl_functions_wgsl(&LIBRARY.replace("0.5", "0.25"), "gHook2", "wrap").unwrap();
    assert!(a.contains("fn gHook1_entry("));
    assert!(b.contains("fn gHook2_entry("));
    assert!(!a.contains("@group") && !b.contains("@compute"));
    let wgsl = format!(
        "{a}\n{b}\n{}",
        r#"
@group(0) @binding(0) var<uniform> uniforms: array<vec4f, 2>;
@group(0) @binding(1) var<storage, read_write> pool: array<vec4f>;
@group(0) @binding(2) var<storage, read> display: array<vec4f>;
@compute @workgroup_size(64) fn advance(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= u32(uniforms[1].x) { return; }
    var position = vec3f(0.0);
    gHook1_entry(&position, 0.6);
    gHook2_entry(&position, 0.8);
    pool[id.x] = vec4f(position, 1.0);
}
@vertex fn vertex(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    let triangle = array<vec2f, 3>(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(triangle[id], 0.5, 1.0);
}
@fragment fn pixel() -> @location(0) vec4f { return display[0]; }
"#
    );
    ProcedureProgram::compile_wgsl(&wgsl).unwrap_or_else(|error| panic!("{error}\n{wgsl}"));
}

#[test]
fn portable_library_rejects_bad_exports_and_unbounded_or_resource_declarations() {
    assert!(lower_glsl_functions_wgsl(LIBRARY, "__host", "wrap").is_err());
    assert!(lower_glsl_functions_wgsl(LIBRARY, "host", "missing").is_err());
    assert!(lower_glsl_functions_wgsl("float globalValue; void wrap() {}", "host", "wrap").is_err());
    assert!(lower_glsl_functions_wgsl("void wrap() { while (true) {} }", "host", "wrap").is_err());
}
