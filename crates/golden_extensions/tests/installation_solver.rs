use std::{
    collections::{BTreeMap, BTreeSet},
    task::{Context, Poll, Waker},
};

use golden_extensions::*;
use serde_json::{Value, json};

fn id(s: &str) -> PackageId {
    s.parse().unwrap()
}
fn host() -> HostDescription {
    serde_json::from_str(include_str!("fixtures/level-host.json")).unwrap()
}
fn package(name: &str, version: &str, fields: Value) -> PackageArtifact {
    let mut manifest = json!({"format":"golden.package/1","sdkAbi":1,"id":name,"name":name,"version":version});
    manifest
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    PackageArtifact::pack(
        serde_json::from_value(manifest).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::MAXIMUM,
    )
    .unwrap()
}

fn depends(name: &str, version: &str, edges: &[(&str, &str)]) -> PackageArtifact {
    package(
        name,
        version,
        json!({"dependencies": edges.iter().map(|(id,range)|json!({"id":id,"range":range})).collect::<Vec<_>>()}),
    )
}

fn official(s: &str) -> InstallTarget {
    InstallTarget::Official {
        package: id(s),
        version: None,
    }
}

#[derive(Default)]
struct Catalog {
    registrations: BTreeMap<PackageId, PackageProvenance>,
    releases: Vec<PackageArtifact>,
    listed: Vec<PackageId>,
    fetched: Vec<PackageSelection>,
    tamper: bool,
}

impl Catalog {
    fn new(releases: Vec<PackageArtifact>) -> Self {
        let registrations = releases
            .iter()
            .map(|a| {
                let id = a.manifest().id.clone();
                (
                    id.clone(),
                    PackageProvenance::Official {
                        publisher: "Studio".into(),
                        repository: format!("https://example.test/team/{id}").parse().unwrap(),
                        index: ContentDigest::hash(b"catalog"),
                    },
                )
            })
            .collect();
        Self {
            registrations,
            releases,
            ..Default::default()
        }
    }
}

impl InstallCatalog for Catalog {
    type Entry = PackageArtifact;
    fn official(&self, id: &PackageId) -> Option<&PackageProvenance> {
        self.registrations.get(id)
    }
    fn check_cancelled(&self) -> ContractResult<()> {
        Ok(())
    }
    async fn identify(&mut self, _: &GitRepository, _: Option<&PackageVersion>) -> ContractResult<PackageId> {
        unreachable!()
    }
    async fn list(
        &mut self,
        id: &PackageId,
        _: &PackageProvenance,
    ) -> ContractResult<Vec<InstallOffer<PackageArtifact>>> {
        self.listed.push(id.clone());
        Ok(self
            .releases
            .iter()
            .filter(|a| &a.manifest().id == id)
            .map(|artifact| InstallOffer {
                version: artifact.manifest().version.clone(),
                prerelease: false,
                digest: Some(if self.tamper {
                    ContentDigest::hash(b"changed")
                } else {
                    artifact.digest()
                }),
                entry: artifact.clone(),
            })
            .collect())
    }
    async fn inspect(&mut self, _: &PackageId, entry: PackageArtifact) -> ContractResult<PackageArtifact> {
        self.fetched.push((&entry).into());
        Ok(entry)
    }
}

#[derive(Default)]
struct Fixture {
    profile: PackageProfile,
    installed: Vec<PackageArtifact>,
    limits: SearchLimits,
    file: Option<PackageArtifact>,
    optional: BTreeSet<(PackageId, PackageId)>,
}

impl Fixture {
    fn install(&mut self, artifact: PackageArtifact, enabled: bool) {
        let id = artifact.manifest().id.clone();
        let digest = artifact.digest();
        self.profile.installed.entry(id.clone()).or_default().insert(digest);
        if enabled {
            self.profile.enabled.insert(id, digest);
        }
        self.installed.push(artifact);
    }
    fn solve(&self, request: InstallTarget, catalog: &mut Catalog) -> ContractResult<InstallSolution> {
        self.solve_on(&host(), request, catalog)
    }

