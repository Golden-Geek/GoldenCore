use golden_extensions::*;
use serde_json::{Value, json};

fn manifest() -> PackageManifest {
    serde_json::from_str(include_str!("fixtures/level-package/manifest.json")).unwrap()
}

fn pack(manifest: PackageManifest) -> ContractResult<PackageArtifact> {
    let behavior = include_bytes!("fixtures/level-package/behavior.js");
    PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), behavior.to_vec())].into(),
        ArchiveLimits::default(),
    )
}

#[test]
fn omitted_and_explicit_official_sources_pack_identically_and_git_is_canonical() {
    let mut definition = manifest();
    definition.dependencies = serde_json::from_value(json!([
        {"id":"studio.colors","range":"^1"},
        {"id":"studio.other","range":"^2","optional":true,
         "source":{"kind":"git","url":"https://GiThUb.com/Example/Other.git/"}}
    ]))
    .unwrap();
    let first = pack(definition.clone()).unwrap();
    definition.dependencies[0].source = PackageSource::Official {};
    definition.dependencies[1].source = PackageSource::Git {
        url: "https://github.com/example/other".parse().unwrap(),
    };
    let second = pack(definition.clone()).unwrap();
    assert_eq!(first.archive_bytes(), second.archive_bytes());
    let reopened = PackageArtifact::read(first.archive_bytes(), ArchiveLimits::default()).unwrap();
    assert_eq!(reopened.manifest().dependencies, definition.dependencies);
    let other: GitRepository = "https://Code.example.org:443/Group/Team/Repo.git".parse().unwrap();
    assert_eq!(other.as_str(), "https://code.example.org/Group/Team/Repo");
    assert!(other.github().is_none());
    assert_eq!(other, other.as_str().parse().unwrap());
}

#[test]
fn source_is_strict_and_cannot_supply_trust_or_a_local_filename() {
    for source in [
        json!({"kind":"git"}),
        json!({"kind":"localFile","path":"/tmp/extension"}),
        json!({"kind":"official","url":"https://other.example/repo"}),
        json!({"kind":"git","url":"https://code.example/repo","approved":true}),
        json!(null),
    ] {
        assert!(
            serde_json::from_value::<PackageSource>(source.clone()).is_err(),
            "{source}"
        );
    }
    for url in [
        "git@github.com:example/repo",
        "file:///repo",
        "http://host.example/r",
        "https://code.example/",
        "https://github.com/no-owner",
        "https://github.com/a/b/releases",
        "https://token@code.example/repo",
        "https://code.example/repo?token=private",
        "https://code.example/repo#tag",
        "https://code.example/group/../repo",
        "https://code.example/group%2frepo",
        "https://code.example/a//b",
        "https://code.example/a\\b",
        "https://code.example/a\nb",
    ] {
        assert!(url.parse::<GitRepository>().is_err(), "{url}");
    }
}

#[test]
fn named_feature_needs_a_unique_required_dependency_in_its_own_namespace() {
    let mut definition = manifest();
    definition.requires[0].owner = Some("fixture.level".parse().unwrap());
    let edge = json!({"id":"fixture.level","range":"^1"});
    for dependencies in [
        json!([]),
        json!([{"id":"fixture.other","range":"^1"}]),
        json!([{"id":"fixture.level","range":"^1","optional":true}]),
        json!([edge,{"id":"fixture.level","range":"^1","source":{"kind":"git","url":"https://code.example/other"}}]),
    ] {
        definition.dependencies = serde_json::from_value(dependencies).unwrap();
        assert_eq!(
            pack(definition.clone()).unwrap_err().code,
            DiagnosticCode::InvalidPackage
        );
    }
    definition.dependencies = serde_json::from_value(json!([edge])).unwrap();
    pack(definition.clone()).unwrap();
    definition.requires[0].owner = Some("fixture.other".parse().unwrap());
    definition.dependencies[0].id = "fixture.other".parse().unwrap();
    assert_eq!(pack(definition).unwrap_err().code, DiagnosticCode::InvalidPackage);
}

