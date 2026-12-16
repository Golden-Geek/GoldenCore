use std::{collections::BTreeMap, fs};

use golden_extensions::{
    ArchiveLimits, ContentDigest, DiagnosticCode, ExecutionClass, HostDescription, HostPlatform, PackageArtifact,
    PackageManifest, PackagePath, PackageSelection, PackageStore,
};
use serde_json::{Value, json};

fn windows() -> HostPlatform {
    HostPlatform {
        os: "windows".parse().unwrap(),
        arch: "x86_64".parse().unwrap(),
    }
}

fn manifest() -> PackageManifest {
    serde_json::from_value(json!({
        "format": "golden.package/1",
        "sdkAbi": 1,
        "id": "fixture.native",
        "name": "Native Trust Fixture",
        "version": "1.0.0",
        "variants": [
            {"id":"windows-x64", "os":"windows", "arch":"x86_64", "execution":"nativeHelper",
                "path":"native/windows/helper.exe", "dependencies":["native/windows/private.dll"]},
            {"id":"linux-x64", "os":"linux", "arch":"x86_64", "execution":"nativeHelper",
                "path":"native/linux/helper"}
        ],
        "permissions": [
            {"kind":"nativeHelper", "scope":"windows-x64", "required":true},
            {"kind":"nativeHelper", "scope":"linux-x64", "required":true},
            {"kind":"device", "scope":"fixture-device", "required":false}
        ]
    }))
    .unwrap()
}

fn files() -> BTreeMap<PackagePath, Vec<u8>> {
    [
        ("native/windows/helper.exe", b"fixture executable".as_slice()),
        ("native/windows/private.dll", b"fixture dependency".as_slice()),
        ("native/linux/helper", b"fixture Linux executable".as_slice()),
        ("assets/unrelated", b"ignored".as_slice()),
    ]
    .map(|(path, bytes)| (path.parse().unwrap(), bytes.to_vec()))
    .into()
}

fn pack(definition: PackageManifest, files: BTreeMap<PackagePath, Vec<u8>>) -> PackageArtifact {
    PackageArtifact::pack(definition, files, ArchiveLimits::default()).unwrap()
}

