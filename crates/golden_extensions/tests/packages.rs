use std::{collections::BTreeMap, sync::Barrier};

use golden_extensions::*;
use serde_json::{Value, json};

const SCRIPT: &[u8] = include_bytes!("fixtures/level-package/behavior.js");
const MANIFEST: &str = include_str!("fixtures/level-package/manifest.json");

fn manifest() -> PackageManifest {
    serde_json::from_str(MANIFEST).unwrap()
}

fn files() -> BTreeMap<PackagePath, Vec<u8>> {
    [("behavior.js".parse().unwrap(), SCRIPT.to_vec())].into()
}

fn host() -> HostDescription {
    serde_json::from_str(include_str!("fixtures/level-host.json")).unwrap()
}

fn pack(manifest: PackageManifest, files: BTreeMap<PackagePath, Vec<u8>>) -> PackageArtifact {
    PackageArtifact::pack(manifest, files, ArchiveLimits::default()).unwrap()
}

#[test]
fn archive_round_trips_larger_service_declarations_within_the_host_limit() {
    let mut definition = manifest();
    let input = SchemaDocument {
        root: Schema::Record {
            fields: (0..2_200)
                .map(|index| Field {
                    name: format!("setting{index}"),
                    required: false,
                    schema: Schema::Boolean,
                })
                .collect(),
        },
        definitions: vec![],
    };
    for index in 0..2 {
        definition.publishes_services.push(ServiceDescriptor {
            owner: definition.id.clone(),
            key: format!("studio.levels.settings-{index}@1").parse().unwrap(),
            minor: 0,
            effect: ServiceEffect::ReadOnly,
            cancellation: ServiceCancellation::Cancel,
            methods: vec![ServiceMethod {
                id: "read".parse().unwrap(),
                handler: Some("read".parse().unwrap()),
                input: input.clone(),
                output: SchemaDocument {
                    root: Schema::Boolean,
                    definitions: vec![],
                },
                budget: FeatureBudget {
                    max_input_bytes: 32_768,
                    max_output_bytes: 1024,
                    timeout_ms: 100,
                },
                scope: "read".parse().unwrap(),
            }],
            execution: ServiceExecution::QuickJs,
            events: vec![],
        });
    }
    let previous_limits = SchemaLimits {
        max_schema_fields: 4_096,
        ..SchemaLimits::default()
    };
    input.check(previous_limits).unwrap();
    let error = definition.check(previous_limits).unwrap_err();
    assert!(
        error
            .message
            .contains("package exceeds its combined schema declaration limit")
    );

    let artifact = pack(definition, files());
    let opened =
        PackageArtifact::read(std::io::Cursor::new(artifact.archive_bytes()), ArchiveLimits::default()).unwrap();
    assert_eq!(
        opened.manifest().publishes_services,
        artifact.manifest().publishes_services
    );
}

#[test]
fn plan_fixture_packs_and_reopens_as_identical_immutable_bytes() {
    assert_eq!(SCRIPT.len(), 89);
    assert_eq!(
        ContentDigest::hash(SCRIPT).to_string(),
        "7861bacc86803e6c480d42869043a942c363989b068f2adef6870f047520d0b8"
    );
    let first = pack(manifest(), files());
    let expected = include_str!("fixtures/level-package/archive.sha256").trim();
    assert_eq!(first.digest().to_string(), expected);
    let mut definition = manifest();
    definition.files.clear();
    let again = pack(definition, files());
    assert_eq!(first.archive_bytes(), again.archive_bytes());
    let opened = PackageArtifact::read(std::io::Cursor::new(first.archive_bytes()), ArchiveLimits::default()).unwrap();
    assert_eq!(opened.digest(), first.digest());
    assert_eq!(opened.file("behavior.js"), Some(SCRIPT));
    assert_eq!(opened.manifest().id.as_str(), "studio.levels");

    let mut payloads = files();
    payloads.insert("assets/palette.bin".parse().unwrap(), vec![0, 0xff, 42]);
    let mut definition = manifest();
    definition.files.clear();
    let bytes = pack(definition, payloads);
    assert_eq!(bytes.file("assets/palette.bin"), Some([0, 0xff, 42].as_slice()));
    assert_eq!(bytes.inspection().file_count, 3);
}

