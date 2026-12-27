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
fn editors_can_declare_a_panel_picker_category_and_host_panel() {
    let source = b"export default () => 'Meter';".to_vec();
    let mut categorized = manifest();
    assert!(
        pack(manifest(), source.clone()).unwrap().manifest().views[0]
            .category
            .is_none()
    );
    categorized["views"][0]["category"] = json!("Media");
    categorized["views"][0]["hostPanel"] = json!("fixture.app:meter");
    let artifact = pack(categorized.clone(), source.clone()).unwrap();
    let view = &artifact.manifest().views[0];
    assert_eq!(view.category.as_deref(), Some("Media"));
    assert_eq!(view.host_panel, Some("fixture.app:meter".parse().unwrap()));
    assert_eq!(
        serde_json::to_value(view).unwrap()["hostPanel"],
        json!("fixture.app:meter")
    );

    for category in ["\nMedia", "  "] {
        categorized["views"][0]["category"] = json!(category);
        assert_eq!(
            pack(categorized.clone(), source.clone()).err().unwrap().code,
            DiagnosticCode::InvalidPackage
        );
    }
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

#[test]
fn viewport_edit_bindings_require_a_projected_numeric_field_and_both_scoped_permissions() {
    let mut valid = manifest();
    valid["permissions"] = json!([
        {"kind": "projectRead", "scope": "meter", "required": true},
        {"kind": "command", "scope": "meter", "required": false},
        {"kind": "projectWrite", "scope": "meter", "required": false}
    ]);
    valid["views"][0]["surface"] = json!("viewport");
    valid["views"][0]["edits"] = json!([
        {"tool": "position", "field": "gain", "axis": "x", "min": 0, "max": 10}
    ]);
    let source = b"export default () => 'Meter';".to_vec();
    assert!(pack(valid.clone(), source.clone()).is_ok());

    for (path, value) in [
        ("/permissions/1/scope", json!("another-view")),
        ("/permissions/2/scope", json!("another-view")),
        ("/views/0/surface", json!("text")),
        ("/views/0/edits/0/field", json!("private")),
        ("/views/0/edits/0/max", json!(0)),
        ("/authoredTypes/0/fields/0/definition/default", json!({"Bool": false})),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert_eq!(
            pack(invalid, source.clone()).err().unwrap().code,
            DiagnosticCode::InvalidPackage,
            "{path}"
        );
    }

    let edits = valid["views"][0]["edits"].as_array_mut().unwrap();
    edits.push(edits[0].clone());
    assert!(pack(valid, source).is_err());
}

#[test]
fn viewport_actions_require_distinct_ids_bounded_strokes_and_scoped_permissions() {
    let mut valid = manifest();
    valid["permissions"] = json!([
        {"kind": "projectRead", "scope": "meter", "required": true},
        {"kind": "command", "scope": "meter", "required": false},
        {"kind": "projectWrite", "scope": "meter", "required": false}
    ]);
    let view = &mut valid["views"][0];
    view["surface"] = json!("viewport");
    view["actions"] = json!([
        {"kind": "stroke", "id": "brush", "maxSamples": 32},
        {"kind": "command", "id": "clear", "label": "Clear"}
    ]);
    let source = b"export default () => 'Meter';".to_vec();
    assert!(pack(valid.clone(), source.clone()).is_ok());
    for (path, value) in [
        ("/permissions/1/scope", json!("another-view")),
        ("/views/0/surface", json!("text")),
        ("/views/0/actions/0/maxSamples", json!(0)),
        ("/views/0/actions/0/maxSamples", json!(257)),
        ("/views/0/actions/1/label", json!("  ")),
        ("/views/0/actions/1/id", json!("brush")),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert_eq!(
            pack(invalid, source.clone()).err().unwrap().code,
            DiagnosticCode::InvalidPackage,
            "{path}"
        );
    }
}

#[test]
fn viewport_collection_actions_check_paths_and_parameter_types_when_packed() {
    let mut valid = manifest();
    valid["permissions"] = json!([
        {"kind": "projectRead", "scope": "meter", "required": true},
        {"kind": "command", "scope": "meter", "required": false},
        {"kind": "projectWrite", "scope": "meter", "required": false}
    ]);
    valid["authoredTypes"][0]["fields"].as_array_mut().unwrap().push(json!({
        "id": "tracks", "label": "Tracks", "definition": {"kind": "collection", "maxRows": 2, "fields": [
            {"id": "trim", "label": "Trim", "definition": {"kind": "parameter", "default": {"Float": 0}}},
            {"id": "points", "label": "Points", "definition": {"kind": "collection", "maxRows": 4, "fields": [
                {"id": "horizontal", "label": "X", "definition": {"kind": "parameter", "default": {"Float": 0}}},
                {"id": "vertical", "label": "Y", "definition": {"kind": "parameter", "default": {"Float": 0}}}
            ]}}
        ]}
    }));
    let view = &mut valid["views"][0];
    view["surface"] = json!("viewport");
    view["actions"] = json!([
        {"kind": "stroke", "id": "trace", "maxSamples": 4, "append": {
            "collection": ["tracks"], "label": "Track", "copy": {"trim": ["gain"]},
            "samples": {"collection": "points", "fields": {"horizontal": "x", "vertical": "y"}}
        }},
        {"kind": "command", "id": "discard", "label": "Discard", "clear": ["tracks"]}
    ]);
    let source = b"export default () => 'Meter';".to_vec();
    assert!(pack(valid.clone(), source.clone()).is_ok());
    for (path, value) in [
        ("/views/0/actions/0/maxSamples", json!(5)),
        ("/views/0/actions/0/append/collection", json!(["gain"])),
        ("/views/0/actions/0/append/copy/trim", json!(["tracks", "trim"])),
        ("/views/0/actions/0/append/samples/fields/horizontal", json!("position")),
        ("/views/0/actions/1/clear", json!([])),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert_eq!(
            pack(invalid, source.clone()).err().unwrap().code,
            DiagnosticCode::InvalidPackage,
            "{path}"
        );
    }
    valid["authoredTypes"][0]["fields"][1]["definition"]["minRows"] = json!(1);
    assert_eq!(pack(valid, source).err().unwrap().code, DiagnosticCode::InvalidPackage);
}

#[test]
fn transient_pointer_requires_the_views_command_scope_without_project_write() {
    let mut valid = manifest();
    valid["permissions"] = json!([
        {"kind": "projectRead", "scope": "meter", "required": true},
        {"kind": "command", "scope": "meter", "required": false}
    ]);
    valid["views"][0]["surface"] = json!("viewport");
    valid["views"][0]["actions"] = json!([{"kind": "pointer", "id": "attract"}]);
    let source = b"export default () => 'Meter';".to_vec();
    assert!(pack(valid.clone(), source.clone()).is_ok());

    let mut wrong_scope = valid.clone();
    wrong_scope["permissions"][1]["scope"] = json!("another-view");
    assert_eq!(
        pack(wrong_scope, source.clone()).err().unwrap().code,
        DiagnosticCode::InvalidPackage
    );

    valid["views"][0]["actions"] = json!([
        {"kind": "pointer", "id": "attract"},
        {"kind": "command", "id": "clear", "label": "Clear"}
    ]);
    assert_eq!(pack(valid, source).err().unwrap().code, DiagnosticCode::InvalidPackage);
}
