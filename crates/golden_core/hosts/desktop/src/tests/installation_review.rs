use super::*;
use crate::extension_manager::installation::{Installations, Observer, commit};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_engine::{
    app::ProjectLifecycle,
    application::ProductionRuntime,
    engine::Engine,
    extensions::{
        ExtensionManagerReply as Reply, InstallPlanPhase as Phase, InstallProgress, InstallTarget, PackageApproval,
        PermissionScope,
    },
    node::Folder,
    ui_sync::UiProjectFileSpec,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::sync::{Arc, Mutex};

#[path = "official_catalog.rs"]
mod official_catalog;

golden_engine::define_node_enum!(
    enum TestNode {}
);
impl ProjectLifecycle for TestNode {}

fn fixture() -> (Installations, Server, PackageArtifact) {
    releases(false)
}

fn releases(updates: bool) -> (Installations, Server, PackageArtifact) {
    let pack = |id: &str, dependencies: Value, permissions: Value| {
        PackageArtifact::pack(
            serde_json::from_value(json!({"format":"golden.package/1","sdkAbi":1,"id":id,
                "name":id,"version":"1.0.0","dependencies":dependencies,"permissions":permissions}))
            .unwrap(),
            BTreeMap::new(),
            ArchiveLimits::MAXIMUM,
        )
        .unwrap()
    };
    let leaf = pack(
        "example.leaf",
        json!([{"id":"example.middle","range":"^1","source":{"kind":"git","url":GIT}}]),
        json!([]),
    );
    let middle = pack("example.middle", json!([{"id":"example.base","range":"^1"}]), json!([]));
    let base = pack(
        "example.base",
        json!([]),
        json!([
            {"kind":"network","scope":"preview","required":true},
            {"kind":"file","scope":"optional","required":false}
        ]),
    );
    let signer = Ed25519KeyPair::from_seed_unchecked(&[12; 32]).unwrap();
    let keys = [signer.public_key().as_ref().try_into().unwrap()];
    let mut archives = BTreeMap::new();
    let mut rows = Vec::new();
    for version in if updates {
        vec!["1.0.0", "1.1.0", "2.0.0"]
    } else {
        vec!["1.0.0"]
    } {
        let mut manifest = base.manifest().clone();
        manifest.version = version.parse().unwrap();
        let archive = PackageArtifact::pack(manifest, BTreeMap::new(), ArchiveLimits::MAXIMUM).unwrap();
        let path = format!("/base-{version}.golden-extension");
        rows.push(
            json!({"manifest":archive.manifest(),"size":archive.archive_bytes().len(),
            "url":format!("https://catalog.example.test{path}"),"sha256":archive.digest(),"withdrawn":false}),
        );
        archives.insert(path, archive.archive_bytes().to_vec());
    }
    let payload =
        json!({"format":"golden.catalog/1","sequence":if updates {2}else{1},"publishedAt":10,"expiresAt":4102444800u64,
        "packages":[{"id":"example.base","publisher":"Studio","repository":"https://code.example.test/team/base",
        "releases":rows}]})
        .to_string();
    let envelope =
        json!({"payload":STANDARD.encode(&payload),"signature":STANDARD.encode(signer.sign(payload.as_bytes()))})
            .to_string();
    let official = OfficialIndex::verify(envelope.as_bytes(), &keys).unwrap();
    let local = leaf.clone();
    let server = Server::start(move |path| {
        Some(match path {
            "/repos/example/package/releases?per_page=50&page=1" => json!([github(&leaf)]).to_string().into_bytes(),
            "/example/package/releases/download/v1.0.0/package.golden-extension" => leaf.archive_bytes().to_vec(),
            INDEX => index(&middle).to_string().into_bytes(),
            FILE => middle.archive_bytes().to_vec(),
            _ => return archives.get(path).cloned(),
        })
    });
    (Installations::new(Some(official.into())), server, local)
}

fn runtime(dir: &tempfile::TempDir) -> ProductionRuntime<TestNode> {
    ProductionRuntime::with_extension_store(
        Engine::new(Folder::new("root").into()),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap()
}

#[test]
fn optional_source_is_private_until_approved_and_reuses_the_original_local_archive() {
    use golden_engine::extensions::{InstallPlanRef, InstallRevision as Revision};
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _entered = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let store = PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
    let runtime = runtime(&dir);
    let (plans, server, _) = fixture();
    let local = PackageArtifact::pack(
        serde_json::from_value(json!({
            "format":"golden.package/1","sdkAbi":1,"id":"example.optional","version":"1.0.0","name":"Optional",
            "dependencies":[{"id":"example.middle","range":"^1","optional":true}]
        }))
        .unwrap(),
        Default::default(),
        ArchiveLimits::MAXIMUM,
    )
    .unwrap();
    let file = dir.path().join("chosen.golden-extension");
    let middle: PackageId = "example.middle".parse().unwrap();
    let observe: Observer = Arc::new(|_| {});
    let start = || {
        std::fs::write(&file, local.archive_bytes()).unwrap();
        let Reply::Plan { review } = plans
            .acquire(
                &runtime,
                InstallTarget::LocalFile {},
                Some(file.clone()),
                server.session(Default::default()),
                observe.clone(),
            )
            .unwrap()
        else {
            panic!()
        };
        std::fs::remove_file(&file).unwrap();
        assert_eq!(review.items.len(), 1);
        assert_eq!(review.items[0].optional[0].id, middle);
        review.plan
    };
    let toggle = |plan: InstallPlanRef, selected| {
        plans
            .revise(
                &runtime,
                plan,
                Revision::Optional {
                    consumer: local.manifest().id.clone(),
                    package: middle.clone(),
                    selected,
                },
                observe.clone(),
            )
            .unwrap()
    };
    let request = |plan| {
        let Reply::SourceNeeded {
            plan: next,
            package,
            has_options: true,
            ..
        } = toggle(plan, true)
        else {
            panic!()
        };
        assert_eq!(package, middle);
        assert_ne!(plan, next);
        assert!(runtime.extensions().review_installation(plan).is_err());
        next
    };
    let source = |plan, url: &str| {
        plans.revise(
            &runtime,
            plan,
            Revision::Source {
                package: middle.clone(),
                url: url.parse().unwrap(),
            },
            observe.clone(),
        )
    };
    let missing = request(start());
    let Reply::Plan { review } = plans
        .revise(&runtime, missing, Revision::RequiredOnly, observe.clone())
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(review.items.len(), 1);
    let missing = request(review.plan);
    assert!(source(missing, GITHUB).is_err());
    assert!(store.profile().unwrap().installed.is_empty());
    let missing = request(start());
    let Reply::Plan { review } = source(missing, GIT).unwrap() else {
        panic!()
    };
    assert_eq!(review.items.len(), 3);
    assert_eq!(review.items.last().unwrap().selection.digest, local.digest());
    assert!(store.profile().unwrap().installation_lock.is_empty());
    let Reply::Plan { review } = toggle(review.plan, false) else {
        panic!()
    };
    assert_eq!(review.items.len(), 1);
    let Reply::Plan { review } = toggle(review.plan, true) else {
        panic!()
    };
    assert_eq!(review.items.len(), 3);
    let approvals = review
        .items
        .iter()
        .map(|item| PackageApproval {
            selection: item.selection.clone(),
            reenable: false,
            grants: item
                .permissions
                .iter()
                .filter(|n| n.required)
                .map(PermissionScope::from)
                .collect(),
        })
        .collect();
    commit(&runtime, review.plan, approvals, vec![], observe).unwrap();
    let lock = store.profile().unwrap().installation_lock;
    assert_eq!(lock.source_pins[&middle], GIT.parse().unwrap());
    assert!(lock.packages[&local.manifest().id].dependencies[0].optional);
}

#[test]
fn repair_reopens_the_lock_update_respects_consumers_and_promotion_protects_a_dependency() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _entered = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let store = PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
    let current = runtime(&dir);
    let (old, server, _) = fixture();
    let stage = |plans: &Installations, server: &Server, target| {
        plans.acquire(
            &current,
            target,
            None,
            server.session(Default::default()),
            Arc::new(|_| {}),
        )
    };
    let apply = |reply: Reply| {
        let Reply::Plan { review } = reply else { panic!() };
        let approvals = review
            .items
            .iter()
            .map(|item| PackageApproval {
                selection: item.selection.clone(),
                reenable: false,
                grants: item
                    .permissions
                    .iter()
                    .filter(|n| n.required)
                    .map(PermissionScope::from)
                    .collect(),
            })
            .collect();
        commit(&current, review.plan, approvals, vec![], Arc::new(|_| {})).unwrap()
    };
    let first = apply(
        stage(
            &old,
            &server,
            InstallTarget::Git {
                url: GITHUB.parse().unwrap(),
                version: None,
            },
        )
        .unwrap(),
    );
    let base: PackageId = "example.base".parse().unwrap();
    let leaf: PackageId = "example.leaf".parse().unwrap();
    let before = store.profile().unwrap();
    let archive = dir
        .path()
        .join("content")
        .join(format!("{}.golden-extension", first.locked[&base].digest));
    std::fs::remove_file(&archive).unwrap();
    let (new, server, _) = releases(true);
    let repair = stage(&new, &server, InstallTarget::Repair { package: leaf.clone() }).unwrap();
    assert!(!archive.exists());
    let restored = apply(repair);
    assert!(archive.exists());
    assert_eq!(store.profile().unwrap(), before);
    let offered = new.official_updates(&restored, None);
    assert_eq!(offered[0].version.to_string(), "2.0.0");
    let issue = stage(
        &new,
        &server,
        InstallTarget::Update {
            package: base.clone(),
            version: Some(offered[0].version.clone()),
        },
    )
    .unwrap_err();
    assert!(issue.message.contains("example.middle"), "{issue}");
    assert!(issue.message.contains("example.leaf"), "{issue}");
    assert_eq!(store.profile().unwrap(), before);
    let updated = apply(
        stage(
            &new,
            &server,
            InstallTarget::Update {
                package: base.clone(),
                version: None,
            },
        )
        .unwrap(),
    );
    assert_eq!(updated.locked[&base].version.to_string(), "1.1.0");
    assert!(updated.locked[&base].root.is_none());
    let promoted = apply(
        new.plan(
            &current,
            InstallTarget::Installed {
                selection: updated.active[&base].selection.clone(),
                promote: true,
            },
            None,
            true,
            Arc::new(|_| {}),
        )
        .unwrap(),
    );
    assert!(promoted.locked[&base].root.is_some());
    let manager = current.extensions();
    let review = manager.plan_removal(&leaf, false, false, true).unwrap();
    let after = manager
        .commit(manager.prepare_installation(review.plan, &[], &[]).unwrap())
        .unwrap();
    assert_eq!(after.installed.len(), 1);
    assert!(after.locked[&base].root.is_some());
    assert_eq!(
        runtime(&dir).extensions().status().active[&base].selection,
        updated.active[&base].selection
    );
}

#[test]
fn three_sources_share_review_and_only_exact_consent_publishes_the_graph() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _entered = rt.enter();
    let (plans, server, local) = fixture();
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(&dir);
    let manager = runtime.extensions();
    let store = PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
    let before = store.profile().unwrap();
    let Reply::OfficialCatalog {
        configured: true,
        fresh: true,
        releases,
    } = plans.catalog(None)
    else {
        panic!()
    };
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].publisher, "Studio");
    let file = dir.path().join("chosen.golden-extension");
    std::fs::write(&file, local.archive_bytes()).unwrap();
    for (target, path, count) in [
        (
            InstallTarget::Official {
                package: releases[0].package.clone(),
                version: None,
            },
            None,
            1,
        ),
        (InstallTarget::LocalFile {}, Some(file), 3),
        (
            InstallTarget::Git {
                url: GITHUB.parse().unwrap(),
                version: None,
            },
            None,
            3,
        ),
    ] {
        let events = Arc::new(Mutex::new(Vec::new()));
        let log = events.clone();
        let observer: Observer = Arc::new(move |e| log.lock().unwrap().push(e));
        let Reply::Plan { review } = plans
            .acquire(
                &runtime,
                target.clone(),
                path,
                server.session(Default::default()),
                observer.clone(),
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(review.items.len(), count);
        assert_eq!(review.target, review.items.last().unwrap().selection.package);
        assert_eq!(*review, manager.review_installation(review.plan).unwrap());
        assert_eq!(store.profile().unwrap(), before);
        {
            let events = events.lock().unwrap();
            assert!(events.iter().all(|e| e.plan == review.plan));
            assert_eq!(events[0].phase, Phase::Resolving);
            assert!(events.iter().any(|e| e.phase == Phase::Fetching && e.requests > 0));
            assert!(
                events
                    .iter()
                    .any(|e| e.phase == Phase::Verifying && e.bytes != golden_engine::extensions::WireCounter::new(0))
            );
            assert_eq!(events.last().unwrap().phase, Phase::AwaitingReview);
        }
        let mut approvals: Vec<_> = review
            .items
            .iter()
            .map(|item| PackageApproval {
                selection: item.selection.clone(),
                grants: Default::default(),
                reenable: false,
            })
            .collect();
        assert!(commit(&runtime, review.plan, approvals.clone(), vec![], observer.clone()).is_err());
        assert_eq!(store.profile().unwrap(), before);
        if count == 3 {
            assert!(
                review.items[0]
                    .required_by
                    .contains_key(&review.items[1].selection.package)
            );
            assert!(review.items[1].required_by.contains_key(&review.target));
        }
        if !matches!(target, InstallTarget::Git { .. }) {
            plans.cancel(&runtime, review.plan).unwrap();
            assert!(manager.review_installation(review.plan).is_err());
            assert_eq!(store.profile().unwrap(), before);
            continue;
        }
        let base = &review.items[0];
        let need = base.permissions.iter().find(|need| need.required).unwrap();
        approvals[0].grants.insert(PermissionScope::from(need));
        let status = commit(&runtime, review.plan, approvals, vec![], observer).unwrap();
        assert_eq!(status.active.len(), 3);
        assert_eq!(store.profile().unwrap().enabled.len(), 3);
        let installed = manager.installed_artifact(&base.selection).unwrap();
        for need in &base.permissions {
            assert_eq!(
                store
                    .profile()
                    .unwrap()
                    .grants
                    .allows(&installed, &PermissionScope::from(need)),
                need.required
            );
        }
        let events: Vec<_> = events.lock().unwrap().iter().map(|e| e.phase).collect();
        assert!(events.ends_with(&[Phase::Preparing, Phase::Activating, Phase::Confirming]));
        assert!(plans.cancel(&runtime, review.plan).is_err());
    }
}

