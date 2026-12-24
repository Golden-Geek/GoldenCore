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

golden_engine::define_node_enum!(
    enum TestNode {}
);
impl ProjectLifecycle for TestNode {}

fn fixture() -> (Installations, Server, PackageArtifact) {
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
    let payload = json!({"format":"golden.catalog/1","sequence":1,"publishedAt":10,"expiresAt":4102444800u64,
        "packages":[{"id":"example.base","publisher":"Studio","repository":"https://code.example.test/team/base",
        "releases":[{"manifest":base.manifest(),"size":base.archive_bytes().len(),"url":"https://catalog.example.test/base.golden-extension",
            "sha256":base.digest(),"withdrawn":false}]}]}).to_string();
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
            "/base.golden-extension" => base.archive_bytes().to_vec(),
            _ => return None,
        })
    });
    (Installations::new(Some(official)), server, local)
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
    } = plans.catalog()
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