    fn solve_on(
        &self,
        host: &HostDescription,
        request: InstallTarget,
        catalog: &mut Catalog,
    ) -> ContractResult<InstallSolution> {
        let input = InstallInput {
            host,
            builtins: &[],
            installed: &self.installed,
            profile: &self.profile,
            target: &request,
            local: self.file.as_ref(),
            optional: &self.optional,
            limits: self.limits,
        };
        let mut future = std::pin::pin!(solve_install(input, catalog));
        let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
            panic!("in-memory catalog cannot suspend")
        };
        value
    }
}

fn diamond() -> Vec<PackageArtifact> {
    vec![
        depends("demo.root", "1.0.0", &[("demo.right", "^1"), ("demo.left", "^1")]),
        depends("demo.left", "1.2.0", &[("demo.shared", "^2"), ("demo.unneeded", "^1")]),
        depends("demo.left", "1.1.0", &[("demo.shared", "^1.2")]),
        depends("demo.right", "1.0.0", &[("demo.shared", "<1.5")]),
        depends("demo.shared", "2.0.0", &[]),
        depends("demo.shared", "1.6.0", &[]),
        depends("demo.shared", "1.4.0", &[]),
    ]
}

#[test]
fn shared_diamond_backtracks_and_discards_abandoned_edges_regardless_of_enumeration() {
    let mut catalog = Catalog::new(diamond());
    let solution = Fixture::default().solve(official("demo.root"), &mut catalog).unwrap();
    let lock = solution.installation_lock();
    assert_eq!(lock.packages.len(), 4);
    assert_eq!(lock.packages[&id("demo.shared")].version.to_string(), "1.4.0");
    assert_eq!(lock.packages[&id("demo.left")].version.to_string(), "1.1.0");
    assert!(!lock.packages.contains_key(&id("demo.unneeded")));
    assert_eq!(
        catalog
            .fetched
            .iter()
            .filter(|s| s.package == id("demo.shared"))
            .count(),
        1
    );
    assert_eq!(solution.requirements(&id("demo.shared")).len(), 2);
    assert_eq!(solution.artifacts()[0].manifest().id, id("demo.shared"));
    let admitted = solution.admit(&host(), &[], &GrantSet::default()).unwrap();
    assert_eq!(admitted.active.len(), 4);
    assert_eq!(admitted.prepare_order.last(), Some(&id("demo.root")));
    let mut reversed = diamond();
    reversed.reverse();
    let other = Fixture::default()
        .solve(official("demo.root"), &mut Catalog::new(reversed))
        .unwrap();
    assert_eq!(other.installation_lock(), lock);
    assert_eq!(other.evaluations(), solution.evaluations());
}

#[test]
fn conflict_names_both_parent_paths_and_ranges_and_cycle_closes() {
    let mut rows = diamond();
    rows.remove(2);
    let issue = Fixture::default()
        .solve(official("demo.root"), &mut Catalog::new(rows))
        .err()
        .unwrap();
    assert_eq!(issue.code, DiagnosticCode::Conflict);
    for text in [
        "demo.root -> demo.left -> demo.shared",
        "demo.root -> demo.right -> demo.shared",
        "^2",
        "<1.5",
    ] {
        assert!(issue.message.contains(text), "{issue}");
    }
    let mut catalog = Catalog::new(vec![
        depends("demo.a", "1.0.0", &[("demo.b", "*")]),
        depends("demo.b", "1.0.0", &[("demo.c", "*")]),
        depends("demo.c", "1.0.0", &[("demo.a", "*")]),
    ]);
    let issue = Fixture::default()
        .solve(official("demo.a"), &mut catalog)
        .err()
        .unwrap();
    assert_eq!(issue.code, DiagnosticCode::Cycle);
    assert_eq!(
        issue.details.dependency_chain,
        [id("demo.a"), id("demo.b"), id("demo.c"), id("demo.a")]
    );
}

