use std::{fs, path::Path};

use golden_extensions::{
    ExtensionPackage, ExtensionStore, HostCapabilities, ManifestError, NodeField, PackageError, StoreError,
    qualified_id,
};
use golden_parameters::ParamValue;
use serde_json::{Value, json};

fn manifest() -> Value {
    json!({
        "manifestVersion": 1,
        "id": "example.tools",
        "name": "Example Tools",
        "version": "1.0.0",
        "requires": { "golden.extensions": 1 },
        "nodes": [{
            "id": "counter",
            "label": "Counter",
            "schemaVersion": 1,
            "fields": [{
                "kind": "folder",
                "id": "settings",
                "label": "Settings",
                "fields": [{ "kind": "parameter", "id": "count", "label": "Count", "default": { "Int": 1 } }]
            }]
        }],
        "operations": [{ "id": "increment", "module": "behavior.wasm", "entry": "increment" }],
        "panels": [{
            "id": "counter", "label": "Counter", "entry": "ui/index.html",
            "nodes": ["counter"], "operations": ["increment"]
        }]
    })
}

fn developer_package(path: &Path, manifest: &Value) {
    fs::create_dir_all(path.join("ui")).unwrap();
    fs::write(path.join("extension.json"), serde_json::to_vec(manifest).unwrap()).unwrap();
    fs::write(path.join("behavior.wasm"), b"\0asm\x01\0\0\0").unwrap();
    fs::write(path.join("ui/index.html"), b"<!doctype html><title>Counter</title>").unwrap();
}

fn host() -> HostCapabilities {
    HostCapabilities {
        apis: [("golden.extensions".into(), 1)].into(),
        ..Default::default()
    }
}

#[test]
fn package_round_trips_bytes_and_installs_for_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("dev");
    developer_package(&source, &manifest());
    let package = ExtensionPackage::from_directory(&source).unwrap();
    let node = &package.manifest().nodes[0];
    assert_eq!(qualified_id(&package.manifest().id, &node.id), "example.tools:counter");
    let NodeField::Folder { fields, .. } = &node.fields[0] else {
        panic!("expected real folder schema")
    };
    assert!(matches!(
        fields[0],
        NodeField::Parameter {
            default: ParamValue::Int(1),
            ..
        }
    ));

    fs::write(source.join("ui/index.html"), b"changed").unwrap();
    let archive = temp.path().join("example.golden-extension");
    let second = temp.path().join("repacked.golden-extension");
    package.write_archive(&archive).unwrap();
    ExtensionPackage::from_archive(&archive)
        .unwrap()
        .write_archive(&second)
        .unwrap();
    assert_eq!(fs::read(&archive).unwrap(), fs::read(&second).unwrap());

    let store = ExtensionStore::new(temp.path().join("installed"));
    let installed = store.install(&archive, &host()).unwrap();
    assert_eq!(installed.file_name().unwrap(), "example.tools");
    assert!(matches!(
        store.install(&archive, &host()),
        Err(StoreError::Duplicate(_))
    ));
    let catalog = store.discover(&host(), &[source]).unwrap();
    let active = catalog.get("example.tools").unwrap();
    assert_eq!(
        active.asset("ui/index.html"),
        Some(b"<!doctype html><title>Counter</title>".as_slice())
    );
    assert!(matches!(catalog.issues[0].error, StoreError::Duplicate(_)));
}

#[test]
fn uninstall_removes_only_the_selected_package_and_allows_reinstall() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("dev");
    developer_package(&source, &manifest());
    let archive = temp.path().join("example.golden-extension");
    ExtensionPackage::from_directory(&source)
        .unwrap()
        .write_archive(&archive)
        .unwrap();
    let store = ExtensionStore::new(temp.path().join("installed"));
    let installed = store.install(&archive, &host()).unwrap();
    assert!(matches!(store.uninstall("../dev"), Err(StoreError::NotInstalled(_))));
    store.uninstall("example.tools").unwrap();
    assert!(!installed.exists());
    assert!(source.join("extension.json").is_file());
    assert_eq!(store.discover(&host(), &[]).unwrap().packages().count(), 0);
    assert!(matches!(
        store.uninstall("example.tools"),
        Err(StoreError::NotInstalled(_))
    ));
    assert_eq!(store.install(&archive, &host()).unwrap(), installed);
}

