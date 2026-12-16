use golden_extensions::{ExecutionClass, HostDescription, SdkExport};
use serde_json::{Value, json};

const LEVEL_HOST: &[u8] = include_bytes!("fixtures/level-host.json");

#[test]
fn host_sdk_uses_the_canonical_export_and_checked_schema() {
    let host: HostDescription = serde_json::from_slice(LEVEL_HOST).unwrap();
    let export = SdkExport::host(&host).unwrap();
    assert_eq!(export.file("sdk.json").unwrap(), host.canonical_bytes().unwrap());
    let declarations = std::str::from_utf8(export.file("contracts.d.ts").unwrap()).unwrap();
    assert!(declarations.contains("declare module \"@golden/sdk\""));
    assert!(declarations.contains("\"fixture.level.transform@1\": {"));
    assert!(declarations.contains("input: { \"value\": number }"));
    assert!(declarations.contains("output: { \"value\": number }"));
    let examples: Value = serde_json::from_slice(export.file("examples.json").unwrap()).unwrap();
    assert_eq!(
        examples["features"]["fixture.level.transform@1"],
        json!({
            "input":{"value":0}, "output":{"value":0}
        })
    );
    let reference = std::str::from_utf8(export.file("REFERENCE.md").unwrap()).unwrap();
    assert!(reference.contains("level-fixture"));
    assert!(reference.contains("Derive an authored Level proposal."));
    assert!(export.file("wasm_guest.rs").is_none());
}

#[test]
fn wasm_host_exports_deterministic_rust_bindings_for_admitted_contracts() {
    let mut host: HostDescription = serde_json::from_slice(LEVEL_HOST).unwrap();
    host.classes.insert(ExecutionClass::Wasm);
    host.contracts[0].descriptor.classes.insert(ExecutionClass::Wasm);
    let export = SdkExport::host(&host).unwrap();
    let source = export.file("wasm_guest.rs").unwrap();
    assert_eq!(source, SdkExport::host(&host).unwrap().file("wasm_guest.rs").unwrap());
    let source = std::str::from_utf8(source).unwrap();
    assert!(source.contains("pub mod feature_fixture_dlevel_dtransform_v1"));
    assert!(source.contains("pub field_value: f64"));
    assert!(export.file("wasm_guest_Cargo.toml").is_some());
}
