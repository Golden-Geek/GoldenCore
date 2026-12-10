use super::*;

const FIXTURE: &str = r#"
RWStructuredBuffer<float4> state : register(u0);
StructuredBuffer<float4> raster : register(t0);
cbuffer Frame : register(b0) { float4 frame; float4 work; };

[numthreads(64, 1, 1)]
void advance(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= (uint)work.x) return;
    if (frame.w != 0.0) state[tid.x] = 0.0;
    else state[tid.x].x += frame.z;
}
float4 vertex(uint id : SV_VertexID, uint slot : SV_InstanceID) : SV_Position {
    return float4(float2(id, slot) + raster[slot].xy, 0.5, 1.0);
}
float4 pixel() : SV_Target { return float4(1, 0, 0, 1); }
"#;

#[test]
fn procedure_admits_only_bounded_layout_and_finite_constants() {
    let program = ProcedureProgram::compile_hlsl(FIXTURE).expect("valid compute, vertex and pixel stages");
    assert!(ProcedureProgram::compile_hlsl("not a shader").is_err());
    for (count, stride, vertices) in [(0, 32, 6), (262_145, 32, 6), (1, 3, 6), (1, 260, 6), (1, 32, 4)] {
        assert!(ProcedureLayout::new(count, stride, vertices).is_none());
    }
    let layout = ProcedureLayout::new(768, 16, 3).unwrap();
    let mut constants = [[0.0; 4]; PROCEDURE_PARAMETERS];
    let pass = Procedure::new(program.clone(), layout, constants).unwrap();
    assert_eq!(pass.gpu_bytes(), 768 * 16 + u64::from(CONSTANT_BYTES));
    assert!(pass.retained_bytes() > 0);
    constants[1][2] = f32::NAN;
    assert!(Procedure::new(program, layout, constants).is_none());
}