#[test]
fn native_admission_checks_exact_review_and_only_releases_its_payloads() {
    let root = tempfile::tempdir().unwrap();
    let open = || PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let store = open();
    let artifact = pack(manifest(), files());
    store.stage(artifact.archive_bytes().to_vec()).unwrap();
    let selection = PackageSelection::from(&artifact);
    let platform = windows();
    let reviewed = store.review_native_helper(&selection, &platform).unwrap();
    assert_eq!(
        reviewed.target.executable.sha256,
        ContentDigest::hash(b"fixture executable")
    );
    assert_eq!(
        reviewed.target.dependencies[0].sha256,
        ContentDigest::hash(b"fixture dependency")
    );
    assert!(
        reviewed
            .target
            .privileges
            .iter()
            .any(|scope| scope.scope.as_str() == "fixture-device")
    );

    let scope = reviewed.permission();
    let unapproved = store.profile().unwrap();
    assert_eq!(
        store
            .approve_staged(&selection, &[scope.clone()].into())
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied
    );
    assert_eq!(
        store.set_grant(&artifact, &scope, true).unwrap_err().code,
        DiagnosticCode::PermissionDenied
    );
    assert_eq!(
        store
            .publication(&unapproved)
            .unwrap()
            .admit_native_helper(&selection, &platform)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );

    let mut forged = reviewed.clone();
    forged.target.executable.sha256 = ContentDigest::hash(b"different");
    assert_eq!(
        store.approve_native_helper(&forged, &platform).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    store.approve_native_helper(&reviewed, &platform).unwrap();
    assert_eq!(
        store.publication(&unapproved).err().unwrap().code,
        DiagnosticCode::Conflict
    );
    let reopened = open();
    let approved = reopened.profile().unwrap();
    assert!(approved.grants.allows(&artifact, &scope));
    {
        let publication = reopened.publication(&approved).unwrap();
        let launch = publication.admit_native_helper(&selection, &platform).unwrap();
        assert_eq!(launch.target(), &reviewed.target);
        assert_eq!(launch.executable(), b"fixture executable");
        let deps: Vec<_> = launch
            .dependencies()
            .map(|(file, bytes)| (file.path.as_str(), bytes))
            .collect();
        assert_eq!(deps, [("native/windows/private.dll", b"fixture dependency".as_slice())]);
        let linux = HostPlatform {
            os: "linux".parse().unwrap(),
            ..platform.clone()
        };
        assert_eq!(
            publication.admit_native_helper(&selection, &linux).err().unwrap().code,
            DiagnosticCode::PermissionDenied
        );
        let other_arch = HostPlatform {
            arch: "aarch64".parse().unwrap(),
            ..platform.clone()
        };
        assert_eq!(
            publication
                .admit_native_helper(&selection, &other_arch)
                .err()
                .unwrap()
                .code,
            DiagnosticCode::Unsupported
        );
    }
    let mut host: HostDescription = serde_json::from_str(include_str!("fixtures/level-host.json")).unwrap();
    host.platform = Some(platform.clone());
    host.classes.insert(ExecutionClass::NativeHelper);
    assert!(
        artifact
            .compatibility(&host, &BTreeMap::new(), &approved.grants)
            .unwrap()
            .compatible
    );

    for changed_file in [
        "native/windows/helper.exe",
        "native/windows/private.dll",
        "assets/unrelated",
    ] {
        let mut changed_files = files();
        changed_files.get_mut(changed_file).unwrap().push(b'!');
        let changed = pack(manifest(), changed_files);
        store.stage(changed.archive_bytes().to_vec()).unwrap();
        let revision = PackageSelection::from(&changed);
        assert!(!approved.grants.allows(&changed, &scope));
        let current = store.profile().unwrap();
        let publication = store.publication(&current).unwrap();
        assert_eq!(
            publication
                .admit_native_helper(&revision, &platform)
                .err()
                .unwrap()
                .code,
            DiagnosticCode::PermissionDenied
        );
    }
    let mut new_privileges = manifest();
    new_privileges.permissions[2].scope = "different-device".parse().unwrap();
    let changed = pack(new_privileges, files());
    store.stage(changed.archive_bytes().to_vec()).unwrap();
    let revision = PackageSelection::from(&changed);
    let mut forged = reviewed.clone();
    forged.selection = revision;
    assert_eq!(
        store.approve_native_helper(&forged, &platform).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );

    store.revoke_grant(&selection, &scope).unwrap();
    assert_eq!(
        reopened.publication(&approved).err().unwrap().code,
        DiagnosticCode::Conflict
    );
    let revoked = reopened.profile().unwrap();
    let publication = reopened.publication(&revoked).unwrap();
    assert_eq!(
        publication
            .admit_native_helper(&selection, &platform)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
}

#[test]
fn older_native_scope_entries_do_not_authorize_launch_and_cache_replacement_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let store = PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let artifact = pack(manifest(), files());
    store.stage(artifact.archive_bytes().to_vec()).unwrap();
    let selection = PackageSelection::from(&artifact);
    let platform = windows();
    let review = store.review_native_helper(&selection, &platform).unwrap();
    let profile_path = root.path().join("profile.json");
    let mut profile: Value = serde_json::from_slice(&fs::read(&profile_path).unwrap()).unwrap();
    profile["grants"] = json!([{
        "package": selection.package,
        "digest": selection.digest,
        "permission": review.permission()
    }]);
    fs::write(&profile_path, serde_json::to_vec(&profile).unwrap()).unwrap();
    let legacy = store.profile().unwrap();
    assert!(!legacy.grants.allows(&artifact, &review.permission()));
    assert_eq!(
        store
            .publication(&legacy)
            .unwrap()
            .admit_native_helper(&selection, &platform)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );

    store.approve_native_helper(&review, &platform).unwrap();
    let cache_path = root
        .path()
        .join("content")
        .join(format!("{}.golden-extension", selection.digest));
    let mut changed = files();
    changed.get_mut("native/windows/helper.exe").unwrap()[0] ^= 1;
    let different_archive = pack(manifest(), changed);
    fs::write(cache_path, different_archive.archive_bytes()).unwrap();
    let approved = store.profile().unwrap();
    assert_eq!(
        store
            .publication(&approved)
            .unwrap()
            .admit_native_helper(&selection, &platform)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Conflict
    );
}

#[test]
fn native_manifest_rejects_ambiguous_entries_and_undeclared_dependencies() {
    let mut ambiguous = manifest();
    ambiguous.variants[1].os = ambiguous.variants[0].os.clone();
    let refusal = PackageArtifact::pack(ambiguous, files(), ArchiveLimits::default())
        .err()
        .unwrap();
    assert!(refusal.message.contains("multiple native entries"));

    let mut missing = manifest();
    missing.variants[0].dependencies = vec!["native/windows/absent.dll".parse().unwrap()];
    let refusal = PackageArtifact::pack(missing, files(), ArchiveLimits::default())
        .err()
        .unwrap();
    assert!(refusal.message.contains("separate declared dependencies"));

    let mut unscoped = manifest();
    unscoped.permissions.remove(0);
    let refusal = PackageArtifact::pack(unscoped, files(), ArchiveLimits::default())
        .err()
        .unwrap();
    assert!(refusal.message.contains("requires its own permission"));
}