#[test]
fn active_outside_root_constrains_latest_and_update_while_exact_requests_stay_fixed() {
    let mut fixture = Fixture::default();
    fixture.install(depends("demo.outside", "1.0.0", &[("demo.shared", "<1.5")]), true);
    let mut catalog = Catalog::new(vec![
        depends("demo.new", "2.0.0", &[("demo.shared", "^2")]),
        depends("demo.new", "1.0.0", &[("demo.shared", "^1.2")]),
        depends("demo.shared", "1.6.0", &[]),
        depends("demo.shared", "1.4.0", &[]),
        depends("demo.shared", "1.3.0", &[]),
    ]);
    let solved = fixture.solve(official("demo.new"), &mut catalog).unwrap();
    assert_eq!(
        solved.installation_lock().packages[&id("demo.new")].version.to_string(),
        "1.0.0"
    );
    assert!(solved.installation_lock().packages[&id("demo.outside")].root.is_some());
    let exact = InstallTarget::Official {
        package: id("demo.new"),
        version: Some("2.0.0".parse().unwrap()),
    };
    let issue = fixture.solve(exact, &mut catalog).err().unwrap();
    assert!(
        issue.message.contains("demo.outside") && issue.message.contains("demo.new"),
        "{issue}"
    );
    fixture.install(catalog.releases.last().unwrap().clone(), true);
    fixture.profile.installation_lock.packages.insert(
        id("demo.shared"),
        LockedPackage {
            version: "1.3.0".parse().unwrap(),
            digest: fixture.installed[1].digest(),
            provenance: catalog.registrations[&id("demo.shared")].clone(),
            root: None,
            pinned: false,
            dependencies: vec![],
        },
    );
    let update = InstallTarget::Update {
        package: id("demo.shared"),
        version: None,
    };
    let updated = fixture.solve(update.clone(), &mut catalog).unwrap();
    assert_eq!(
        updated.installation_lock().packages[&id("demo.shared")]
            .version
            .to_string(),
        "1.4.0"
    );
    assert!(updated.installation_lock().packages[&id("demo.shared")].root.is_none());
    fixture
        .profile
        .installation_lock
        .packages
        .get_mut(&id("demo.shared"))
        .unwrap()
        .pinned = true;
    assert!(fixture.solve(update, &mut catalog).is_err());
    assert_eq!(
        fixture.profile.enabled[&id("demo.shared")],
        fixture.installed[1].digest()
    );
}

#[test]
fn missing_required_permission_is_pending_and_only_its_exact_grant_admits() {
    let required = package(
        "demo.required",
        "1.0.0",
        json!({"permissions":[
            {"kind":"network","scope":"preview","required":true},
            {"kind":"file","scope":"optional","required":false}
        ]}),
    );
    let other = package(
        "demo.other",
        "1.0.0",
        json!({"permissions":[
            {"kind":"network","scope":"preview","required":true}
        ]}),
    );
    let file = package(
        "demo.file",
        "1.0.0",
        json!({"dependencies":[
            {"id":"demo.required","range":"^1"},{"id":"demo.suggestion","range":"^1","optional":true}
        ]}),
    );
    let mut fixture = Fixture {
        file: Some(file.clone()),
        ..Default::default()
    };
    let mut catalog = Catalog::new(vec![required.clone(), depends("demo.suggestion", "1.0.0", &[])]);
    let solved = fixture.solve(InstallTarget::LocalFile {}, &mut catalog).unwrap();
    assert_eq!(catalog.listed, [id("demo.required")]);
    assert_eq!(solved.pending().len(), 1);
    let scopes = &solved.pending()[&id("demo.required")];
    assert_eq!(scopes.len(), 1);
    let permission = scopes.first().unwrap();
    let mut grants = fixture.profile.grants.clone();
    grants.set(&other, permission, true).unwrap();
    let error = solved.admit(&host(), &[], &grants).unwrap_err();
    assert_eq!(error.code, DiagnosticCode::PermissionDenied);
    grants.set(&required, permission, true).unwrap();
    assert_eq!(solved.admit(&host(), &[], &grants).unwrap().active.len(), 2);
    assert!(!fixture.profile.grants.allows(&required, permission));
    fixture.optional.insert((id("demo.file"), id("demo.suggestion")));
    let expanded = fixture.solve(InstallTarget::LocalFile {}, &mut catalog).unwrap();
    assert_eq!(expanded.artifacts().len(), 3);
    assert_eq!(expanded.artifacts().last().unwrap().digest(), file.digest());
}