#[test]
fn incompatible_and_broken_packages_are_reported_individually() {
    let temp = tempfile::tempdir().unwrap();
    let incompatible = temp.path().join("incompatible");
    let broken = temp.path().join("broken");
    let usable = temp.path().join("usable");
    let mut newer = manifest();
    newer["id"] = json!("example.new");
    newer["requires"]["golden.extensions"] = json!(2);
    developer_package(&incompatible, &newer);
    developer_package(&broken, &manifest());
    fs::remove_file(broken.join("ui/index.html")).unwrap();
    developer_package(&usable, &manifest());

    let archive = temp.path().join("future.golden-extension");
    ExtensionPackage::from_directory(&incompatible)
        .unwrap()
        .write_archive(&archive)
        .unwrap();
    let store_path = temp.path().join("installed");
    let store = ExtensionStore::new(&store_path);
    assert!(matches!(
        store.install(&archive, &host()),
        Err(StoreError::ApiVersion { required: 2, .. })
    ));
    assert!(!store_path.exists());
    let catalog = store.discover(&host(), &[incompatible, broken, usable]).unwrap();
    assert_eq!(catalog.packages().count(), 1);
    assert_eq!(catalog.issues.len(), 2);
    assert_eq!(catalog.issues[0].package_id.as_deref(), Some("example.new"));
    assert!(matches!(
        catalog.issues[1].error,
        StoreError::Package(PackageError::Missing(_))
    ));
}

#[test]
fn app_owns_extension_point_registration() {
    let temp = tempfile::tempdir().unwrap();
    let mut extension = manifest();
    extension["contributions"] = json!([{ "id": "test", "point": "fixture.tool", "definition": { "count": 1 } }]);
    developer_package(temp.path(), &extension);
    let package = ExtensionPackage::from_directory(temp.path()).unwrap();
    let mut host = host();
    assert!(matches!(host.check(&package), Err(StoreError::UnknownPoint(_))));
    host.extension_points.insert("fixture.tool".into());
    host.check(&package).unwrap();
}

#[test]
fn invalid_panel_scope_and_parameter_defaults_fail_validation() {
    let temp = tempfile::tempdir().unwrap();
    let mut bad_scope = manifest();
    bad_scope["panels"][0]["operations"] = json!(["missing"]);
    developer_package(temp.path(), &bad_scope);
    assert!(matches!(
        ExtensionPackage::from_directory(temp.path()),
        Err(PackageError::Manifest(ManifestError::UnknownPanelTarget { .. }))
    ));
    let mut bad_default = manifest();
    bad_default["nodes"][0]["fields"][0]["fields"][0]["constraints"] =
        json!({ "range": { "kind": "uniform", "min": 2, "max": 8 } });
    developer_package(temp.path(), &bad_default);
    assert!(matches!(
        ExtensionPackage::from_directory(temp.path()),
        Err(PackageError::Manifest(ManifestError::InvalidDefault { .. }))
    ));
}

#[test]
fn packed_paths_are_portable_and_cannot_escape_or_conflict() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let temp = tempfile::tempdir().unwrap();
    let packed = temp.path().join("broken.golden-extension");
    for path in [
        "../outside",
        "folder/../../outside",
        "/absolute",
        "c:/absolute",
        "a\\outside",
        "a/CON.png",
        "aux.dat",
        "trailing.",
    ] {
        let archive = json!({ "formatVersion": 1, "files": [{ "path": path, "data": "" }] });
        fs::write(&packed, serde_json::to_vec(&archive).unwrap()).unwrap();
        assert!(matches!(ExtensionPackage::from_archive(&packed), Err(PackageError::Path(error)) if error == path));
    }
    for path in ["asset", "asset/image.png"] {
        let archive = json!({
            "formatVersion": 1,
            "files": [
                { "path": "asset", "data": "" },
                { "path": path, "data": "" },
                { "path": "extension.json", "data": STANDARD.encode(serde_json::to_vec(&manifest()).unwrap()) }
            ]
        });
        fs::write(&packed, serde_json::to_vec(&archive).unwrap()).unwrap();
        assert!(
            matches!(ExtensionPackage::from_archive(&packed), Err(PackageError::DuplicatePath(error)) if error == "asset")
        );
    }
}

#[cfg(unix)]
#[test]
fn developer_folder_rejects_symbolic_links() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("dev");
    developer_package(&source, &manifest());
    std::os::unix::fs::symlink(temp.path(), source.join("linked")).unwrap();
    assert!(matches!(
        ExtensionPackage::from_directory(&source),
        Err(PackageError::FileType(_))
    ));
}
