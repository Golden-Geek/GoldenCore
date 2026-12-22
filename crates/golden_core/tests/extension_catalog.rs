#[path = "fixtures/extension_catalog.rs"]
mod fixture;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use golden_core::{
    app::{create_new_project_engine, load_sparse_project_file},
    application::{ProductionRuntime, ProjectReplacement, ProjectSaveRequest},
    extensions::{
        ArchiveLimits, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionChange, PackageArtifact, PackageStore,
        PermissionScope,
    },
    ui_sync::{UiEditIntent, UiProjectFileSpec, UiSubscriptionScope},
};

use fixture::{CATALOG_TYPE, CatalogNode};

#[test]
fn local_review_approves_exact_scopes_and_fences_activation() {
    let directory = tempfile::tempdir().unwrap();
    let store = || PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
    let runtime = || {
        ProductionRuntime::with_extension_store(
            create_new_project_engine::<CatalogNode>().unwrap(),
            UiProjectFileSpec::default(),
            Some(store()),
        )
        .unwrap()
    };
    let host = runtime();
    let manager = host.extensions();
    let original = manager
        .stage(fixture::artifact("1.0.0", "Original").archive_bytes().to_vec())
        .unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: original.clone(),
        })
        .unwrap();
    let mut manifest = fixture::artifact("2.0.0", "Updated").manifest().clone();
    manifest.permissions = serde_json::from_value(serde_json::json!([
        {"kind":"projectRead", "scope":"read-level", "required":true},
        {"kind":"projectObserve", "scope":"observe-level", "required":false}
    ]))
    .unwrap();
    let required = PermissionScope::from(&manifest.permissions[0]);
    let optional = PermissionScope::from(&manifest.permissions[1]);
    let artifact = PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default()).unwrap();
    let update = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
    let review = manager.review_activation(&update).unwrap();
    assert_eq!(review.current.as_ref().unwrap().digest, original.digest);
    assert_eq!(review.proposed.digest, update.digest);
    assert!(review.approved.is_empty());
    assert_eq!(
        manager.apply_reviewed(&update, review.epoch).unwrap_err().code,
        DiagnosticCode::PermissionDenied
    );
    assert_eq!(manager.status().active[&original.package].selection, original);

    let undeclared = PermissionScope {
        scope: "undeclared".parse().unwrap(),
        ..required.clone()
    };
    assert_eq!(
        manager
            .approve_activation(&update, review.epoch, &[required.clone(), undeclared].into())
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied
    );
    assert!(!store().grants().unwrap().allows(&artifact, &required));
    manager
        .approve_activation(&update, review.epoch, &[required.clone()].into())
        .unwrap();
    assert!(store().grants().unwrap().allows(&artifact, &required));
    assert!(!store().grants().unwrap().allows(&artifact, &optional));
    assert_eq!(manager.status().active[&original.package].selection, original);

    let independent = fixture::catalog_artifact("studio.independent", "1.0.0", "Independent", None);
    let independent = manager.stage(independent.archive_bytes().to_vec()).unwrap();
    manager
        .apply(ExtensionChange::Enable { selection: independent })
        .unwrap();
    assert_eq!(
        manager.apply_reviewed(&update, review.epoch).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    let refreshed = manager.review_activation(&update).unwrap();
    assert_eq!(refreshed.approved, [required].into());
    assert_eq!(
        manager.apply_reviewed(&update, refreshed.epoch).unwrap().active[&update.package].selection,
        update
    );
    assert!(
        manager
            .approve_activation(&update, manager.status().epoch, &[optional].into())
            .is_err()
    );
    drop(manager);
    drop(host);
    assert_eq!(
        runtime().extensions().status().active[&update.package].selection,
        update
    );
}