#[test]
fn incompatible_host_and_named_publisher_feature_versions_trigger_backtracking() {
    let publisher = |version: &str, major: u32, minor: u32| {
        let mut feature = serde_json::to_value(&host().contracts[0].descriptor).unwrap();
        feature["owner"] = json!("demo.publisher");
        feature["key"] = json!(format!("demo.publisher.build@{major}"));
        feature["minor"] = json!(minor);
        feature["defaultImplementation"] = Value::Null;
        package("demo.publisher", version, json!({"publishes":[feature]}))
    };
    let mut catalog = Catalog::new(vec![
        package(
            "demo.root",
            "2.0.0",
            json!({"requires":[{"id":"fixture.level.transform","major":1,"minMinor":1}]}),
        ),
        package(
            "demo.root",
            "1.0.0",
            json!({"dependencies":[{"id":"demo.publisher","range":"*"}],
            "requires":[{"owner":"demo.publisher","id":"demo.publisher.build","major":1,"minMinor":2}]}),
        ),
        publisher("3.0.0", 2, 4),
        publisher("2.0.0", 1, 1),
        publisher("1.0.0", 1, 2),
    ]);
    let solution = Fixture::default().solve(official("demo.root"), &mut catalog).unwrap();
    assert_eq!(solution.evaluations(), 5);
    assert!(
        solution
            .artifacts()
            .iter()
            .all(|a| a.manifest().version.to_string() == "1.0.0")
    );
    assert_eq!(catalog.listed, [id("demo.root"), id("demo.publisher")]);
}

#[test]
fn different_repositories_and_publisher_changes_fail_before_fetching_untrusted_bytes() {
    let branch = |name: &str, source: &str| {
        package(
            name,
            "1.0.0",
            json!({"dependencies":[{
        "id":"demo.shared","range":"*","source":{"kind":"git","url":source}}]}),
        )
    };
    let mut catalog = Catalog::new(vec![
        depends("demo.root", "1.0.0", &[("demo.a", "*"), ("demo.b", "*")]),
        branch("demo.a", "https://example.test/a/shared"),
        branch("demo.b", "https://example.test/b/shared"),
    ]);
    let issue = Fixture::default()
        .solve(official("demo.root"), &mut catalog)
        .err()
        .unwrap();
    assert_eq!(issue.code, DiagnosticCode::Conflict);
    for value in [
        "demo.a -> demo.shared",
        "demo.b -> demo.shared",
        "/a/shared",
        "/b/shared",
    ] {
        assert!(issue.message.contains(value), "{issue}");
    }
    assert!(!catalog.listed.contains(&id("demo.shared")));
    let mut fixture = Fixture::default();
    let mut origin = catalog.registrations[&id("demo.root")].clone();
    if let PackageProvenance::Official { publisher, .. } = &mut origin {
        *publisher = "Previous".into();
    }
    fixture.profile.installation_lock.packages.insert(
        id("demo.root"),
        LockedPackage {
            version: "1.0.0".parse().unwrap(),
            digest: catalog.releases[0].digest(),
            provenance: origin,
            root: Some("*".parse().unwrap()),
            pinned: false,
            dependencies: vec![],
        },
    );
    let issue = fixture.solve(official("demo.root"), &mut catalog).err().unwrap();
    assert!(issue.message.contains("publisher changed"), "{issue}");
}