#[test]
fn command_uses_require_one_declared_route_and_matching_permission() {
    let mut definition = manifest();
    definition.uses_commands = vec![PackageCommandRequirement {
        id: "studio.other:launch".parse().unwrap(),
        scope: "launch".parse().unwrap(),
    }];
    let reject = |package: &PackageManifest, reason: &str| {
        let error = package.check(SchemaLimits::default()).unwrap_err();
        assert!(error.details.path.starts_with("/usesCommands"), "{error:?}");
        assert!(error.message.contains(reason), "{error:?}");
    };
    reject(&definition, "dependency");
    definition.dependencies = serde_json::from_value(json!([
        {"id":"studio.other", "range":"^1", "optional":true}
    ]))
    .unwrap();
    reject(&definition, "Command scope");
    definition.permissions = serde_json::from_value(json!([
        {"kind":"projectWrite", "scope":"launch", "required":false},
        {"kind":"command", "scope":"other", "required":false}
    ]))
    .unwrap();
    reject(&definition, "Command scope");
    definition.permissions[1].scope = "launch".parse().unwrap();
    let artifact = pack(definition.clone(), files());
    assert_eq!(artifact.manifest().uses_commands, definition.uses_commands);
    definition.uses_commands.push(definition.uses_commands[0].clone());
    reject(&definition, "duplicate");
    definition.uses_commands.pop();
    definition.uses_commands[0].id = "studio.levels:unknown".parse().unwrap();
    reject(&definition, "self-use");
}

#[test]
fn description_is_optional_checked_and_preserved_in_archive_inspection() {
    assert!(manifest().description.is_none());
    let mut definition = manifest();
    let description = "Transforms a Level value.\nUse the Level selector to choose it.";
    definition.description = Some(description.into());
    let packed = pack(definition.clone(), files());
    let opened = PackageArtifact::read(std::io::Cursor::new(packed.archive_bytes()), ArchiveLimits::default()).unwrap();
    assert_eq!(opened.inspection().manifest.description.as_deref(), Some(description));

    for rejected in [" \n".to_owned(), "bad\0text".into(), "a".repeat(2049)] {
        definition.description = Some(rejected);
        assert_eq!(
            definition.check(SchemaLimits::default()).unwrap_err().details.path,
            "/description"
        );
    }
}

#[test]
fn presentation_round_trips_and_requires_packaged_raster_assets() {
    let mut definition = manifest();
    definition.files.clear();
    let icon: PackagePath = "assets/icon.png".parse().unwrap();
    let screenshot: PackagePath = "assets/editor.webp".parse().unwrap();
    let presentation = PackagePresentation {
        author: Some("Studio North".into()),
        summary: Some("A quick control for project levels.".into()),
        tags: vec!["Levels".into()],
        website: Some("https://example.com/levels".into()),
        icon: Some(icon.clone()),
        screenshots: vec![PackageScreenshot {
            path: screenshot.clone(),
            caption: "The level editor".into(),
        }],
    };
    definition.presentation = Some(presentation.clone());
    let mut payloads = files();
    payloads.insert(icon.clone(), vec![1]);
    payloads.insert(screenshot, vec![1]);
    let artifact = pack(definition.clone(), payloads.clone());
    assert_eq!(artifact.manifest().presentation, Some(presentation));

    let pack_error = |definition, payloads| {
        PackageArtifact::pack(definition, payloads, ArchiveLimits::default())
            .unwrap_err()
            .details
            .path
    };
    for rejected in [
        "file:///tmp/icon.png",
        "javascript:void(0)",
        "https://user@example.com/",
    ] {
        let mut bad = definition.clone();
        bad.presentation.as_mut().unwrap().website = Some(rejected.into());
        assert_eq!(pack_error(bad, payloads.clone()), "/presentation/website");
    }
    payloads.insert(icon.clone(), vec![0; 48 * 1024 + 1]);
    assert_eq!(pack_error(definition.clone(), payloads.clone()), "/presentation/icon");
    payloads.remove(&icon);
    assert_eq!(pack_error(definition, payloads), "/presentation/icon");
}

