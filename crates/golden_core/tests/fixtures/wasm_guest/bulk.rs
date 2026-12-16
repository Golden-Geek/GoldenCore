mod wasm_guest;

use wasm_guest::feature_studio_dwasm_dbulk_v1::{Input, Output};

fn decide(mut values: Input) -> Output {
    assert_ne!(values.first(), Some(&7), "test guest trap");
    for value in &mut values {
        *value *= 2;
    }
    values
}

golden_wasm_guest!(crate::wasm_guest::feature_studio_dwasm_dbulk_v1, decide);