#[test]
fn local_archive_install_activates_and_grants_each_new_revision() {
    let directory = tempfile::tempdir().unwrap();
    let store = PackageStore::open(directory.path().join("profile"), ArchiveLimits::default()).unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(store),
    )
    .unwrap();
    let manager = runtime.extensions();
    let archive = |version, scope| {
        let mut manifest = fixture::artifact(version, "Local Archive").manifest().clone();
        manifest.permissions = serde_json::from_value(serde_json::json!([
            {"kind":"projectRead", "scope":scope, "required":false}
        ]))
        .unwrap();
        let artifact = PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default()).unwrap();
        let path = directory.path().join(format!("{version}.golden-extension"));
        std::fs::write(&path, artifact.archive_bytes()).unwrap();
        (path, PermissionScope::from(&artifact.manifest().permissions[0]))
    };
    let (first_path, first_scope) = archive("1.0.0", "read-source");
    let first = manager.install_local_file(&first_path).unwrap();
    assert_eq!(manager.status().active[&first.package].selection, first);
    assert_eq!(
        manager.review_activation(&first).unwrap().approved,
        [first_scope].into()
    );

    let (next_path, next_scope) = archive("1.1.0", "read-replacement");
    let failed = fixture::with_preflight(
        |_| {
            Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Prepare,
                DiagnosticCode::Rejected,
                "rejected update",
            )))
        },
        || manager.install_local_file(&next_path),
    );
    assert_eq!(failed.unwrap_err().code, DiagnosticCode::Rejected);
    assert_eq!(manager.status().active[&first.package].selection, first);
    let next = manager.install_local_file(&next_path).unwrap();
    assert_eq!(manager.status().active[&next.package].selection, next);
    assert_eq!(
        manager.review_activation(&next).unwrap().approved,
        [next_scope.clone()].into()
    );
    manager.revoke_grant(&next, &next_scope).unwrap();
    assert!(manager.review_activation(&next).unwrap().approved.is_empty());
    manager.install_local_file(&next_path).unwrap();
    assert!(manager.review_activation(&next).unwrap().approved.is_empty());
}

