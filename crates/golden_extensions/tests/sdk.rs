use golden_extensions::{HostDescription, SdkExport};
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
}
