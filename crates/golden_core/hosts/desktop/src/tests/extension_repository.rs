use super::*;
use golden_engine::extensions::PackageStore;
use serde_json::{Value, json};

#[path = "installation_review.rs"]
mod installation_review;
#[path = "release_server.rs"]
mod release_server;
use golden_engine::extensions::{HostDescription, PackageRevision};
use release_server::Server;

// Probe individual releases without starting a full graph installation.
impl ReleaseSession {
    async fn compatible(
        &mut self,
        repository: &GitRepository,
        requested: Option<&PackageVersion>,
        expected: Option<&PackageId>,
        host: &HostDescription,
        active: &BTreeMap<PackageId, PackageRevision>,
    ) -> ContractResult<PackageArtifact> {
        let mut identity = expected.cloned();
        let mut blocked = None;
        for release in self.enumerate(repository).await? {
            if requested.map_or_else(|| release.is_prerelease(), |version| version != release.version()) {
                continue;
            }
            let artifact = self.fetch(&release, identity.as_ref()).await?;
            identity.get_or_insert_with(|| artifact.manifest().id.clone());
            let report = artifact.offline_compatibility(host, active)?;
            if report.compatible {
                return Ok(artifact);
            }
            if blocked.is_none() {
                blocked = report
                    .diagnostics
                    .into_iter()
                    .find(|row| row.blocking)
                    .map(|row| Box::new(row.diagnostic));
            }
        }
        Err(blocked.unwrap_or_else(|| {
            command_error(
                DiagnosticCode::Unavailable,
                "No matching release with a prebuilt .golden-extension archive was found.",
            )
        }))
    }
}

const GIT: &str = "https://code.example.test/team/nested/Package.git";
const GITHUB: &str = "https://github.com/Example/Package.git/";
const INDEX: &str = "/team/nested/Package/-/raw/golden-releases-v1/index.json";
const FILE: &str = "/team/nested/Package/-/raw/golden-releases-v1/package.golden-extension";

fn host() -> HostDescription {
    serde_json::from_str(include_str!(
        "../../../../../golden_extensions/tests/fixtures/level-host.json"
    ))
    .unwrap()
}

fn package(version: &str, compatible: bool) -> PackageArtifact {
    let mut manifest = json!({"format":"golden.package/1", "sdkAbi":1, "id":"example.package", "version":version, "name":"Test package"});
    if !compatible {
        manifest["requires"] = json!([{"id":"fixture.unavailable","major":1}]);
    }
    PackageArtifact::pack(
        serde_json::from_value(manifest).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::MAXIMUM,
    )
    .unwrap()
}

fn install(repository: &GitRepository, artifact: &PackageArtifact) {
    let dir = tempfile::tempdir().unwrap();
    let open = || PackageStore::open(dir.path(), ArchiveLimits::MAXIMUM).unwrap();
    let store = open();
    let staged = store
        .stage_repository(
            artifact.archive_bytes().to_vec(),
            repository.as_str(),
            &artifact.manifest().version,
            None,
        )
        .unwrap();
    store.confirm(&staged, None, &host()).unwrap();
    drop(store);
    assert_eq!(
        open().confirmed(&artifact.manifest().id).unwrap().unwrap().digest(),
        artifact.digest()
    );
}

fn github(artifact: &PackageArtifact) -> Value {
    json!({"tag_name":format!("v{}",artifact.manifest().version),"draft":false,"prerelease":false,
        "assets":[{"name":"package.golden-extension","state":"uploaded","size":artifact.archive_bytes().len()}]})
}

fn index(artifact: &PackageArtifact) -> Value {
    json!({"format":"golden.releases/1","package":artifact.manifest().id,"releases":[{
        "version":artifact.manifest().version,"file":"package.golden-extension","size":artifact.archive_bytes().len(),
        "sha256":artifact.digest(),"dependencies":artifact.manifest().dependencies
    }]})
}

