use std::collections::BTreeMap;

use golden_extensions::{ArchiveLimits, DiagnosticCode, PackageArtifact, PackageManifest};
use serde_json::{Value, json};

fn manifest() -> Value {
    json!({
        "format": "golden.package/1", "sdkAbi": 1, "id": "fixture.viewer", "name": "Viewer", "version": "1.0.0",
        "permissions": [{"kind": "projectRead", "scope": "meter", "required": true}],
        "authoredTypes": [{"id": "fixture.viewer:level", "schema": 1, "label": "Level", "fields": [{
            "id": "gain", "label": "Gain", "definition": {"kind": "parameter", "default": {"Float": 3}}
        }]}],
        "views": [{"id": "meter", "label": "Meter", "target": "fixture.viewer:level", "module": "ui/meter.js", "fields": ["gain"]}]
    })
}

fn pack(manifest: Value, bytes: Vec<u8>) -> golden_extensions::ContractResult<PackageArtifact> {
    let manifest: PackageManifest = serde_json::from_value(manifest).unwrap();
    PackageArtifact::pack(
        manifest,
        BTreeMap::from([("ui/meter.js".parse().unwrap(), bytes)]),
        ArchiveLimits::default(),
    )
}

#[test]
fn only_declared_local_types_and_granted_direct_fields_bind_an_editor() {
    let source = b"export default () => 'Meter';".to_vec();
    let artifact = pack(manifest(), source.clone()).unwrap();
    assert_eq!(artifact.manifest().views.len(), 1);
    assert_eq!(artifact.file("ui/meter.js"), Some(source.as_slice()));

    let mut invalid = manifest();
    invalid["views"][0]["target"] = json!("another.package:level");
    assert_eq!(
        pack(invalid, source.clone()).err().unwrap().code,
        DiagnosticCode::InvalidPackage
    );
    let mut invalid = manifest();
    invalid["views"][0]["fields"] = json!(["gain", "private"]);
    assert_eq!(
        pack(invalid, source.clone()).err().unwrap().code,
        DiagnosticCode::InvalidPackage
    );
    let mut invalid = manifest();
    invalid["permissions"][0]["scope"] = json!("other");
    assert_eq!(
        pack(invalid, source).err().unwrap().code,
        DiagnosticCode::InvalidPackage
    );
    assert_eq!(
        pack(manifest(), vec![0xff]).err().unwrap().code,
        DiagnosticCode::InvalidPackage
    );
}