#[test]
fn only_explicit_prereleases_are_selected_and_bad_bytes_block_every_alternative() {
    let mut catalog = Catalog::new(vec![
        depends("demo.root", "1.0.0", &[]),
        depends("demo.root", "2.0.0-beta.1", &[]),
    ]);
    let fixture = Fixture::default();
    let stable = fixture.solve(official("demo.root"), &mut catalog).unwrap();
    assert_eq!(stable.artifacts()[0].manifest().version.to_string(), "1.0.0");
    let request = InstallTarget::Official {
        package: id("demo.root"),
        version: Some("2.0.0-beta.1".parse().unwrap()),
    };
    let beta = fixture.solve(request, &mut catalog).unwrap();
    assert_eq!(beta.artifacts()[0].manifest().version.to_string(), "2.0.0-beta.1");
    catalog.releases.push(depends("demo.root", "1.1.0", &[]));
    catalog.fetched.clear();
    catalog.tamper = true;
    let issue = fixture.solve(official("demo.root"), &mut catalog).err().unwrap();
    assert_eq!(issue.code, DiagnosticCode::InvalidPayload);
    assert_eq!(catalog.fetched.len(), 1);
}

#[test]
fn dependency_ranges_can_explicitly_request_a_prerelease_chain() {
    let mut catalog = Catalog::new(vec![
        depends("demo.publisher", "0.29.0", &[]),
        depends("demo.publisher", "0.30.0-alpha.22", &[]),
        depends("demo.kit", "1.0.0-alpha.1", &[("demo.publisher", "^0.30.0-alpha.21")]),
        depends("demo.leaf", "1.0.0-alpha.1", &[("demo.kit", "^1.0.0-alpha.1")]),
        depends("demo.stable-kit", "1.0.0", &[("demo.publisher", "^0.30.0")]),
    ]);
    let fixture = Fixture::default();
    let leaf = fixture
        .solve(
            InstallTarget::Official {
                package: id("demo.leaf"),
                version: Some("1.0.0-alpha.1".parse().unwrap()),
            },
            &mut catalog,
        )
        .unwrap();
    let versions: BTreeMap<_, _> = leaf
        .artifacts()
        .iter()
        .map(|artifact| {
            let manifest = artifact.manifest();
            (manifest.id.clone(), manifest.version.to_string())
        })
        .collect();
    assert_eq!(
        versions,
        [
            (id("demo.publisher"), "0.30.0-alpha.22".to_owned()),
            (id("demo.kit"), "1.0.0-alpha.1".to_owned()),
            (id("demo.leaf"), "1.0.0-alpha.1".to_owned()),
        ]
        .into(),
    );
    assert!(fixture.solve(official("demo.stable-kit"), &mut catalog).is_err());
    let publisher = fixture.solve(official("demo.publisher"), &mut catalog).unwrap();
    assert_eq!(publisher.artifacts().len(), 1);
    assert_eq!(publisher.artifacts()[0].manifest().version.to_string(), "0.29.0");
    assert!(fixture.solve(official("demo.leaf"), &mut catalog).is_err());
}

#[test]
fn bounds_name_the_exhausted_resource_including_longer_shared_paths() {
    for (limits, label) in [
        (
            SearchLimits {
                depth: 2,
                ..Default::default()
            },
            "depth",
        ),
        (
            SearchLimits {
                packages: 2,
                ..Default::default()
            },
            "package count",
        ),
        (
            SearchLimits {
                evaluations: 2,
                ..Default::default()
            },
            "candidate evaluation",
        ),
    ] {
        let fixture = Fixture {
            limits,
            ..Default::default()
        };
        let mut catalog = Catalog::new(vec![
            depends("demo.root", "1.0.0", &[("demo.left", "*"), ("demo.shared", "*")]),
            depends("demo.left", "1.0.0", &[("demo.shared", "*")]),
            depends("demo.shared", "1.0.0", &[]),
        ]);
        let issue = fixture.solve(official("demo.root"), &mut catalog).err().unwrap();
        assert_eq!(issue.code, DiagnosticCode::Rejected);
        assert!(issue.message.contains(label), "{issue}");
    }
}

