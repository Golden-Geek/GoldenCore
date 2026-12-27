use super::*;
use golden_engine::extensions::InstallRevision;
use std::fs;

const ENDPOINT: &str = "https://catalog.example.test/list";

fn signer() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap()
}

fn keys() -> Vec<[u8; 32]> {
    vec![signer().public_key().as_ref().try_into().unwrap()]
}

fn envelope(sequence: u64, version: &str) -> Vec<u8> {
    envelope_for_apps(sequence, version, None)
}

fn envelope_for_apps(sequence: u64, version: &str, apps: Option<&[&str]>) -> Vec<u8> {
    let a = package(version, true);
    let mut payload = json!({
        "format":"golden.catalog/1","sequence":sequence,"publishedAt":10,"expiresAt":4102444800u64,
        "packages":[{"id":a.manifest().id,"publisher":"Studio","repository":GIT,"releases":[{
            "manifest":a.manifest(),"size":a.archive_bytes().len(),"withdrawn":false,"sha256":a.digest(),
            "url":format!("https://catalog.example.test/{version}.golden-extension")
        }]}]
    });
    if let Some(apps) = apps {
        payload["packages"][0]["apps"] = json!(apps);
    }
    let payload = payload.to_string();
    serde_json::to_vec(&json!({"payload":STANDARD.encode(&payload),
        "signature":STANDARD.encode(signer().sign(payload.as_bytes()))}))
    .unwrap()
}

#[test]
fn shared_catalog_discovery_filters_the_declared_application() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(&dir);
    let registry = runtime.extension_registry();
    let host = registry.description();
    let mut other_host = host.clone();
    other_host.id = "other".parse().unwrap();
    let index = OfficialIndex::verify(&envelope_for_apps(1, "1.0.0", Some(&[host.id.as_str()])), &keys()).unwrap();
    assert_eq!(index.listings(Some(host)).len(), 1);
    assert!(index.listings(Some(&other_host)).is_empty());
}

#[test]
fn publication_streams_keep_separate_sequence_floors() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("extension-catalog-v1.json"), envelope(8, "2.0.0")).unwrap();
    fs::write(
        dir.path().join("extension-catalog-library-v1.json"),
        envelope(4, "1.1.0"),
    )
    .unwrap();
    let catalog = OfficialCatalog::new(ENDPOINT.parse().unwrap(), keys(), &envelope(3, "1.0.0"))
        .unwrap()
        .with_cache_namespace("library".parse().unwrap())
        .with_cache_dir(dir.path());
    assert_eq!(catalog.snapshot().sequence(), 4);
}

#[tokio::test]
async fn cache_checks_seed_disk_and_live_revisions_before_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("extension-catalog-v1.json");
    let seed = envelope(2, "1.0.0");
    let newer = envelope(4, "1.2.0");
    let endpoint: Url = ENDPOINT.parse().unwrap();
    assert!(OfficialCatalog::new(endpoint.clone(), vec![[0; 32]], &seed).is_err());
    assert!(OfficialCatalog::new("http://catalog.example.test/list".parse().unwrap(), keys(), &seed).is_err());
    let open = || {
        OfficialCatalog::new(endpoint.clone(), keys(), &seed)
            .unwrap()
            .with_cache_dir(dir.path())
    };
    for bad in [vec![0; MAX_METADATA + 1], envelope(1, "1.0.0"), envelope(2, "2.0.0")] {
        fs::write(&path, bad).unwrap();
        assert_eq!(open().snapshot().envelope(), seed);
    }
    let catalog = open();
    let competing = open();
    let response = Arc::new(Mutex::new(envelope(3, "1.1.0")));
    let bytes = response.clone();
    let server = Server::start(move |_| Some(bytes.lock().unwrap().clone()));
    let mut session = server.session(Default::default());
    catalog.refresh(&mut session, 12).await.unwrap();
    let held = catalog.snapshot();
    assert_eq!(held.sequence(), 3);
    *response.lock().unwrap() = newer.clone();
    catalog.refresh(&mut session, 12).await.unwrap();
    assert_eq!(held.sequence(), 3);
    assert_eq!(open().snapshot().envelope(), newer);
    let mut tampered = newer.clone();
    let pos = tampered.len() - 9;
    tampered[pos] = if tampered[pos] == b'a' { b'b' } else { b'a' };
    for (body, now) in [
        (tampered, 12),
        (envelope(3, "1.1.0"), 12),
        (envelope(4, "1.3.0"), 12),
        (envelope(5, "1.3.0"), 4102444800),
        (envelope(5, "1.3.0"), 9),
    ] {
        *response.lock().unwrap() = body;
        assert!(catalog.refresh(&mut session, now).await.is_err());
        assert_eq!(catalog.snapshot().envelope(), newer);
        assert_eq!(fs::read(&path).unwrap(), newer);
    }
    *response.lock().unwrap() = envelope(3, "1.1.0");
    assert!(competing.refresh(&mut session, 12).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), newer);
    *response.lock().unwrap() = envelope(5, "1.3.0");
    let lock = fs::File::open(path.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    assert!(catalog.refresh(&mut session, 12).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), newer);
    assert_eq!(catalog.snapshot().envelope(), newer);
}