#[test]
fn archive_rejects_bad_geometry_links_and_ambiguous_names() {
    let artifact = pack(manifest(), files());
    let bytes = artifact.archive_bytes();
    let end = bytes.len() - 22;
    let central = u32::from_le_bytes(bytes[end + 16..end + 20].try_into().unwrap()) as usize;
    for (offset, replacement) in [
        (central + 38, [0, 0, 0xff, 0xa1]), // Unix symlink
        (end + 16, [0, 0, 0, 0]),           // directory pointing into local record
        (central + 42, [1, 0, 0, 0]),       // noncontiguous local offset
    ] {
        let mut bad = bytes.to_vec();
        bad[offset..offset + 4].copy_from_slice(&replacement);
        assert!(PackageArtifact::open(bad, ArchiveLimits::default()).is_err());
    }
    let mut bad = bytes.to_vec();
    bad[8] = 8; // unsupported compression
    assert!(PackageArtifact::open(bad, ArchiveLimits::default()).is_err());
    let mut trailing = bytes.to_vec();
    trailing.push(0);
    assert!(PackageArtifact::open(trailing, ArchiveLimits::default()).is_err());
    assert!(PackageArtifact::open(bytes[..bytes.len() - 1].to_vec(), ArchiveLimits::default()).is_err());

    for path in [
        "../jump",
        "C:/file",
        "x\\y",
        "x//y",
        "./file",
        "aux/data",
        "a.txt.",
        "NUL.txt",
        "/path",
        "file:stream",
        "á.bin",
    ] {
        assert!(path.parse::<PackagePath>().is_err(), "{path}");
    }
    for names in [
        ["assets/name", "assets/NAME"],
        ["assets/a", "Assets/b"],
        ["assets/item", "assets/item/child"],
    ] {
        let mut payloads = files();
        for name in names {
            payloads.insert(name.parse().unwrap(), vec![]);
        }
        let mut definition = manifest();
        definition.files.clear();
        assert!(
            PackageArtifact::pack(definition, payloads, ArchiveLimits::default()).is_err(),
            "{names:?}"
        );
    }
}

#[test]
fn manifest_checks_json_digests_declarations_and_all_archive_limits() {
    let artifact = pack(manifest(), files());
    let bytes = artifact.archive_bytes();
    let mut corrupted = bytes.to_vec();
    let script = corrupted
        .windows(SCRIPT.len())
        .position(|slice| slice == SCRIPT)
        .unwrap();
    corrupted[script] ^= 1;
    assert!(PackageArtifact::open(corrupted, ArchiveLimits::default()).is_err());
    for (before, after) in [
        (b"\"optional\"".as_slice(), b"\"requires\"".as_slice()),
        (b"\"sdkAbi\"".as_slice(), b"\"sdkBad\"".as_slice()),
        (b"7861bacc".as_slice(), b"8861bacc".as_slice()),
    ] {
        let changed = rewrite_manifest(bytes.to_vec(), before, after);
        assert!(PackageArtifact::open(changed, ArchiveLimits::default()).is_err());
    }

    let mut extra = files();
    extra.insert("assets/extra.bin".parse().unwrap(), vec![0; 8]);
    assert!(PackageArtifact::pack(manifest(), extra, ArchiveLimits::default()).is_err());
    assert!(PackageArtifact::pack(manifest(), BTreeMap::new(), ArchiveLimits::default()).is_err());
    let mut wrong = files();
    wrong.get_mut("behavior.js").unwrap()[0] ^= 1;
    assert!(PackageArtifact::pack(manifest(), wrong, ArchiveLimits::default()).is_err());

    let mut definition: Value = serde_json::from_str(MANIFEST).unwrap();
    definition["extra"] = json!(true);
    assert!(serde_json::from_value::<PackageManifest>(definition).is_err());
    let mut undeclared = manifest();
    undeclared.requires.clear();
    assert!(PackageArtifact::pack(undeclared, files(), ArchiveLimits::default()).is_err());
    for limits in [
        ArchiveLimits {
            max_files: 1,
            ..Default::default()
        },
        ArchiveLimits {
            max_payload_bytes: 88,
            ..Default::default()
        },
        ArchiveLimits {
            max_manifest_bytes: 32,
            ..Default::default()
        },
        ArchiveLimits {
            max_archive_bytes: bytes.len() as u32 - 1,
            ..Default::default()
        },
    ] {
        assert!(PackageArtifact::read(std::io::Cursor::new(bytes), limits).is_err());
        assert!(PackageArtifact::pack(manifest(), files(), limits).is_err());
    }
}

