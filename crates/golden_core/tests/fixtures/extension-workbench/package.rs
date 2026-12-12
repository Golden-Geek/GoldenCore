use std::{io, path::Path};

use golden_extensions::ExtensionPackage;
use serde_json::{Value, json};

pub fn operation_fixture_manifest() -> Value {
    json!({
        "manifestVersion": 1,
        "id": "golden.fixture",
        "name": "Golden Extension Workbench Fixture",
        "version": "1.0.0",
        "requires": { "golden.extensions": 1, "golden.extensions.operations": 1 },
        "operations": [
            { "id": "echo", "module": "operations.wasm", "entry": "echo" },
            { "id": "spin", "module": "operations.wasm", "entry": "spin" },
            { "id": "invalid_json", "module": "operations.wasm", "entry": "invalid_json" }
        ]
    })
}

pub fn pack_operation_fixture(source: &Path, archive: &Path, manifest: &Value) -> io::Result<()> {
    std::fs::write(source.join("extension.json"), serde_json::to_vec(manifest)?)?;
    let module = wat::parse_str(include_str!(
        "../../../../golden_extension_runtime/tests/fixtures/operations.wat"
    ))
    .map_err(io::Error::other)?;
    std::fs::write(source.join("operations.wasm"), module)?;
    ExtensionPackage::from_directory(source)
        .and_then(|package| package.write_archive(archive))
        .map_err(io::Error::other)
}

pub fn pack_counter_workbench(source: &Path, archive: &Path) -> io::Result<()> {
    let counter: Value = serde_json::from_str(include_str!(
        "../../../engine/tests/fixtures/extension-counter/extension.json"
    ))?;
    let mut manifest = operation_fixture_manifest();
    manifest["nodes"] = counter["nodes"].clone();
    manifest["nodes"][0]["fields"][0]["fields"]
        .as_array_mut()
        .expect("Counter fixture settings")
        .push(json!({ "kind": "parameter", "id": "step", "label": "Step", "default": { "Int": 2 } }));
    manifest["requires"]["golden.extensions.panels"] = json!(1);
    manifest["requires"]["golden.extensions.records"] = json!(1);
    manifest["panels"] = json!([{
        "id": "editor", "label": "Counter Editor", "entry": "index.html",
        "nodes": ["counter"], "operations": ["echo", "spin"]
    }]);
    pack_operation_fixture(source, archive, &manifest)
}