#[test]
fn native_review_is_separate_and_fenced_by_the_local_manager() {
    let directory = tempfile::tempdir().unwrap();
    let store = || PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
    let host = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(store()),
    )
    .unwrap();
    let manager = host.extensions();
    let manifest = serde_json::from_value(serde_json::json!({
        "format": "golden.package/1",
        "sdkAbi": 1,
        "id": "fixture.native",
        "name": "Native Review Fixture",
        "version": "1.0.0",
        "permissions": [{"kind":"nativeHelper","scope":"windows-x64","required":true}],
        "variants": [{"id":"windows-x64","os":"windows","arch":"x86_64","execution":"nativeHelper","path":"helper.exe"}]
    }))
    .unwrap();
    let artifact = PackageArtifact::pack(
        manifest,
        [("helper.exe".parse().unwrap(), b"review fixture".to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let selection = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
    let ordinary = manager.review_activation(&selection).unwrap();
    let permission = PermissionScope::from(&artifact.manifest().permissions[0]);
    assert_eq!(
        manager
            .approve_activation(&selection, ordinary.epoch, &[permission.clone()].into())
            .unwrap_err()
            .code,
        DiagnosticCode::Unsupported
    );
    if !cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        assert_eq!(
            manager.review_native_helper(&selection).unwrap_err().code,
            DiagnosticCode::Unsupported
        );
        return;
    }
    assert_eq!(
        manager.activate_local(&selection, ordinary.epoch).unwrap_err().code,
        DiagnosticCode::PermissionDenied
    );
    assert!(!store().grants().unwrap().allows(&artifact, &permission));

    let (epoch, review) = manager.review_native_helper(&selection).unwrap();
    let independent = fixture::artifact("1.0.0", "Active");
    let independent = manager.stage(independent.archive_bytes().to_vec()).unwrap();
    manager
        .apply(ExtensionChange::Enable { selection: independent })
        .unwrap();
    assert_eq!(
        manager.approve_native_helper(&review, epoch).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    let (epoch, review) = manager.review_native_helper(&selection).unwrap();
    assert_eq!(review.target.executable.bytes as usize, b"review fixture".len());
    manager.approve_native_helper(&review, epoch).unwrap();
    assert!(store().grants().unwrap().allows(&artifact, &permission));
    assert!(!manager.status().active.contains_key(&selection.package));
    manager.revoke_grant(&selection, &permission).unwrap();
    assert!(!store().grants().unwrap().allows(&artifact, &permission));
}

#[test]
fn a_newer_candidate_finishes_while_older_preflight_is_suspended() {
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
    let b = stage("1.1.0", "B");
    let c = stage("1.2.0", "C");
    manager.apply(ExtensionChange::Enable { selection: a.clone() }).unwrap();
    let old = runtime.extension_registry().lease(&a.package).unwrap();
    let (entered, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let other = runtime.clone();
    let worker = thread::spawn(move || {
        fixture::with_preflight(
            move |_| {
                entered.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(8)).unwrap();
                Ok(())
            },
            || other.extensions().apply(ExtensionChange::Update { selection: b }),
        )
    });
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(manager.status().active[&a.package].selection, a);
    manager.apply(ExtensionChange::Update { selection: c.clone() }).unwrap();
    let live = runtime.extension_registry();
    release.send(()).unwrap();
    assert_eq!(
        worker.join().unwrap().unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert!(Arc::ptr_eq(&live, &runtime.extension_registry()));
    assert_eq!(manager.status().active[&c.package].selection, c);
    assert!(manager.status().candidate.is_none());
    assert_eq!(old.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
}

#[test]
fn second_consumer_preflight_failure_keeps_the_entire_live_dependency_graph() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let stage =
        |artifact: golden_core::extensions::PackageArtifact| manager.stage(artifact.archive_bytes().to_vec()).unwrap();
    let original = stage(fixture::artifact("1.0.0", "Publisher"));
    let update = stage(fixture::artifact("1.1.0", "New publisher"));
    let first = stage(fixture::catalog_artifact(
        "studio.catalog-first",
        "1.0.0",
        "First consumer",
        Some("fixture.folders"),
    ));
    let second = stage(fixture::catalog_artifact(
        "studio.catalog-second",
        "1.0.0",
        "Second consumer",
        Some("fixture.folders"),
    ));
    let independent = stage(fixture::catalog_artifact(
        "studio.unrelated",
        "1.0.0",
        "Unrelated",
        None,
    ));
    for selection in [&original, &first, &second, &independent] {
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap();
    }
    let live = runtime.extension_registry();
    let active = manager.status().active;
    let cursor = runtime.read_model().current_cursor();
    let visited = Rc::new(RefCell::new(Vec::new()));
    let record = visited.clone();
    let fail = second.package.clone();
    let failed = fixture::with_preflight(
        move |entry| {
            record.borrow_mut().push(entry.package.package.clone());
            if entry.package.package == fail {
                return Err(Box::new(Diagnostic::new(
                    DiagnosticPhase::Prepare,
                    DiagnosticCode::Rejected,
                    "second consumer could not prepare",
                )));
            }
            Ok(())
        },
        || {
            manager.apply(ExtensionChange::Update {
                selection: update.clone(),
            })
        },
    )
    .unwrap_err();
    assert_eq!(failed.package, Some(second.package.clone()));
    assert_eq!(
        visited.borrow().as_slice(),
        [original.package.clone(), first.package.clone(), second.package.clone()]
    );
    assert!(Arc::ptr_eq(&live, &runtime.extension_registry()));
    assert_eq!(manager.status().active, active);
    assert_eq!(runtime.read_model().current_cursor(), cursor);
    assert_eq!(manager.status().confirmed_enabled[&original.package], original.digest);

    let published = manager
        .apply(ExtensionChange::Update {
            selection: update.clone(),
        })
        .unwrap();
    assert_eq!(published.active[&original.package].selection, update);
    assert_ne!(
        published.active[&first.package].generation,
        active[&first.package].generation
    );
    assert_ne!(
        published.active[&second.package].generation,
        active[&second.package].generation
    );
    assert_eq!(published.active[&independent.package], active[&independent.package]);
}

#[test]
fn revocation_updates_the_live_catalog_when_recovery_preflight_fails() {
    let directory = tempfile::tempdir().unwrap();
    let open = || PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<CatalogNode>().unwrap(),
        UiProjectFileSpec::default(),
        Some(open()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let mut manifest = fixture::artifact("1.0.0", "Needs local access").manifest().clone();
    manifest.permissions = vec![
        serde_json::from_value(serde_json::json!({
            "kind": "projectRead", "scope": "read-project", "required": true
        }))
        .unwrap(),
    ];
    let artifact = PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default()).unwrap();
    let permission = PermissionScope::from(&artifact.manifest().permissions[0]);
    let selected = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
    open().set_grant(&artifact, &permission, true).unwrap();
    let healthy_artifact = fixture::catalog_artifact("studio.healthy", "1.0.0", "Other folder", None);
    let healthy = manager.stage(healthy_artifact.archive_bytes().to_vec()).unwrap();
    for selection in [&selected, &healthy] {
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap();
    }
    let unaffected = manager.status().active[&healthy.package].clone();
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
    assert!(created.acknowledgement.success);
    let before = runtime.read_model().current_snapshot();
    let status = fixture::with_preflight(
        |_| {
            Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Prepare,
                DiagnosticCode::Rejected,
                "recovery failed",
            )))
        },
        || manager.revoke_grant(&selected, &permission),
    )
    .unwrap();
    assert!(!open().grants().unwrap().allows(&artifact, &permission));
    assert_eq!(status.active[&healthy.package], unaffected);
    assert!(!status.active.contains_key(&selected.package));
    assert_eq!(
        status.candidate.unwrap().diagnostic.unwrap().code,
        DiagnosticCode::Rejected
    );
    let after = runtime.read_model().current_snapshot();
    assert_eq!(after.history, before.history);
    assert_eq!(after.nodes.len(), before.nodes.len());
    let catalog = &after
        .nodes
        .iter()
        .find(|node| node.node_id == root)
        .unwrap()
        .creatable_user_items;
    assert!(catalog.iter().all(|item| item.node_type != CATALOG_TYPE));
    assert!(
        catalog
            .iter()
            .any(|item| item.node_type == "blueprint::extensions::studio.healthy:folder")
    );
}