// Mutates an equal-length JSON token in the two-file vector and repairs its ZIP CRC.
fn rewrite_manifest(mut zip: Vec<u8>, before: &[u8], after: &[u8]) -> Vec<u8> {
    let end = zip.len() - 22;
    let word = |offset: usize| u32::from_le_bytes(zip[offset..offset + 4].try_into().unwrap()) as usize;
    let first = word(end + 16);
    let central = first + 46 + "behavior.js".len();
    let local = word(central + 42);
    let length = word(local + 22);
    let start = local + 30 + "manifest.json".len();
    let data = &mut zip[start..start + length];
    let offset = data.windows(before.len()).position(|part| part == before).unwrap();
    data[offset..offset + before.len()].copy_from_slice(after);
    let crc = crc32fast::hash(data).to_le_bytes();
    zip[local + 14..local + 18].copy_from_slice(&crc);
    zip[central + 16..central + 20].copy_from_slice(&crc);
    zip
}

#[test]
fn offline_compatibility_distinguishes_unavailable_optional_and_denied_required_rights() {
    let original = pack(manifest(), files());
    let dependencies = BTreeMap::new();
    let mut grants = GrantSet::default();
    let supported = host();
    assert!(
        original
            .compatibility(&supported, &dependencies, &grants)
            .unwrap()
            .compatible
    );

    let mut rust_only = supported.clone();
    rust_only.classes.remove(&ExecutionClass::QuickJs);
    rust_only.contracts[0]
        .descriptor
        .classes
        .remove(&ExecutionClass::QuickJs);
    let failure = original.compatibility(&rust_only, &dependencies, &grants).unwrap();
    assert!(!failure.compatible);
    assert!(
        failure
            .diagnostics
            .iter()
            .any(|entry| entry.diagnostic.code == DiagnosticCode::Unsupported)
    );

    let mut optional_json: Value = serde_json::from_str(MANIFEST).unwrap();
    optional_json["optional"] = optional_json["requires"].take();
    optional_json.as_object_mut().unwrap().remove("requires");
    optional_json["contributes"][0]["gatedBy"] = json!({"id":"fixture.level.transform","major":1});
    let optional = pack(serde_json::from_value(optional_json).unwrap(), files());
    let mut empty = supported.clone();
    empty.contracts.clear();
    let report = optional.compatibility(&empty, &dependencies, &grants).unwrap();
    assert!(report.compatible);
    assert_eq!(report.unavailable_contributions[0].as_str(), "double");

    let mut requires_network = manifest();
    let scope = PermissionScope {
        kind: PermissionKind::Network,
        scope: "service".parse().unwrap(),
    };
    requires_network.permissions.push(PermissionNeed {
        kind: scope.kind,
        scope: scope.scope.clone(),
        required: true,
    });
    let protected = pack(requires_network, files());
    assert!(
        !protected
            .compatibility(&supported, &dependencies, &grants)
            .unwrap()
            .compatible
    );
    assert!(grants.set(&original, &scope, true).is_err());
    grants.set(&protected, &scope, true).unwrap();
    assert!(
        protected
            .compatibility(&supported, &dependencies, &grants)
            .unwrap()
            .compatible
    );
    let mut next = protected.manifest().clone();
    next.files.clear();
    let updated = [(
        "behavior.js".parse().unwrap(),
        b"throw new Error('behavior must stay inert during inspection');\n".to_vec(),
    )]
    .into();
    let next = pack(next, updated);
    assert_eq!(next.manifest().version, protected.manifest().version);
    assert!(
        !next
            .compatibility(&supported, &dependencies, &grants)
            .unwrap()
            .compatible
    );
}

#[test]
fn repository_updates_preserve_the_source_and_confirmed_revision() {
    let root = tempfile::tempdir().unwrap();
    let open = || PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let first = pack(manifest(), files());
    let id = first.manifest().id.clone();
    let source = "https://github.com/example/levels";
    let store = open();
    store.stage(first.archive_bytes().to_vec()).unwrap();
    assert!(store.profile().unwrap().repositories.is_empty());
    store.confirm(&first, None, &host()).unwrap();
    store
        .stage_repository(first.archive_bytes().to_vec(), source, &first.manifest().version, None)
        .unwrap();
    drop(store);

    let mut definition = manifest();
    definition.version = "2.0.0".parse().unwrap();
    let second = pack(definition, files());
    let store = open();
    let profile = store.profile().unwrap();
    assert_eq!(profile.repositories.get(&id).map(String::as_str), Some(source));
    for (repository, version, package) in [
        ("https://github.com/other/levels", &second.manifest().version, &id),
        (source, &first.manifest().version, &id),
        (source, &second.manifest().version, &"studio.other".parse().unwrap()),
    ] {
        assert!(
            store
                .stage_repository(second.archive_bytes().to_vec(), repository, version, Some(package))
                .is_err()
        );
        assert_eq!(store.profile().unwrap(), profile);
    }

    store
        .stage_repository(
            second.archive_bytes().to_vec(),
            source,
            &second.manifest().version,
            Some(&id),
        )
        .unwrap();
    assert!(
        store
            .stage_repository(
                first.archive_bytes().to_vec(),
                source,
                &first.manifest().version,
                Some(&id)
            )
            .is_err()
    );
    assert_eq!(store.confirmed(&id).unwrap().unwrap().digest(), first.digest());
    store.confirm(&second, Some(first.digest()), &host()).unwrap();
    let profile = store.profile().unwrap();
    store.confirm_enabled(&profile, BTreeMap::new()).unwrap();
    store.remove_disabled(&id).unwrap();
    assert!(open().profile().unwrap().repositories.is_empty());
}