#[test]
fn locked_then_installed_revisions_win_and_disabled_roots_stay_disabled() {
    let file = depends("demo.leaf", "1.0.0", &[("demo.shared", "^1")]);
    let mut fixture = Fixture {
        file: Some(file),
        ..Default::default()
    };
    let mut lock = InstallationLock::default();
    for (name, version, direct) in [("demo.shared", "1.1.0", false), ("demo.disabled", "1.0.0", true)] {
        let artifact = depends(name, version, &[]);
        lock.packages.insert(
            id(name),
            LockedPackage {
                version: version.parse().unwrap(),
                digest: artifact.digest(),
                provenance: PackageProvenance::LocalFile {},
                root: direct.then(|| "*".parse().unwrap()),
                pinned: false,
                dependencies: vec![],
            },
        );
        fixture.install(artifact, false);
    }
    fixture.install(depends("demo.shared", "1.4.0", &[]), false);
    fixture.profile.installation_lock = lock;
    let mut catalog = Catalog::default();
    let solution = fixture.solve(InstallTarget::LocalFile {}, &mut catalog).unwrap();
    assert_eq!(solution.artifacts().len(), 2);
    assert_eq!(solution.artifacts()[0].manifest().version.to_string(), "1.1.0");
    assert_eq!(solution.installation_lock().packages.len(), 3);
    assert_eq!(
        solution.installation_lock().packages[&id("demo.disabled")],
        fixture.profile.installation_lock.packages[&id("demo.disabled")]
    );
    fixture.file = Some(depends("demo.leaf", "1.0.0", &[("demo.shared", ">=1.3")]));
    let alternative = fixture.solve(InstallTarget::LocalFile {}, &mut catalog).unwrap();
    assert_eq!(alternative.artifacts()[0].manifest().version.to_string(), "1.4.0");
    assert!(catalog.listed.is_empty());
    assert!(fixture.profile.enabled.is_empty());
}

#[test]
fn rejected_host_capability_never_contacts_its_dependency_and_unknown_ids_need_a_mapping() {
    let unusable = package(
        "demo.root",
        "2.0.0",
        json!({
            "requires":[{"id":"fixture.missing","major":1}],
            "dependencies":[{"id":"demo.other","range":"^1","source":{"kind":"git","url":"https://example.test/team/other"}}]
        }),
    );
    let previous = depends("demo.root", "1.0.0", &[("demo.unlisted", "^1")]);
    let mut catalog = Catalog::new(vec![unusable, previous]);
    let mut fixture = Fixture::default();
    let issue = fixture
        .solve(
            InstallTarget::Official {
                package: id("demo.root"),
                version: Some("1.0.0".parse().unwrap()),
            },
            &mut catalog,
        )
        .err()
        .unwrap();
    assert_eq!(issue.code, DiagnosticCode::DependencyMissing);
    assert_eq!(issue.details.dependency_chain, [id("demo.root"), id("demo.unlisted")]);
    assert!(issue.details.recovery.unwrap().contains("demo.unlisted"));
    fixture.profile.installation_lock.source_pins.insert(
        id("demo.unlisted"),
        "https://example.test/other/approved".parse().unwrap(),
    );
    catalog.releases.push(depends("demo.unlisted", "1.0.0", &[]));
    let solution = fixture.solve(official("demo.root"), &mut catalog).unwrap();
    assert!(!catalog.listed.contains(&id("demo.other")));
    assert_eq!(
        solution.installation_lock().packages[&id("demo.unlisted")]
            .provenance
            .repository(),
        fixture.profile.installation_lock.source_pins.get(&id("demo.unlisted"))
    );
}

