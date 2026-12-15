#[path = "fixtures/extension_catalog.rs"]
mod fixture;

use golden_core::{
    app::create_new_project_engine,
    application::{ProductionRuntime, ProjectReplacement},
    extensions::{ArchiveLimits, DiagnosticCode, ExtensionChange, PackageStore},
    ui_sync::{UiEditIntent, UiProjectFileSpec, UiSubscriptionScope},
};

use fixture::{CATALOG_TYPE, CatalogNode};

#[test]
fn declarative_catalog_is_live_and_project_replacement_keeps_one_registry() {
    let directory = tempfile::tempdir().unwrap();
    let store = PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(store),
    )
    .unwrap();
    let manager = runtime.extensions();
    let read = runtime.read_model();
    let history = read.current_snapshot().history.clone();
    let project = runtime.current_project_generation();
    let artifact = fixture::artifact("1.0.0", "Extension folder");
    let selected = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
    assert!(runtime.extension_registry().lease(&selected.package).is_none());
    manager
        .apply(ExtensionChange::Enable {
            selection: selected.clone(),
        })
        .unwrap();
    let active = runtime.extension_registry();
    let lease = active.lease(&selected.package).unwrap();
    assert!(lease.check().is_ok());
    assert_eq!(runtime.current_project_generation(), project);
    let visible = read.snapshot_for_scope(UiSubscriptionScope::WholeGraph);
    assert_eq!(visible.history, history);
    assert!(visible.nodes.iter().any(|node| {
        node.creatable_user_items
            .iter()
            .any(|item| item.node_type == CATALOG_TYPE)
    }));

    runtime
        .replace_project(ProjectReplacement {
            engine: create_new_project_engine::<CatalogNode>().unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "catalog test new project".into(),
            recover: false,
        })
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(&active, &runtime.extension_registry()));
    assert!(lease.check().is_ok());
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    let created = runtime
        .apply_ui_transaction(
            UiEditIntent::CreateUserItem {
                parent: root,
                node_type: CATALOG_TYPE.into(),
                label: None,
                initial_params: Vec::new(),
            },
            None,
        )
        .unwrap();
    assert!(created.acknowledgement.success, "{:?}", created.acknowledgement);
    let before_removal = read.current_snapshot();
    manager
        .apply(ExtensionChange::Disable {
            package: selected.package.clone(),
        })
        .unwrap();
    assert_eq!(lease.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
    let after_removal = read.current_snapshot();
    assert_eq!(after_removal.history, before_removal.history);
    assert_eq!(after_removal.nodes.len(), before_removal.nodes.len());
    assert!(!after_removal.nodes.iter().any(|node| {
        node.creatable_user_items
            .iter()
            .any(|item| item.node_type == CATALOG_TYPE)
    }));
    assert!(manager.status().installed.contains_key(&selected.package));
}

#[test]
fn stale_or_failed_candidates_cannot_replace_the_live_catalog() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let stage = |version, label| {
        manager
            .stage(fixture::artifact(version, label).archive_bytes().to_vec())
            .unwrap()
    };
    let a = stage("1.0.0", "A");
    manager.apply(ExtensionChange::Enable { selection: a.clone() }).unwrap();
    let a_lease = runtime.extension_registry().lease(&a.package).unwrap();
    let b = stage("1.1.0", "B");
    let older = manager.prepare(ExtensionChange::Enable { selection: b }).unwrap();
    let c = stage("1.2.0", "C");
    manager.apply(ExtensionChange::Enable { selection: c.clone() }).unwrap();
    assert_eq!(manager.commit(older).unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(a_lease.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
    let active = runtime.extension_registry();
    let broken = stage("1.3.0", "");
    assert!(manager.apply(ExtensionChange::Enable { selection: broken }).is_err());
    assert!(std::sync::Arc::ptr_eq(&active, &runtime.extension_registry()));
    assert_eq!(manager.status().active[&c.package].selection, c);

    let disable = manager
        .prepare(ExtensionChange::Disable {
            package: c.package.clone(),
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: create_new_project_engine::<CatalogNode>().unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "move the candidate's project fence".into(),
            recover: false,
        })
        .unwrap();
    assert_eq!(manager.commit(disable).unwrap_err().code, DiagnosticCode::StaleProject);
    assert!(std::sync::Arc::ptr_eq(&active, &runtime.extension_registry()));
}

#[test]
fn confirmed_catalog_restores_and_shutdown_revokes_retained_leases() {
    let directory = tempfile::tempdir().unwrap();
    let start = || {
        ProductionRuntime::with_extension_store(
            create_new_project_engine::<CatalogNode>().unwrap(),
            UiProjectFileSpec::default(),
            Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
        )
        .unwrap()
    };
    let first = start();
    let selection = first
        .extensions()
        .stage(fixture::artifact("1.0.0", "Restored folder").archive_bytes().to_vec())
        .unwrap();
    first
        .extensions()
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let previous = first.extension_registry().lease(&selection.package).unwrap();
    drop(first);
    assert!(previous.check().is_err());
    let restored = start();
    assert_eq!(
        restored.extensions().status().active[&selection.package].selection,
        selection
    );
    assert!(restored.read_model().current_snapshot().nodes.iter().any(|node| {
        node.creatable_user_items
            .iter()
            .any(|item| item.node_type == CATALOG_TYPE)
    }));
    let current = restored.extension_registry().lease(&selection.package).unwrap();
    restored.extensions().shutdown();
    assert!(current.check().is_err());
}