#[test]
fn denied_or_invalid_candidates_leave_the_confirmed_revision_intact_after_reopen() {
    let root = tempfile::tempdir().unwrap();
    let store = PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let original = pack(manifest(), files());
    let installed = store.stage(original.archive_bytes().to_vec()).unwrap();
    let id = installed.manifest().id.clone();
    assert!(store.confirmed(&id).unwrap().is_none());
    store.confirm(&installed, None, &host()).unwrap();

    let scope = PermissionScope {
        kind: PermissionKind::ProjectWrite,
        scope: "level".parse().unwrap(),
    };
    let mut change = manifest();
    change.version = "2.0.0".parse().unwrap();
    change.permissions.push(PermissionNeed {
        kind: scope.kind,
        scope: scope.scope.clone(),
        required: true,
    });
    let next = pack(change, files());
    let candidate = store.stage(next.archive_bytes().to_vec()).unwrap();
    assert_eq!(
        store
            .confirm(&candidate, Some(installed.digest()), &host())
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied
    );
    assert!(store.stage(vec![0; 24]).is_err());
    drop(store);

    let store = PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    assert_eq!(store.confirmed(&id).unwrap().unwrap().digest(), installed.digest());
    assert_eq!(
        store.staged(&id, candidate.digest()).unwrap().archive_bytes(),
        candidate.archive_bytes()
    );
    store.set_grant(&candidate, &scope, true).unwrap();
    assert_eq!(
        store.confirm(&candidate, None, &host()).unwrap_err().code,
        DiagnosticCode::Conflict
    );
    store.confirm(&candidate, Some(installed.digest()), &host()).unwrap();
    drop(store);
    let store = PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    assert_eq!(store.confirmed(&id).unwrap().unwrap().digest(), candidate.digest());
    assert!(store.grants().unwrap().allows(&candidate, &scope));
    store.set_grant(&candidate, &scope, false).unwrap();
    assert!(
        !PackageStore::open(root.path(), ArchiveLimits::default())
            .unwrap()
            .grants()
            .unwrap()
            .allows(&candidate, &scope)
    );
}

#[test]
fn selection_journal_recovers_the_last_confirmed_revision_and_honors_interrupted_disable() {
    let root = tempfile::tempdir().unwrap();
    let open = || PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let store = open();
    let installed = store.stage(pack(manifest(), files()).archive_bytes().to_vec()).unwrap();
    let id = installed.manifest().id.clone();
    store.confirm(&installed, None, &host()).unwrap();
    let before = store.profile().unwrap();
    let mut revision = manifest();
    revision.version = "2.0.0".parse().unwrap();
    let update = store.stage(pack(revision, files()).archive_bytes().to_vec()).unwrap();
    let enabled = [(id.clone(), update.digest())].into();

    let mut transaction = store.publication(&before).unwrap();
    transaction.record(enabled, false).unwrap();
    drop(transaction);
    assert_eq!(open().confirmed(&id).unwrap().unwrap().digest(), installed.digest());

    let mut rejected = store.publication(&before).unwrap();
    rejected.record(BTreeMap::new(), true).unwrap();
    rejected.abort().unwrap();
    assert_eq!(open().confirmed(&id).unwrap().unwrap().digest(), installed.digest());

    let mut interrupted = store.publication(&before).unwrap();
    interrupted.record(BTreeMap::new(), true).unwrap();
    drop(interrupted);
    let recovered = open();
    assert!(recovered.confirmed(&id).unwrap().is_none());
    assert!(recovered.profile().unwrap().enabled.is_empty());
    assert_eq!(recovered.profile().unwrap().installed[&id].len(), 2);
    assert!(recovered.staged(&id, installed.digest()).is_ok());
}

