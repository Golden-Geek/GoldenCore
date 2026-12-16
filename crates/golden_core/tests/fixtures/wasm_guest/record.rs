mod wasm_guest;

use wasm_guest::feature_studio_dwasm_drecord_v1::{Input, Output};

fn decide(input: Input) -> Output {
    Output {
        field_z: input.field_z * 2.0,
        field_a: input.field_a.into_iter().map(|value| value * 2.0).collect(),
    }
}

golden_wasm_guest!(crate::wasm_guest::feature_studio_dwasm_drecord_v1, decide);