#[test]
fn repair_only_recovers_exact_locked_bytes_and_does_not_upgrade_or_relabel() {
    let old = depends("demo.root", "1.0.0", &[]);
    let mut catalog = Catalog::new(vec![old.clone(), depends("demo.root", "2.0.0", &[])]);
    let mut fixture = Fixture::default();
    let locked = LockedPackage {
        version: old.manifest().version.clone(),
        digest: old.digest(),
        provenance: catalog.registrations[&id("demo.root")].clone(),
        root: Some("*".parse().unwrap()),
        pinned: false,
        dependencies: vec![],
    };
    fixture
        .profile
        .installation_lock
        .packages
        .insert(id("demo.root"), locked.clone());
    let repair = InstallTarget::Repair {
        package: id("demo.root"),
    };
    let solved = fixture.solve(repair.clone(), &mut catalog).unwrap();
    assert_eq!(solved.installation_lock().packages[&id("demo.root")], locked);
    assert_eq!(catalog.fetched, vec![PackageSelection::from(&old)]);
    catalog.releases.remove(0);
    catalog
        .releases
        .push(package("demo.root", "1.0.0", json!({"description":"replacement"})));
    let issue = fixture.solve(repair, &mut catalog).err().unwrap();
    assert!(issue.message.contains(&old.digest().to_string()));
    assert_eq!(catalog.fetched.len(), 1);
}

#[test]
fn graph_journal_before_cutover_is_private_abortable_and_does_not_promote_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let open = || PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
    let store = open();
    let snapshot = store.installation_snapshot().unwrap();
    let solution = Fixture::default()
        .solve(official("demo.root"), &mut Catalog::new(diamond()))
        .unwrap();
    let approvals: Vec<_> = solution
        .artifacts()
        .iter()
        .map(|a| PackageApproval {
            selection: a.into(),
            grants: BTreeSet::new(),
            reenable: false,
        })
        .collect();
    let installation = snapshot.approve(&solution, &approvals, &[], &host(), &[]).unwrap();
    let content = dir.path().join("content");
    assert_eq!(std::fs::read_dir(&content).unwrap().count(), 0);
    let mut transaction = store.publication(snapshot.profile()).unwrap();
    transaction.record_installation(&installation).unwrap();
    assert_eq!(std::fs::read_dir(&content).unwrap().count(), 4);
    transaction.abort().unwrap();
    assert_eq!(std::fs::read_dir(&content).unwrap().count(), 0);
    assert_eq!(store.profile().unwrap(), PackageProfile::default());
    let mut interrupted = store.publication(snapshot.profile()).unwrap();
    interrupted.record_installation(&installation).unwrap();
    drop(interrupted);
    assert_eq!(open().profile().unwrap(), PackageProfile::default());
    for a in installation.artifacts() {
        assert!(open().staged(&a.manifest().id, a.digest()).is_err());
    }
    assert_eq!(
        store.check_snapshot(&snapshot).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(
        store
            .publication(snapshot.profile())
            .unwrap()
            .record_installation(&installation)
            .unwrap_err()
            .code,
        DiagnosticCode::StaleGeneration
    );
    // A new plan may reuse the immutable bytes left by the interrupted publication.
    let current = store.installation_snapshot().unwrap();
    let approved = current.approve(&solution, &approvals, &[], &host(), &[]).unwrap();
    let mut publication = store.publication(current.profile()).unwrap();
    publication.record_installation(&approved).unwrap();
    publication.confirm().unwrap();
    assert_eq!(open().profile().unwrap(), *approved.profile());
}