fn git_server(index: Value, artifact: &PackageArtifact) -> Server {
    let archive = artifact.archive_bytes().to_vec();
    Server::start(move |path| match path {
        INDEX => Some(index.to_string().into_bytes()),
        FILE => Some(archive.clone()),
        _ => None,
    })
}

#[tokio::test]
async fn github_paginates_and_installs_older_compatible_stable_archive() {
    let repository: GitRepository = GITHUB.parse().unwrap();
    assert_eq!(repository.as_str(), "https://github.com/example/package");
    let older = package("2.9.9", true);
    let latest = package("2.10.0", false);
    let mut first = vec![github(&latest), github(&package("8.0.0-rc.2", true))];
    let mut preview = github(&package("7.0.0", true));
    preview["prerelease"] = json!(true);
    first.push(preview);
    let mut source = github(&older);
    source["assets"][0]["name"] = json!("source.zip");
    first.resize(50, source);
    let second = json!([github(&older)]);
    let server = Server::start(move |path| match path {
        "/repos/example/package/releases?per_page=50&page=1" => Some(serde_json::to_vec(&first).unwrap()),
        "/repos/example/package/releases?per_page=50&page=2" => Some(second.to_string().into_bytes()),
        "/example/package/releases/download/v2.10.0/package.golden-extension" => Some(latest.archive_bytes().to_vec()),
        "/example/package/releases/download/v2.9.9/package.golden-extension" => Some(older.archive_bytes().to_vec()),
        _ => None,
    });
    let mut session = server.session(Default::default());
    let progress = session.progress();
    let candidates = session.enumerate(&repository).await.unwrap();
    assert_eq!(progress.borrow().requests, 2);
    assert_eq!(
        candidates
            .iter()
            .filter(|row| !row.is_prerelease())
            .map(|row| row.version().to_string())
            .collect::<Vec<_>>(),
        ["2.10.0", "2.9.9"]
    );
    let selected = session
        .compatible(&repository, None, None, &host(), &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(selected.manifest().version.to_string(), "2.9.9");
    install(&repository, &selected);
    assert!(
        session
            .compatible(
                &repository,
                Some(&"2.10.0".parse().unwrap()),
                None,
                &host(),
                &BTreeMap::new()
            )
            .await
            .is_err()
    );
    assert_eq!(progress.borrow().requests, 4);
    let mut limited = server.session(DownloadLimits {
        requests: 1,
        ..Default::default()
    });
    assert!(
        limited
            .enumerate(&repository)
            .await
            .unwrap_err()
            .message
            .contains("request budget")
    );
}

#[tokio::test]
async fn other_git_installs_prebuilt_archive_and_reuses_verified_digest_offline() {
    let repository: GitRepository = GIT.parse().unwrap();
    let archive = package("1.0.0", true);
    let server = git_server(index(&archive), &archive);
    let mut session = server.session(Default::default());
    let selected = session
        .compatible(&repository, None, None, &host(), &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(selected.digest(), archive.digest());
    install(&repository, &selected);
    let release = session.enumerate(&repository).await.unwrap().pop().unwrap();
    assert_eq!(release.provenance(), &PackageProvenance::Git { url: repository });
    assert_eq!(release.digest(), Some(selected.digest()));
    let mut offline = server.session(DownloadLimits {
        requests: 0,
        ..Default::default()
    });
    let failure = offline.fetch(&release, None).await.err().unwrap();
    assert!(failure.message.contains("package.golden-extension"));
    offline.remember(archive);
    assert_eq!(offline.fetch(&release, None).await.unwrap().digest(), selected.digest());
    assert!(
        offline
            .fetch(&release, Some(&"other.package".parse().unwrap()))
            .await
            .is_err()
    );
    assert_eq!(offline.progress().borrow().requests, 0);
    assert_eq!(session.progress().borrow().requests, 2);
    assert!(session.progress().borrow().bytes > selected.archive_bytes().len());
}

#[tokio::test]
async fn verification_failure_stops_search_and_never_populates_the_cache() {
    let archive = package("1.0.0", true);
    let repository = GIT.parse().unwrap();
    for (field, claim, diagnostic) in [
        ("sha256", json!(ContentDigest::hash(b"tampered")), "digest"),
        ("version", json!("1.1.0"), "version"),
        (
            "dependencies",
            json!([{"id":"other.package","range":"^1"}]),
            "dependencies",
        ),
        ("size", json!(archive.archive_bytes().len() + 1), "size"),
        ("package", json!("other.package"), "package ID"),
    ] {
        let mut metadata = index(&archive);
        if field == "package" {
            metadata[field] = claim;
        } else {
            metadata["releases"][0][field] = claim;
        }
        let mut fallback = index(&archive)["releases"][0].clone();
        fallback["version"] = json!("0.9.0");
        metadata["releases"].as_array_mut().unwrap().push(fallback);
        let server = git_server(metadata, &archive);
        let mut session = server.session(Default::default());
        let error = session
            .compatible(&repository, None, None, &host(), &BTreeMap::new())
            .await
            .err()
            .unwrap();
        assert!(error.message.contains(diagnostic), "{error}");
        assert!(session.artifacts.is_empty());
        assert_eq!(session.progress().borrow().requests, 2);
    }
}

#[tokio::test]
async fn rejects_ambiguous_invalid_or_missing_assets_and_checks_github_digests() {
    let archive = package("1.0.0", true);
    let mut broken = github(&archive);
    broken["assets"][0]["name"] = json!("../other.golden-extension");
    let mut ambiguous = github(&archive);
    ambiguous["assets"]
        .as_array_mut()
        .unwrap()
        .push(github(&archive)["assets"][0].clone());
    let mut missing = github(&archive);
    missing["assets"][0]["state"] = json!("failed");
    for row in [broken, ambiguous, missing] {
        let server = Server::start(move |_| Some(json!([row]).to_string().into_bytes()));
        assert!(
            server
                .session(Default::default())
                .enumerate(&GITHUB.parse().unwrap())
                .await
                .is_err()
        );
    }
    let mut bad = github(&archive);
    bad["assets"][0]["digest"] = json!(format!("sha256:{}", ContentDigest::hash(b"other")));
    let server = Server::start(move |path| {
        Some(if path.contains("page=") {
            json!([bad]).to_string().into_bytes()
        } else {
            archive.archive_bytes().to_vec()
        })
    });
    let mut session = server.session(Default::default());
    let release = session
        .enumerate(&GITHUB.parse().unwrap())
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        session
            .fetch(&release, None)
            .await
            .err()
            .unwrap()
            .message
            .contains("digest")
    );
}

#[tokio::test]
async fn git_limits_cancellation_and_missing_branch_leave_no_catalog() {
    let repository = GIT.parse().unwrap();
    let archive = package("1.0.0", true);
    let server = git_server(index(&archive), &archive);
    let mut small = server.session(DownloadLimits {
        bytes: 10,
        ..Default::default()
    });
    assert!(
        small
            .enumerate(&repository)
            .await
            .unwrap_err()
            .message
            .contains("byte budget")
    );
    assert!(small.catalogs.is_empty());
    let mut session = server.session(Default::default());
    let cancel = session.cancellation();
    let mut progress = session.progress();
    let (result, ()) = tokio::join!(session.enumerate(&repository), async move {
        progress.changed().await.unwrap();
        cancel.send_replace(true);
    });
    assert_eq!(result.unwrap_err().code, DiagnosticCode::Cancelled);
    assert!(session.catalogs.is_empty());
    let missing = Server::start(|_| None);
    assert!(
        missing
            .session(Default::default())
            .enumerate(&repository)
            .await
            .unwrap_err()
            .message
            .contains("golden-releases-v1")
    );
    let mut invalid = index(&archive);
    invalid["releases"][0]["file"] = json!("https://example.test/other.golden-extension");
    assert!(
        git_server(invalid, &archive)
            .session(Default::default())
            .enumerate(&repository)
            .await
            .is_err()
    );
}

#[test]
fn rejects_private_peers_and_unsafe_urls_and_redirects() {
    for url in [
        "https://github.com:8000/example/package",
        "https://credentials@github.com/example/package",
        "http://github.com/example/package",
        "file:///example/package",
        "https://github.com/example/package/releases",
        "https://github.com/example/package%2Fmore",
        "https://github.com/example/package?token=test",
        "https://127.0.0.1/team/package",
    ] {
        assert!(url.parse::<GitRepository>().is_err(), "{url}");
    }
    for ip in [
        "127.0.0.1",
        "169.254.169.254",
        "10.1.2.3",
        "172.31.0.1",
        "192.168.1.1",
        "::1",
        "fc00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "2002:7f00:1::1",
    ] {
        assert!(!transport::public_ip(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["8.8.8.8", "2606:4700:4700::1111"] {
        assert!(transport::public_ip(ip.parse().unwrap()));
    }
    let source = Url::parse(GIT).unwrap();
    for target in [
        "http://code.example.test/a",
        "https://other.example.test/a",
        "https://code.example.test:8443/a",
        "https://user@code.example.test/a",
        "https://objects.githubusercontent.com/a",
    ] {
        assert!(!transport::allowed_redirect(&source, &Url::parse(target).unwrap()));
    }
    assert!(transport::allowed_redirect(&source, &source.join("/test").unwrap()));
    assert!(transport::allowed_redirect(
        &Url::parse(GITHUB).unwrap(),
        &Url::parse("https://release-assets.githubusercontent.com/a").unwrap()
    ));
}

#[tokio::test]
async fn signed_catalog_binds_origin_manifest_and_freshness_and_resists_rollback() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    let signer = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let keys = [signer.public_key().as_ref().try_into().unwrap()];
    let archive = package("1.0.0", true);
    let id = &archive.manifest().id;
    let mut release = json!({"manifest":archive.manifest(),"size":archive.archive_bytes().len(),
        "url":format!("https://code.example.test{FILE}"),"sha256":archive.digest(),"withdrawn":false});
    let mut withdrawn = release.clone();
    withdrawn["manifest"]["version"] = json!("2.0.0");
    withdrawn["withdrawn"] = json!(true);
    let signed = |sequence: u64, row: &Value| {
        let payload = json!({"format":"golden.catalog/1","sequence":sequence,"publishedAt":10,"expiresAt":20,
            "packages":[{"id":id,"publisher":"Example","repository":GIT,"releases":[row,withdrawn]}]})
        .to_string();
        json!({"payload":STANDARD.encode(&payload),"signature":STANDARD.encode(signer.sign(payload.as_bytes()))})
            .to_string()
            .into_bytes()
    };
    let bytes = signed(2, &release);
    assert!(OfficialIndex::verify(&bytes, &[[1; 32]]).is_err());
    let previous = OfficialIndex::verify(&signed(1, &release), &keys).unwrap();
    let endpoint = Url::parse("https://catalog.example.test/list").unwrap();
    let server = Server::start(move |_| Some(bytes.clone()));
    let mut session = server.session(Default::default());
    let accepted = session
        .update_index(&endpoint, &keys, Some(&previous), 10)
        .await
        .unwrap();
    let (origin, releases) = accepted.lookup(id).unwrap();
    assert!(matches!(origin,PackageProvenance::Official{publisher,..} if publisher=="Example"));
    assert_eq!(releases.len(), 1);
    assert!(!accepted.is_fresh(20));
    assert!(
        session
            .update_index(&endpoint, &keys, Some(&previous), 20)
            .await
            .is_err()
    );
    session.remember(archive.clone());
    assert_eq!(
        session.fetch(&releases[0], Some(id)).await.unwrap().digest(),
        archive.digest()
    );
    release["manifest"]["name"] = json!("Changed");
    for sequence in [1, 2, 3] {
        let changed = signed(sequence, &release);
        let server = Server::start(move |_| Some(changed.clone()));
        let mut other = server.session(Default::default());
        let result = other.update_index(&endpoint, &keys, Some(&accepted), 11).await;
        if sequence < 3 {
            assert!(result.is_err());
        } else {
            let new = result.unwrap();
            session.remember(archive.clone());
            assert!(
                session
                    .fetch(&new.lookup(id).unwrap().1[0], Some(id))
                    .await
                    .err()
                    .unwrap()
                    .message
                    .contains("manifest")
            );
        }
    }
    assert!(OfficialIndex::verify(accepted.envelope(), &keys).is_ok());
}

#[tokio::test]
async fn changed_bytes_under_an_installed_version_require_separate_review() {
    let original = package("1.0.0", true);
    let mut manifest = original.manifest().clone();
    manifest.name = "Rebuilt archive".to_owned();
    let rebuilt = PackageArtifact::pack(manifest, BTreeMap::new(), ArchiveLimits::MAXIMUM).unwrap();
    let server = git_server(index(&rebuilt), &rebuilt);
    let repo: GitRepository = GIT.parse().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = PackageStore::open(dir.path(), ArchiveLimits::MAXIMUM).unwrap();
    let stage = |artifact: &PackageArtifact| {
        store
            .stage_repository(
                artifact.archive_bytes().to_vec(),
                repo.as_str(),
                &artifact.manifest().version,
                None,
            )
            .unwrap()
    };
    store.confirm(&stage(&original), None, &host()).unwrap();
    let mut session = server.session(Default::default());
    session.remember(original.clone());
    let id = &original.manifest().id;
    let selected = session
        .compatible(&repo, None, Some(id), &host(), &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(stage(&selected).digest(), rebuilt.digest());
    assert_ne!(selected.digest(), original.digest());
    assert_eq!(store.confirmed(id).unwrap().unwrap().digest(), original.digest());
    assert_eq!(store.profile().unwrap().installed[id].len(), 2);
}

#[tokio::test]
async fn solve_git_leaf_across_two_repositories_and_signed_catalog_then_repair_offline() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use golden_engine::extensions::{InstallInput, InstallTarget, PackageProfile};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    let pack = |id: &str, dependencies: Value| {
        PackageArtifact::pack(
            serde_json::from_value(json!({"format":"golden.package/1","sdkAbi":1,"id":id,
            "name":id,"version":"1.0.0","dependencies":dependencies}))
            .unwrap(),
            BTreeMap::new(),
            ArchiveLimits::MAXIMUM,
        )
        .unwrap()
    };
    let leaf = pack(
        "example.leaf",
        json!([
            {"id":"example.middle","range":"^1","source":{"kind":"git","url":GIT}},
            {"id":"example.base","range":"^1"}
        ]),
    );
    let middle = pack("example.middle", json!([{"id":"example.base","range":"^1"}]));
    let base = pack("example.base", json!([]));
    let signer = Ed25519KeyPair::from_seed_unchecked(&[12; 32]).unwrap();
    let keys = [signer.public_key().as_ref().try_into().unwrap()];
    let payload = json!({"format":"golden.catalog/1","sequence":1,"publishedAt":10,"expiresAt":20,
        "packages":[{"id":"example.base","publisher":"Studio","repository":"https://code.example.test/team/base",
        "releases":[{"manifest":base.manifest(),"size":base.archive_bytes().len(),"url":"https://catalog.example.test/base.golden-extension",
            "sha256":base.digest(),"withdrawn":false}]}]}).to_string();
    let envelope =
        json!({"payload":STANDARD.encode(&payload),"signature":STANDARD.encode(signer.sign(payload.as_bytes()))})
            .to_string();
    let server = Server::start(move |path| {
        Some(match path {
            "/repos/example/package/releases?per_page=50&page=1" => json!([github(&leaf)]).to_string().into_bytes(),
            "/example/package/releases/download/v1.0.0/package.golden-extension" => leaf.archive_bytes().to_vec(),
            INDEX => index(&middle).to_string().into_bytes(),
            FILE => middle.archive_bytes().to_vec(),
            "/list" => envelope.as_bytes().to_vec(),
            "/base.golden-extension" => base.archive_bytes().to_vec(),
            _ => return None,
        })
    });
    let mut session = server.session(Default::default());
    let official = session
        .update_index(
            &Url::parse("https://catalog.example.test/list").unwrap(),
            &keys,
            None,
            11,
        )
        .await
        .unwrap();
    let target = InstallTarget::Git {
        url: GITHUB.parse().unwrap(),
        version: None,
    };
    let empty = PackageProfile::default();
    let host = host();
    let optional = Default::default();
    let solution = session
        .solve(
            InstallInput {
                host: &host,
                builtins: &[],
                profile: &empty,
                installed: &[],
                target: &target,
                local: None,
                optional: &optional,
                limits: Default::default(),
            },
            Some(&official),
        )
        .await
        .unwrap();
    assert_eq!(
        session.progress().borrow().requests,
        6,
        "one catalog, two repository pages and three unique archive requests"
    );
    assert_eq!(
        solution
            .artifacts()
            .iter()
            .map(|a| a.manifest().id.to_string())
            .collect::<Vec<_>>(),
        ["example.base", "example.middle", "example.leaf"]
    );
    assert_eq!(solution.requirements(&"example.base".parse().unwrap()).len(), 2);
    assert_eq!(solution.admit(&host, &[], &empty.grants).unwrap().active.len(), 3);
    assert_eq!(empty, PackageProfile::default());
    // A user-selected file with a registered ID must match the signed release.
    let mut files = server.session(DownloadLimits {
        requests: 0,
        ..Default::default()
    });
    let file_target = InstallTarget::LocalFile {};
    for (artifact, valid) in [
        (&solution.artifacts()[0], true),
        (
            &pack("example.base", json!([{"id":"other.package","range":"*"}])),
            false,
        ),
    ] {
        let result = files
            .solve(
                InstallInput {
                    host: &host,
                    builtins: &[],
                    profile: &empty,
                    installed: &[],
                    target: &file_target,
                    local: Some(artifact),
                    optional: &optional,
                    limits: Default::default(),
                },
                Some(&official),
            )
            .await;
        if valid {
            let local = result.unwrap();
            assert_eq!(local.artifacts()[0].digest(), artifact.digest());
            assert!(matches!(
                local.installation_lock().packages[local.target()].provenance,
                PackageProvenance::Official { .. }
            ));
        } else {
            assert_eq!(result.err().unwrap().code, DiagnosticCode::Conflict);
        }
    }
    assert_eq!(files.progress().borrow().requests, 0);
    let mut profile = PackageProfile {
        installation_lock: solution.installation_lock().clone(),
        ..Default::default()
    };
    for artifact in solution.artifacts() {
        let id = artifact.manifest().id.clone();
        profile
            .installed
            .entry(id.clone())
            .or_default()
            .insert(artifact.digest());
        profile.enabled.insert(id, artifact.digest());
    }
    let repair = InstallTarget::Repair {
        package: solution.target().clone(),
    };
    let mut offline = server.session(DownloadLimits {
        requests: 0,
        ..Default::default()
    });
    let cached = offline
        .solve(
            InstallInput {
                host: &host,
                builtins: &[],
                profile: &profile,
                installed: solution.artifacts(),
                target: &repair,
                local: None,
                optional: &optional,
                limits: Default::default(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(cached.installation_lock(), solution.installation_lock());
    assert_eq!(offline.progress().borrow().requests, 0);
    let mut incomplete = server.session(DownloadLimits {
        requests: 0,
        ..Default::default()
    });
    let issue = incomplete
        .solve(
            InstallInput {
                host: &host,
                builtins: &[],
                profile: &profile,
                installed: &solution.artifacts()[1..],
                target: &repair,
                local: None,
                optional: &optional,
                limits: Default::default(),
            },
            None,
        )
        .await
        .err()
        .unwrap();
    assert!(
        issue.message.contains("example.base") && issue.message.contains(&solution.artifacts()[0].digest().to_string()),
        "{issue}"
    );
    assert_eq!(incomplete.progress().borrow().requests, 0);
}