#[test]
fn refreshed_catalog_serves_new_plans_but_keeps_existing_review_pinned() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _entered = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(&dir);
    let source = OfficialCatalog::new(ENDPOINT.parse().unwrap(), keys(), &envelope(1, "1.0.0")).unwrap();
    let plans = Installations::new(Some(source.with_cache_dir(dir.path())));
    let list = Arc::new(Mutex::new(envelope(2, "1.1.0")));
    let remote = list.clone();
    let server = Server::start(move |path| match path {
        "/list" => Some(remote.lock().unwrap().clone()),
        "/1.1.0.golden-extension" => Some(package("1.1.0", true).archive_bytes().to_vec()),
        "/1.2.0.golden-extension" => Some(package("1.2.0", true).archive_bytes().to_vec()),
        _ => None,
    });
    let local = PackageArtifact::pack(
        serde_json::from_value(json!({
            "format":"golden.package/1","sdkAbi":1,"id":"example.local","name":"Local","version":"1.0.0",
            "dependencies":[{"id":"example.package","range":"^1","optional":true}]
        }))
        .unwrap(),
        Default::default(),
        ArchiveLimits::MAXIMUM,
    )
    .unwrap();
    let path = dir.path().join("root.golden-extension");
    fs::write(&path, local.archive_bytes()).unwrap();
    let observe: Observer = Arc::new(|_| {});
    let select = |offline| {
        let session = server.session(DownloadLimits {
            requests: if offline { 0 } else { 10 },
            ..Default::default()
        });
        let progress = session.progress();
        let Reply::Plan { review } = plans
            .acquire(
                &runtime,
                InstallTarget::LocalFile {},
                Some(path.clone()),
                session,
                observe.clone(),
            )
            .unwrap()
        else {
            panic!()
        };
        (review.plan, progress.borrow().requests)
    };
    let (offline, count) = select(true);
    assert_eq!(count, 0);
    plans.cancel(&runtime, offline).unwrap();
    let (open, count) = select(false);
    assert_eq!(count, 1);
    *list.lock().unwrap() = envelope(3, "1.2.0");
    plans.refresh_with(&mut server.session(Default::default())).unwrap();
    let Reply::OfficialCatalog { releases, .. } = plans.catalog(None) else {
        panic!()
    };
    assert_eq!(releases[0].version.to_string(), "1.2.0");
    let add = |plan| {
        let Reply::Plan { review } = plans
            .revise(
                &runtime,
                plan,
                InstallRevision::Optional {
                    consumer: local.manifest().id.clone(),
                    package: releases[0].package.clone(),
                    selected: true,
                },
                observe.clone(),
            )
            .unwrap()
        else {
            panic!()
        };
        let digest = review.items[0].selection.digest;
        plans.cancel(&runtime, review.plan).unwrap();
        digest
    };
    assert_eq!(add(open), package("1.1.0", true).digest());
    assert_eq!(add(select(false).0), package("1.2.0", true).digest());
    assert!(runtime.extensions().status().installed.is_empty());
}