#[test]
fn archive_collection_can_retry_after_the_package_is_removed_from_the_profile() {
    let root = tempfile::tempdir().unwrap();
    let open = || PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let store = open();
    let artifact = store.stage(pack(manifest(), files()).archive_bytes().to_vec()).unwrap();
    let id = artifact.manifest().id.clone();
    let path = root
        .path()
        .join("content")
        .join(format!("{}.golden-extension", artifact.digest()));
    let saved = root.path().join("stored-archive-backup");
    store.confirm(&artifact, None, &host()).unwrap();
    assert_eq!(store.remove_disabled(&id).unwrap_err().code, DiagnosticCode::Conflict);
    store
        .confirm_enabled(&store.profile().unwrap(), BTreeMap::new())
        .unwrap();
    std::fs::rename(&path, &saved).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(store.remove_disabled(&id).unwrap_err().code, DiagnosticCode::Rejected);
    assert!(!open().profile().unwrap().installed.contains_key(&id));
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&saved, &path).unwrap();
    assert!(path.exists());
    assert_eq!(
        store.staged(&id, artifact.digest()).err().unwrap().code,
        DiagnosticCode::Unavailable
    );
    open().remove_disabled(&id).unwrap();
    assert!(!path.exists());
}

#[test]
fn offline_report_checks_platform_variants_and_host_archive_limits() {
    let mut definition = manifest();
    definition.behavior = None;
    definition.files.clear();
    definition.contributes[0].execution = Some(ExecutionClass::Wasm);
    definition.contributes[0].variant = Some("windows-x64".parse().unwrap());
    definition.variants.push(PlatformVariant {
        id: "windows-x64".parse().unwrap(),
        os: "windows".parse().unwrap(),
        arch: "x86_64".parse().unwrap(),
        execution: ExecutionClass::Wasm,
        path: "assets/handler.wasm".parse().unwrap(),
        dependencies: Vec::new(),
    });
    let payloads = [("assets/handler.wasm".parse().unwrap(), b"opaque wasm payload".to_vec())].into();
    let artifact = pack(definition, payloads);
    let mut host = host();
    host.classes.insert(ExecutionClass::Wasm);
    host.contracts[0].descriptor.classes.insert(ExecutionClass::Wasm);
    host.platform = Some(HostPlatform {
        os: "windows".parse().unwrap(),
        arch: "x86_64".parse().unwrap(),
    });
    let dependencies = BTreeMap::new();
    let grants = GrantSet::default();
    assert!(
        artifact
            .compatibility(&host, &dependencies, &grants)
            .unwrap()
            .compatible
    );
    host.platform.as_mut().unwrap().arch = "aarch64".parse().unwrap();
    let wrong = artifact.compatibility(&host, &dependencies, &grants).unwrap();
    assert!(
        wrong
            .diagnostics
            .iter()
            .any(|entry| entry.blocking && entry.diagnostic.message.contains("host platform"))
    );
    host.archive_limits.max_files = 1;
    let too_large = artifact.compatibility(&host, &dependencies, &grants).unwrap();
    assert!(
        too_large
            .diagnostics
            .iter()
            .any(|entry| entry.blocking && entry.diagnostic.details.path == "/archive")
    );
}

#[test]
fn expanded_nodes_have_a_separate_inclusive_budget() {
    let mut definition = manifest();
    definition.authored_types.push(
        serde_json::from_value(json!({
            "id":"studio.levels:meters", "schema":1, "label":"Meters", "fields":[
                {"id":"banks", "label":"Banks","definition":{"kind":"collection","maxRows":2500,"fields":[
                    {"id":"value", "label":"Level","definition":{"kind":"parameter","default":{"Float":3.0}}}
                ]}}
            ]
        }))
        .unwrap(),
    );
    // Root, collection, then 2500 rows with one parameter each.
    let mut limits = SchemaLimits {
        max_authored_nodes: 5002,
        ..SchemaLimits::default()
    };
    definition.check(limits).unwrap();
    limits.max_authored_nodes -= 1;
    assert!(
        definition
            .check(limits)
            .unwrap_err()
            .message
            .contains("expanded authored tree")
    );
}