#[test]
fn only_the_local_manager_holds_the_proposed_graph() {
    let plan = json!({"id":"46bbe267-4155-470c-a2e4-29a20601d966","epoch":"9007199254740993"});
    let approval = json!({"selection":{"package":"lab.kit","digest":ContentDigest::hash(b"kit")},
        "grants":[{"kind":"service","scope":"profiles"}],"reenable":true});
    let parse = serde_json::from_value::<ExtensionManagerRequest>;
    for target in [
        json!({"kind":"localFile"}),
        json!({"kind":"official","package":"lab.kit","version":"1.0.0"}),
        json!({"kind":"git","url":"https://code.example/kit"}),
        json!({"kind":"update","package":"lab.kit"}),
        json!({"kind":"repair","package":"lab.kit"}),
    ] {
        assert!(matches!(
            parse(json!({"kind":"planInstall","target":target,"offline":true})).unwrap(),
            ExtensionManagerRequest::PlanInstall { offline: true, .. }
        ));
    }
    parse(json!({"kind":"planRemove","package":"lab.kit","cascade":false,"removeOrphans":true})).unwrap();
    parse(json!({"kind":"reviewPlan","plan":plan})).unwrap();
    parse(json!({"kind":"cancelPlan","plan":plan})).unwrap();
    let commit = json!({"kind":"commitPlan","plan":plan,"approvals":[approval]});
    let ExtensionManagerRequest::CommitPlan {
        plan: reference,
        approvals,
        native,
    } = parse(commit.clone()).unwrap()
    else {
        panic!()
    };
    assert_eq!(json!(reference), plan);
    assert!(native.is_empty());
    assert_eq!(json!(approvals), json!([approval]));
    for pointer in ["/plan/epoch", "/plan/id", "/approvals/0/selection/digest"] {
        let mut bad = commit.clone();
        *bad.pointer_mut(pointer).unwrap() = json!(1);
        assert!(parse(bad).is_err());
    }
    let mut forged = commit;
    forged["items"] = json!([]);
    assert!(parse(forged).is_err());
    assert!(parse(json!({"kind":"planInstall","target":{"kind":"localFile","path":"supplied"}})).is_err());
}

fn lock_record() -> Value {
    json!({
        "sourcePins":{"lab.kit":"https://code.example/kit"},
        "packages":{
            "lab.kit":{
                "version":"1.1.0","digest":ContentDigest::hash(b"kit"),"root":"^1","pinned":false,
                "provenance":{"kind":"git","url":"https://code.example/kit"},
                "dependencies":[{"id":"lab.base","range":"^2","source":{"kind":"official"},"optional":false}]
            },
            "lab.base":{
                "version":"2.2.0","digest":ContentDigest::hash(b"base"),"root":null,"pinned":true,
                "provenance":{"kind":"official","publisher":"Lab","repository":"https://code.example/base",
                    "index":ContentDigest::hash(b"index")},
                "dependencies":[]
            }
        }
    })
}

#[test]
fn profile_keeps_exact_edges_and_fences_a_change_in_provenance() {
    let temp = tempfile::tempdir().unwrap();
    let store = PackageStore::open(temp.path(), ArchiveLimits::default()).unwrap();
    let path = temp.path().join("profile.json");
    let mut profile = json!({"format":1,"confirmed":{},"grants":[],"installationLock":lock_record()});
    std::fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
    let snapshot = store.profile().unwrap();
    assert_eq!(json!(snapshot.installation_lock), lock_record());
    store.stage(pack(manifest()).unwrap().archive_bytes().to_vec()).unwrap();
    assert_eq!(store.profile().unwrap().installation_lock, snapshot.installation_lock);
    profile["installationLock"]["packages"]["lab.base"]["provenance"]["index"] = json!(ContentDigest::hash(b"updated"));
    std::fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
    assert_eq!(
        store.publication(&snapshot).err().unwrap().code,
        DiagnosticCode::Conflict
    );
}

#[test]
fn lock_rejects_mismatched_origins_and_unsatisfied_edges_even_offline() {
    for (pointer, value) in [
        ("/packages/lab.kit/root", json!("^3")),
        ("/packages/lab.base/version", json!("1.0.0")),
        ("/sourcePins/lab.kit", json!("https://code.example/impostor")),
        (
            "/packages/lab.kit/dependencies/0/source",
            json!({"kind":"git","url":"https://code.example/impostor"}),
        ),
    ] {
        let mut draft = lock_record();
        *draft.pointer_mut(pointer).unwrap() = value;
        let lock: InstallationLock = serde_json::from_value(draft).unwrap();
        assert_eq!(lock.check().unwrap_err().code, DiagnosticCode::Conflict);
    }
}