#[test]
fn a_changed_archive_aborts_the_whole_transaction_before_publication() {
    let dir = tempfile::tempdir().unwrap();
    let store = PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
    let local = depends("demo.local", "1.0.0", &[("demo.shared", "^1")]);
    store.stage(local.archive_bytes().to_vec()).unwrap();
    let snapshot = store.installation_snapshot().unwrap();
    let fixture = Fixture {
        profile: snapshot.profile().clone(),
        installed: snapshot.artifacts().to_vec(),
        file: Some(local.clone()),
        ..Default::default()
    };
    let solution = fixture
        .solve(InstallTarget::LocalFile {}, &mut Catalog::new(diamond()))
        .unwrap();
    let approvals: Vec<_> = solution
        .artifacts()
        .iter()
        .map(|a| PackageApproval {
            selection: a.into(),
            grants: BTreeSet::new(),
            reenable: true,
        })
        .collect();
    let batch = snapshot.approve(&solution, &approvals, &[], &host(), &[]).unwrap();
    let content = dir.path().join("content");
    let path = content.join(format!("{}.golden-extension", local.digest()));
    std::fs::write(&path, depends("demo.local", "2.0.0", &[]).archive_bytes()).unwrap();
    let mut transaction = store.publication(snapshot.profile()).unwrap();
    assert_eq!(
        transaction.record_installation(&batch).unwrap_err().code,
        DiagnosticCode::Conflict
    );
    drop(transaction);
    assert_eq!(store.profile().unwrap(), *snapshot.profile());
    assert_eq!(std::fs::read_dir(&content).unwrap().count(), 1);
    assert!(path.exists());
}

#[test]
fn private_native_payload_needs_separate_exact_trust_before_launch_admission() {
    use golden_extensions::native_helper::NativeHelperTrust;
    let dir = tempfile::tempdir().unwrap();
    let store = PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
    let snapshot = store.installation_snapshot().unwrap();
    let platform = HostPlatform {
        os: "windows".parse().unwrap(),
        arch: "x86_64".parse().unwrap(),
    };
    let mut host = host();
    host.platform = Some(platform.clone());
    host.classes.insert(ExecutionClass::NativeHelper);
    let native=PackageArtifact::pack(serde_json::from_value(json!({
        "format":"golden.package/1","sdkAbi":1,"id":"demo.native","name":"Native fixture","version":"1.0.0",
        "variants":[{"id":"windows-x64","os":"windows","arch":"x86_64","execution":"nativeHelper","path":"native/helper.exe"}],
        "permissions":[{"kind":"nativeHelper","scope":"windows-x64","required":true}]
    })).unwrap(),[("native/helper.exe".parse().unwrap(),b"fixture only".to_vec())].into(),ArchiveLimits::default()).unwrap();
    let fixture = Fixture {
        file: Some(native.clone()),
        ..Default::default()
    };
    let solution = fixture
        .solve_on(&host, InstallTarget::LocalFile {}, &mut Catalog::default())
        .unwrap();
    let trust = NativeHelperTrust::review(&native, &platform).unwrap();
    let mut decisions = [PackageApproval {
        selection: (&native).into(),
        grants: [trust.permission()].into(),
        reenable: false,
    }];
    assert_eq!(
        snapshot
            .approve(&solution, &decisions, &[], &host, &[])
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    decisions[0].grants.clear();
    assert_eq!(
        snapshot
            .approve(&solution, &decisions, &[], &host, &[])
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    let mut changed = trust.clone();
    changed.target.executable.sha256 = ContentDigest::hash(b"different");
    assert_eq!(
        snapshot
            .approve(&solution, &decisions, &[changed], &host, &[])
            .err()
            .unwrap()
            .code,
        DiagnosticCode::StaleGeneration
    );
    let installation = snapshot
        .approve(&solution, &decisions, std::slice::from_ref(&trust), &host, &[])
        .unwrap();
    {
        let journal = store.publication(snapshot.profile()).unwrap();
        let launch = journal
            .admit_installation_helper(&installation, &trust.selection, &platform)
            .unwrap();
        assert_eq!(launch.executable(), b"fixture only");
    }
    assert_eq!(store.profile().unwrap(), PackageProfile::default());
}