#[test]
fn declarative_catalog_is_live_and_project_replacement_keeps_one_registry() {
    const EMBEDDED_SETTINGS: &str = "blueprint::extensions::authored::fixture.folders:settings";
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
    let other = fixture::tree_artifact("fixture.other", "fixture.other");
    let other = manager.stage(other.archive_bytes().to_vec()).unwrap();
    manager.apply(ExtensionChange::Enable { selection: other }).unwrap();
    let invalid = fixture::tree_artifact("fixture.folders", "fixture.other");
    let refused = manager.stage(invalid.archive_bytes().to_vec()).unwrap();
    assert_eq!(
        manager
            .apply(ExtensionChange::Enable { selection: refused })
            .unwrap_err()
            .code,
        DiagnosticCode::InvalidPayload
    );
    let artifact = fixture::tree_artifact("fixture.folders", "fixture.folders");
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
    assert!(visible.nodes.iter().all(|node| {
        node.creatable_user_items
            .iter()
            .all(|item| item.node_type != EMBEDDED_SETTINGS)
    }));
    let item = visible
        .nodes
        .iter()
        .flat_map(|node| &node.creatable_user_items)
        .find(|item| item.node_type == CATALOG_TYPE)
        .unwrap();
    assert_eq!(item.menu_path, ["Templates"]);
    assert!(item.icon.as_deref().unwrap().starts_with("data:image/svg+xml,"));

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
    let refused = runtime
        .apply_ui_transaction(
            UiEditIntent::CreateUserItem {
                parent: root,
                node_type: EMBEDDED_SETTINGS.into(),
                label: None,
                initial_params: Vec::new(),
            },
            None,
        )
        .unwrap();
    assert!(!refused.acknowledgement.success);
    runtime
        .capture_app(|engine| {
            let item = engine
                .catalog_creatable_items(engine.root)
                .into_iter()
                .find(|item| item.node_type == CATALOG_TYPE)
                .unwrap();
            assert_eq!(item.menu_path, ["Templates"]);
            assert!(item.icon.is_some());
            assert!(engine.prepare_blueprint_catalog_tree(CATALOG_TYPE, "script").is_none());
            let first = engine.prepare_blueprint_catalog_tree(CATALOG_TYPE, "folder").unwrap();
            let second = engine.prepare_blueprint_catalog_tree(CATALOG_TYPE, "folder").unwrap();
            assert_ne!(first.node.node_data().meta.uuid, second.node.node_data().meta.uuid);
            assert_ne!(
                first.children[0].node.node_data().meta.uuid,
                second.children[0].node.node_data().meta.uuid
            );
            assert_eq!(
                first.children[0].children[0].node.node_data().meta.decl_id.0.as_str(),
                "amount"
            );
        })
        .unwrap();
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
    let restored_parent = created.acknowledgement.created_node.unwrap().node_id;
    assert!(
        runtime
            .capture_app(move |engine| engine
                .catalog_creatable_items(restored_parent)
                .iter()
                .all(|item| item.node_type != CATALOG_TYPE))
            .unwrap()
    );
    let refused = runtime
        .apply_ui_transaction(
            UiEditIntent::CreateUserItem {
                parent: restored_parent,
                node_type: CATALOG_TYPE.into(),
                label: None,
                initial_params: Vec::new(),
            },
            None,
        )
        .unwrap();
    assert!(!refused.acknowledgement.success);
    let inspect = || {
        runtime
            .capture_app(|engine| {
                use golden_core::{node::Node, parameter::ParamValue};
                let wrapper = engine
                    .nodes
                    .iter()
                    .find(|(_, node)| node.node_data().meta.label == "Extension folder")
                    .unwrap()
                    .1;
                let settings = wrapper.node_data().first_child.unwrap();
                let identity = engine.authored_extension_type(settings).unwrap();
                assert_eq!(identity.id.to_string(), "fixture.folders:settings");
                let amount = engine.nodes.get(settings).unwrap().node_data().first_child.unwrap();
                assert_eq!(
                    engine.nodes.get(amount).unwrap().engine_param_snapshot().unwrap().value,
                    ParamValue::Float(0.5)
                );
            })
            .unwrap();
    };
    inspect();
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
    inspect();
    assert!(
        runtime
            .capture_app(|engine| engine.prepare_blueprint_catalog_tree(CATALOG_TYPE, "folder").is_none())
            .unwrap()
    );
    assert!(!after_removal.nodes.iter().any(|node| {
        node.creatable_user_items
            .iter()
            .any(|item| item.node_type == CATALOG_TYPE)
    }));
    assert!(manager.status().installed.contains_key(&selected.package));
    let path = directory.path().join("embedded-settings.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: path.to_string_lossy().into(),
            ui_state: None,
        })
        .unwrap();
    runtime
        .replace_project(ProjectReplacement {
            engine: load_sparse_project_file::<CatalogNode, _>(&path).unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "reopen embedded settings without the package".into(),
            recover: false,
        })
        .unwrap();
    inspect();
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
    let previous_guard = previous.guard();
    assert!(previous_guard.is_current());
    drop(first);
    assert!(previous.check().is_err());
    assert!(!previous_guard.is_current());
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
    let current_guard = current.guard();
    assert!(current_guard.is_current());
    restored.extensions().shutdown();
    assert!(current.check().is_err());
    assert!(!current_guard.is_current());
}