#[test]
fn cancel_during_download_or_before_cutover_does_not_publish() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _entered = rt.enter();
    let (plans, server, _) = fixture();
    let plans = Arc::new(plans);
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(&dir);
    let store = PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
    let before = store.profile().unwrap();
    for phase in [Phase::Fetching, Phase::Activating] {
        let caller = runtime.clone();
        let handle = plans.clone();
        let observer: Observer = Arc::new(move |event: InstallProgress| {
            if event.phase == phase {
                handle.cancel(&caller, event.plan).unwrap();
            }
        });
        let result = plans
            .acquire(
                &runtime,
                InstallTarget::Git {
                    url: GITHUB.parse().unwrap(),
                    version: None,
                },
                None,
                server.session(Default::default()),
                observer.clone(),
            )
            .unwrap();
        if phase == Phase::Fetching {
            assert!(matches!(result, Reply::Cancelled));
        } else {
            let Reply::Plan { review } = result else { panic!() };
            let approvals = review
                .items
                .iter()
                .map(|item| PackageApproval {
                    selection: item.selection.clone(),
                    grants: item
                        .permissions
                        .iter()
                        .filter(|need| need.required)
                        .map(PermissionScope::from)
                        .collect(),
                    reenable: false,
                })
                .collect();
            assert!(commit(&runtime, review.plan, approvals, vec![], observer).is_err());
        }
        assert_eq!(store.profile().unwrap(), before);
        assert!(runtime.extensions().status().active.is_empty());
    }
}
