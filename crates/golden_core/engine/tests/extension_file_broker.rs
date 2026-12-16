extern crate golden_engine as golden_core;

use std::{collections::BTreeSet, fs};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, DiagnosticCode, ExtensionChange, FileRootAccess, LocalId, PackageArtifact, PackageStore,
        PermissionKind, PermissionScope, ServiceEffect,
    },
    ui_sync::UiProjectFileSpec,
};
use serde_json::json;

golden_core::define_node_enum!(
    pub enum FileApp {}
);
impl ProjectLifecycle for FileApp {}

fn permission(kind: PermissionKind, scope: &str) -> PermissionScope {
    PermissionScope {
        kind,
        scope: scope.parse().unwrap(),
    }
}

#[test]
fn published_quickjs_calls_use_local_file_scopes_and_retire_their_drafts() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("media");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("source.txt"), [249, 0, 128, 33]).unwrap();
    fs::write(temp.path().join("outside.txt"), b"outside").unwrap();
    fs::hard_link(temp.path().join("outside.txt"), directory.join("hardlink.txt")).unwrap();
    let open_store = || PackageStore::open(&temp.path().join("profile"), ArchiveLimits::default()).unwrap();
    let store = open_store();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<FileApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(open_store()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":"studio.files", "name":"Files", "version":"1.0.0",
        "behavior":"behavior.js",
        "permissions":[{"kind":"file", "scope":"media", "required":false}, {"kind":"service", "scope":"file-call", "required":true}],
        "usesServices":[{"owner":"studio.files", "key":"studio.files.access@1", "methods":["apply"]}],
        "publishesServices":[{"owner":"studio.files", "key":"studio.files.access@1", "minor":0,
            "effect":"localResource", "cancellation":"cancel", "methods":[{"id":"apply", "handler":"files", "scope":"file-call",
                "input":{"root":{"kind":"record", "fields":[
                    {"name":"op", "schema":{"kind":"string", "maxBytes":16}, "required":true},
                    {"name":"path", "schema":{"kind":"string", "maxBytes":512}, "required":true}
                ]}},
                "output":{"root":{"kind":"string", "maxBytes":64}},
                "budget":{"maxInputBytes":2048, "maxOutputBytes":128, "timeoutMs":1000}
            }]}]
    })).unwrap();
    let archive = PackageArtifact::pack(
        manifest,
        [(
            "behavior.js".parse().unwrap(),
            include_bytes!("fixtures/file_resource.js").to_vec(),
        )]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let selection = manager.stage(archive.archive_bytes().to_vec()).unwrap();
    let file = permission(PermissionKind::File, "media");
    let scope: LocalId = file.scope.clone();
    let scopes = BTreeSet::from([scope.clone()]);
    store
        .set_grant(&archive, &permission(PermissionKind::Service, "file-call"), true)
        .unwrap();
    manager
        .bind_file_root(&selection, &scope, &directory, FileRootAccess::Read)
        .unwrap();
    let enable = || {
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap()
    };
    let resolve = || {
        let caller = runtime.extension_registry().lease(&selection.package).unwrap();
        runtime
            .resolve_published_service_method(
                &caller,
                &"studio.files.access@1".parse().unwrap(),
                &"apply".parse().unwrap(),
            )
            .unwrap()
            .unwrap()
    };
    let input = |op, path| serde_json::to_vec(&json!({"op":op,"path":path})).unwrap();
    enable();
    let unavailable =
        runtime.start_published_service_with_file_scopes(&resolve(), &input("read", "source.txt"), &scopes);
    assert_eq!(unavailable.err().unwrap().code, DiagnosticCode::PermissionDenied);
    store.set_grant(&archive, &file, true).unwrap();
    enable();
    let handle = resolve();
    let call = |op, path| {
        runtime
            .start_published_service_with_file_scopes(&handle, &input(op, path), &scopes)
            .unwrap()
            .wait()
            .unwrap()
    };
    assert_eq!(
        runtime
            .invoke_published_service_method(&handle, &input("read", "source.txt"))
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied
    );
    assert_eq!(call("read", "source.txt"), "249");
    assert_eq!(call("proxy", "source.txt"), "permission_denied");
    assert_eq!(call("capacity", "source.txt"), "busy");
    assert_eq!(call("read", "source.txt"), "249");
    assert_eq!(call("read", "../outside.txt"), "rejected");
    assert_eq!(call("read", "hardlink.txt"), "permission_denied");
    assert_eq!(call("commit", "read-only.txt"), "permission_denied");
    assert!(!directory.join("read-only.txt").exists());

    manager
        .bind_file_root(&selection, &scope, &directory, FileRootAccess::ReadWrite)
        .unwrap();
    assert_eq!(call("commit", "target.txt"), "ok");
    assert_eq!(
        fs::read(directory.join("target.txt")).unwrap(),
        [0, 249, 128, 13, 10, 42]
    );
    assert_eq!(call("commit", "hardlink.txt"), "permission_denied");
    assert_eq!(fs::read(temp.path().join("outside.txt")).unwrap(), b"outside");
    assert_eq!(call("discard", "discarded.txt"), "ok");
    assert_eq!(call("retain", "retained.txt"), "ok");
    assert_eq!(call("reuse", "retained.txt"), "stale_target");
    assert!(!directory.join("discarded.txt").exists());
    assert!(!directory.join("retained.txt").exists());
    manager.unbind_file_root(&selection, &scope);
    assert_eq!(
        runtime
            .start_published_service_with_file_scopes(&handle, &input("read", "source.txt"), &scopes)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Unavailable
    );
    manager
        .bind_file_root(&selection, &scope, &directory, FileRootAccess::ReadWrite)
        .unwrap();

    manager.revoke_grant(&selection, &file).unwrap();
    assert_eq!(
        runtime
            .start_published_service_with_file_scopes(&handle, &input("read", "source.txt"), &scopes)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::StaleGeneration
    );
    store.set_grant(&archive, &file, true).unwrap();
    enable();
    assert_eq!(
        runtime
            .start_published_service_with_file_scopes(&resolve(), &input("read", "source.txt"), &scopes)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Unavailable
    );

    let mut update = archive.manifest().clone();
    update.version = "1.0.1".parse().unwrap();
    update.publishes_services[0].effect = ServiceEffect::ReadOnly;
    let update = PackageArtifact::pack(
        update,
        [(
            "behavior.js".parse().unwrap(),
            include_bytes!("fixtures/file_resource.js").to_vec(),
        )]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let selection = manager.stage(update.archive_bytes().to_vec()).unwrap();
    store
        .set_grant(&update, &permission(PermissionKind::Service, "file-call"), true)
        .unwrap();
    store.set_grant(&update, &file, true).unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    manager
        .bind_file_root(&selection, &scope, &directory, FileRootAccess::ReadWrite)
        .unwrap();
    let read_only = runtime
        .start_published_service_with_file_scopes(&resolve(), &input("commit", "effect.txt"), &scopes)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(read_only, "permission_denied");
    assert!(!directory.join("effect.txt").exists());
}