#[test]
fn published_schema_fields_share_one_package_budget() {
    let mut definition = manifest();
    definition.requires.clear();
    definition.contributes.clear();
    for key in ["studio.levels.one@1", "studio.levels.two@1"] {
        let mut published = host().contracts[0].descriptor.clone();
        published.owner = Namespace::from(definition.id.clone());
        published.key = key.parse().unwrap();
        published.default_implementation = None;
        definition.publishes.push(published);
    }
    let limits = SchemaLimits {
        max_schema_fields: 6,
        ..Default::default()
    };
    for contract in &definition.publishes {
        contract.check(limits).unwrap();
    }
    assert!(
        definition
            .check(limits)
            .unwrap_err()
            .message
            .contains("combined schema declaration limit")
    );
    definition.publishes[0].default_implementation = Some("studio.levels:unknown".parse().unwrap());
    assert!(
        definition
            .check(SchemaLimits::default())
            .unwrap_err()
            .message
            .contains("must name a local binding")
    );
}

#[test]
fn offline_resolution_uses_the_named_publishers_exact_selected_revision() {
    let host = host();
    let owner: PackageId = "studio.publisher".parse().unwrap();
    let mut definition = manifest();
    definition.id = owner.clone();
    definition.requires.clear();
    definition.contributes.clear();
    definition.behavior = None;
    definition.files.clear();
    let mut published = host.contracts[0].descriptor.clone();
    published.owner = Namespace::from(owner.clone());
    published.key = "studio.publisher.transform@1".parse().unwrap();
    published.default_implementation = None;
    definition.publishes.push(published);
    let provider = pack(definition.clone(), BTreeMap::new());

    let mut consumes = manifest();
    consumes.requires[0].id = "studio.publisher.transform".parse().unwrap();
    consumes.requires[0].owner = Some(owner.clone());
    consumes.contributes[0].contract = consumes.requires[0].id.clone();
    consumes.dependencies.push(PackageDependency {
        id: owner.clone(),
        range: "^1.0".parse().unwrap(),
        optional: false,
        source: PackageSource::default(),
    });
    let consumer = pack(consumes, files());
    let grants = GrantSet::default();
    let good = [(owner.clone(), provider.revision())].into();
    assert!(consumer.compatibility(&host, &good, &grants).unwrap().compatible);
    definition.version = "2.0.0".parse().unwrap();
    let wrong = [(owner, pack(definition, BTreeMap::new()).revision())].into();
    let report = consumer.compatibility(&host, &wrong, &grants).unwrap();
    assert!(!report.compatible);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|entry| entry.diagnostic.details.actual.as_deref() == Some("2.0.0"))
    );
    assert!(
        !consumer
            .compatibility(&host, &BTreeMap::new(), &grants)
            .unwrap()
            .compatible
    );
}

#[test]
fn independent_store_writers_cannot_confirm_two_updates_against_one_base() {
    let root = tempfile::tempdir().unwrap();
    let first = PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let second = PackageStore::open(root.path(), ArchiveLimits::default()).unwrap();
    let original = pack(manifest(), files());
    first.stage(original.archive_bytes().to_vec()).unwrap();
    first.confirm(&original, None, &host()).unwrap();

    let mut change = manifest();
    change.version = "1.1.0".parse().unwrap();
    let left = first
        .stage(pack(change.clone(), files()).archive_bytes().to_vec())
        .unwrap();
    change.version = "1.2.0".parse().unwrap();
    let right = second.stage(pack(change, files()).archive_bytes().to_vec()).unwrap();
    let start = Barrier::new(2);
    let outcomes = std::thread::scope(|scope| {
        let confirm = |store: &PackageStore, candidate: &PackageArtifact| {
            start.wait();
            store
                .confirm(candidate, Some(original.digest()), &host())
                .map(|()| candidate.digest())
        };
        let first = &first;
        let left = &left;
        let spawned = scope.spawn(move || confirm(first, left));
        let competing = confirm(&second, &right);
        [spawned.join().unwrap(), competing]
    });
    let winner = outcomes.iter().find_map(|result| result.as_ref().ok()).unwrap();
    let conflict = outcomes.iter().find_map(|result| result.as_ref().err()).unwrap();
    assert_eq!(conflict.code, DiagnosticCode::Conflict);
    assert_eq!(
        first.confirmed(&original.manifest().id).unwrap().unwrap().digest(),
        *winner
    );
}
