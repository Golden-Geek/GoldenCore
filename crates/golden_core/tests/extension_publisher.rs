use std::sync::Arc;

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, DiagnosticCode, ExtensionChange, PackageArtifact, PackageManifest,
        PackageSelection, PackageStore, PermissionScope, ServiceRequirement,
    },
    ui_sync::UiProjectFileSpec,
};
use serde_json::json;

golden_core::define_node_enum!(
    pub enum PublisherApp {}
);
impl ProjectLifecycle for PublisherApp {}

#[test]
#[ignore = "requires GOLDEN_DECISION_TOOL pointing to the packaged Golden author tool"]
fn decision_starters_call_an_independent_provider_tree_on_one_host() {
    use golden_core::extensions::{PermissionKind, SdkExport, describe_host};
    use std::{env, process::Command};

    let root = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<PublisherApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(root.path().join("profile"), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let host = root.path().join("host");
    SdkExport::host(&describe_host::<PublisherApp>().unwrap())
        .unwrap()
        .write_to(&host)
        .unwrap();
    let status = Command::new("node")
        .arg("tests/fixtures/decision-starters.mjs")
        .arg(env::var_os("GOLDEN_DECISION_TOOL").expect("supply the packaged author tool directory"))
        .arg(host.join("sdk.json"))
        .arg(root.path())
        .status()
        .unwrap();
    assert!(status.success());

    let manager = runtime.extensions();
    let install = |name: &str, approve: bool| {
        let selection = manager
            .stage_file(&root.path().join(format!("{name}.golden-extension")))
            .unwrap();
        if approve {
            let grant = PermissionScope {
                kind: PermissionKind::Service,
                scope: "calculate".parse().unwrap(),
            };
            manager
                .approve_activation(&selection, manager.status().epoch, &[grant].into())
                .unwrap();
        }
        let package = selection.package.clone();
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
        package
    };
    install("studio.math", false);
    let consumer = install("studio.reader", true);
    let calculate = |scale: bool| {
        let lease = runtime.extension_registry().lease(&consumer).unwrap();
        let method = runtime
            .resolve_published_service_method(
                &lease,
                &"studio.reader.calculator@1".parse().unwrap(),
                &"calculate".parse().unwrap(),
            )
            .unwrap()
            .unwrap();
        let input = json!({"value":3,"scale":scale,"route":"studio.pipeline:increment"});
        runtime
            .invoke_published_service_method(&method, &serde_json::to_vec(&input).unwrap())
            .unwrap()
    };
    assert_eq!(calculate(false), json!({"status":"unavailable"}));
    install("studio.pipeline", false);
    assert_eq!(calculate(false), json!({"status":"ok","value":4}));
    assert_eq!(calculate(true), json!({"status":"choose-scale"}));
    let leaf = install("studio.scale", false);
    assert_eq!(calculate(true), json!({"status":"ok","value":7}));
    assert_eq!(calculate(false), json!({"status":"ok","value":4}));
    let alternative = install("other.scale", false);
    assert_eq!(calculate(true), json!({"status":"choose-scale"}));
    manager.remove(&alternative).unwrap();
    assert_eq!(calculate(true), json!({"status":"ok","value":7}));
    manager.remove(&leaf).unwrap();
    assert_eq!(calculate(true), json!({"status":"choose-scale"}));
}

#[test]
#[ignore = "requires npm ci and GOLDEN_EXTENSION_ARCHIVE pointing to the built archive tool"]
fn sdk_packages_route_exact_decisions_without_a_default() {
    use golden_core::extensions::{
        BindingRequirement, BindingTarget, PackageSource, PermissionKind, SdkExport, describe_host,
    };
    use std::{path::Path, process::Command};

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<PublisherApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(root.join("profile"), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    SdkExport::host(&describe_host::<PublisherApp>().unwrap())
        .unwrap()
        .write_to(&root.join("host"))
        .unwrap();

    // Compile separate projects against this host. Only the publisher archive crosses projects.
    let manager = runtime.extensions();
    let pack = |name: &str, dependency: Option<&Path>| {
        let archive = root.join(format!("{name}.golden-extension"));
        let mut cli = Command::new("node");
        cli.args(["../../packages/golden-extension-tool/cli.mjs", "pack"])
            .arg(Path::new("tests/fixtures/keyed_decision").join(name))
            .arg("--host")
            .arg(root.join("host/sdk.json"))
            .arg("--out")
            .arg(&archive);
        if let Some(dependency) = dependency {
            cli.arg("--dependency").arg(dependency);
        }
        let output = cli.output().unwrap();
        assert!(
            output.status.success(),
            "packing {name}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        archive
    };
    let install = |archive: &Path, scope: Option<&str>| {
        let selection = manager.stage_file(archive).unwrap();
        if let Some(scope) = scope {
            let grant = PermissionScope {
                kind: PermissionKind::Service,
                scope: scope.parse().unwrap(),
            };
            manager
                .approve_activation(&selection, manager.status().epoch, &[grant].into())
                .unwrap();
        }
        let package = selection.package.clone();
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
        package
    };
    let archive = pack("publisher", None);
    // Author tooling must validate foreign static data against the actual
    // publisher archive even if no provider worker can run.
    let bad = root.join("invalid");
    std::fs::create_dir(&bad).unwrap();
    let source = include_str!("fixtures/keyed_decision/double/extension.ts");
    std::fs::write(bad.join("extension.ts"), source.replace("label: 'Double'", "label: 2")).unwrap();
    let rejected = Command::new("node")
        .args(["../../packages/golden-extension-tool/cli.mjs", "pack"])
        .arg(&bad)
        .arg("--host")
        .arg(root.join("host/sdk.json"))
        .arg("--dependency")
        .arg(&archive)
        .arg("--out")
        .arg(root.join("bad.golden-extension"))
        .arg("--json")
        .output()
        .unwrap();
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&rejected.stdout),
        String::from_utf8_lossy(&rejected.stderr)
    );
    assert!(
        !rejected.status.success() && report.contains("/contributes/apply/data/label"),
        "{report}"
    );
    assert!(!root.join("bad.golden-extension").exists());
    let publisher = install(&archive, Some("calculate"));
    let invoke = |package: &_, key: &str, method: &str, input: serde_json::Value| {
        let lease = runtime.extension_registry().lease(package).unwrap();
        let handle = runtime
            .resolve_published_service_method(&lease, &key.parse().unwrap(), &method.parse().unwrap())
            .unwrap()
            .unwrap();
        runtime
            .invoke_published_service_method(&handle, &serde_json::to_vec(&input).unwrap())
            .unwrap()
    };
    let calculate = |route: &str| {
        invoke(
            &publisher,
            "studio.arithmetic.calculator@1",
            "calculate",
            json!({"route": route, "value": 7}),
        )
    };
    let double = "studio.double:apply";
    let negate = "studio.negate:apply";
    assert_eq!(calculate(""), json!({"candidates": []}));
    assert_eq!(calculate(double), json!({"candidates": [], "error": "unavailable"}));

    let probe = install(&pack("negate", Some(&archive)), Some("probe"));
    let removable = install(&pack("double", Some(&archive)), None);
    let catalog = || {
        runtime
            .provider_catalog(
                &runtime.extension_registry().lease(&publisher).unwrap(),
                &"studio.arithmetic.transform@1".parse().unwrap(),
            )
            .unwrap()
    };
    let entries = catalog();
    assert_eq!(entries, catalog());
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].descriptor, Some(json!({"label":"Double"})));
    assert_eq!(entries[1].descriptor, Some(json!({"label":"Negate"})));
    assert_ne!(entries[0].revision, entries[1].revision);
    {
        let registry = runtime.extension_registry();
        let plan = registry.plan().unwrap();
        for (provider, expected) in [
            (&removable, PackageSource::Official {}),
            (
                &probe,
                PackageSource::Git {
                    url: "https://code.example.org/studio/Arithmetic".parse().unwrap(),
                },
            ),
        ] {
            let binding = plan.active[provider]
                .bindings
                .iter()
                .find(|binding| {
                    matches!(&binding.requirement, BindingRequirement::Package { id, source, .. }
                    if id == &publisher && source == &expected)
                })
                .unwrap();
            assert_eq!(
                binding.target,
                Some(BindingTarget::Package {
                    selection: plan.active[&publisher].selection.clone()
                })
            );
        }
    }
    assert_eq!(calculate(double), json!({"candidates": [double, negate], "result": 14}));
    assert_eq!(calculate(negate), json!({"candidates": [double, negate], "result": -7}));
    assert_eq!(
        invoke(&probe, "studio.negate.probe@1", "reenter", json!(7)),
        json!("studio.negate/studio.negate")
    );

    manager.remove(&removable).unwrap();
    let remaining = catalog();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].implementation, entries[1].implementation);
    assert_ne!(remaining[0].revision, entries[1].revision);
    assert_eq!(
        calculate(double),
        json!({"candidates": [negate], "error": "unavailable"})
    );
    assert_eq!(calculate(negate), json!({"candidates": [negate], "result": -7}));
}

const PUBLISHER: &str = include_str!("fixtures/published_palette/publisher.json");
const PUBLISHER_JS: &[u8] = include_bytes!("fixtures/published_palette/publisher.js");
const CONSUMER: &str = include_str!("fixtures/published_palette/consumer.json");
const CONSUMER_JS: &[u8] = include_bytes!("fixtures/published_palette/consumer.js");
const MIX: &[u8] = br#"{"a":[0.25,0.25,0.75],"b":[0.75,0.25,0.25],"mix":0.5}"#;

fn stage(runtime: &ProductionRuntime<PublisherApp>, manifest: PackageManifest, source: &[u8]) -> PackageSelection {
    let artifact = artifact(manifest, source);
    runtime.extensions().stage(artifact.archive_bytes().to_vec()).unwrap()
}

fn artifact(manifest: PackageManifest, source: &[u8]) -> PackageArtifact {
    PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), source.to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn independently_published(owner: &str, optional_palette: bool) -> PackageManifest {
    let mut manifest: PackageManifest = serde_json::from_str(PUBLISHER).unwrap();
    manifest.id = owner.parse().unwrap();
    let feature = &mut manifest.publishes[0];
    feature.owner = owner.parse().unwrap();
    feature.key = format!("{owner}.echo@1").parse().unwrap();
    feature.default_implementation = Some(format!("{owner}:original").parse().unwrap());
    manifest.contributes[0].contract = feature.key.id().clone();
    if optional_palette {
        let consumer: PackageManifest = serde_json::from_str(CONSUMER).unwrap();
        manifest.optional = consumer.requires;
        manifest.dependencies = consumer.dependencies;
        manifest.dependencies[0].optional = true;
    }
    manifest
}

#[test]
fn service_methods_validate_wire_types_and_revoke_handles_on_disable_or_grant_change() {
    let directory = tempfile::tempdir().unwrap();
    let open_store = || PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
    let store = open_store();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<PublisherApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(open_store()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let caller = |id: &str, optional| {
        let manifest = serde_json::from_value(json!({
            "format": "golden.package/1", "sdkAbi": 1, "id": id, "name": id, "version": "1.0.0",
            "dependencies": [{"id": "studio.palette", "range": "^1", "optional": optional}],
            "usesServices": [{"owner": "studio.palette", "key": "studio.palette.lookup@1", "optional": optional, "methods": ["color"]}],
            "permissions": [{"kind": "service", "scope": "palette-read", "required": false}]
        })).unwrap();
        let artifact = PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default()).unwrap();
        let selection = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
        (artifact, selection)
    };
    let (b_archive, b) = caller("studio.blender", false);
    let (_, c) = caller("studio.optional", true);
    let manifest: PackageManifest =
        serde_json::from_str(include_str!("fixtures/published_palette/service.json")).unwrap();
    let a = stage(
        &runtime,
        manifest.clone(),
        include_bytes!("fixtures/published_palette/service.js"),
    );
    let access = PermissionScope::from(&b_archive.manifest().permissions[0]);
    let key = "studio.palette.lookup@1".parse().unwrap();
    let method = "color".parse().unwrap();
    let enable = |selection: &PackageSelection| {
        manager.apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
    };
    let call = |handle: &_, input: &[u8]| runtime.invoke_published_service_method(handle, input);
    let resolve = |selection: &PackageSelection| {
        let lease = runtime.extension_registry().lease(&selection.package).unwrap();
        runtime.resolve_published_service_method(&lease, &key, &method)
    };

    assert_eq!(enable(&b).unwrap_err().code, DiagnosticCode::DependencyMissing);
    enable(&c).unwrap();
    assert!(resolve(&c).unwrap().is_none());
    enable(&a).unwrap();
    enable(&b).unwrap();
    assert_eq!(resolve(&b).err().unwrap().code, DiagnosticCode::PermissionDenied);
    assert_eq!(resolve(&c).err().unwrap().code, DiagnosticCode::PermissionDenied);

    store.set_grant(&b_archive, &access, true).unwrap();
    enable(&b).unwrap();
    let handle = resolve(&b).unwrap().unwrap();
    assert_eq!(call(&handle, br#""orange""#).unwrap(), json!(16744448));
    let malformed = call(&handle, b"1").unwrap_err();
    assert_eq!(malformed.code, DiagnosticCode::InvalidPayload);
    assert_eq!(malformed.details.path, "/methods/color/input");
    let bad_reply = call(&handle, br#""broken""#).unwrap_err();
    assert_eq!(bad_reply.code, DiagnosticCode::InvalidPayload);
    assert_eq!(bad_reply.details.path, "/methods/color/output");

    let mut broken = manifest;
    broken.version = "1.0.1".parse().unwrap();
    let bad_update = stage(&runtime, broken, b"export default {activate(ctx){}}");
    assert_eq!(enable(&bad_update).unwrap_err().code, DiagnosticCode::InvalidPackage);
    assert_eq!(call(&handle, br#""orange""#).unwrap(), json!(16744448));

    manager
        .apply(ExtensionChange::Disable {
            package: a.package.clone(),
        })
        .unwrap();
    assert_eq!(
        call(&handle, br#""orange""#).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert!(runtime.extension_registry().lease(&b.package).is_none());
    assert!(resolve(&c).unwrap().is_none());
    enable(&a).unwrap();
    assert_eq!(
        call(&handle, br#""orange""#).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    let recovered = resolve(&b).unwrap().unwrap();
    assert_eq!(call(&recovered, br#""orange""#).unwrap(), json!(16744448));

    store.set_grant(&b_archive, &access, false).unwrap();
    enable(&b).unwrap();
    assert_eq!(
        call(&recovered, br#""orange""#).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(resolve(&b).err().unwrap().code, DiagnosticCode::PermissionDenied);
}

#[test]
fn quickjs_service_calls_await_checked_replies_and_reject_cycles_before_dispatch() {
    let directory = tempfile::tempdir().unwrap();
    let open_store = || PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
    let store = open_store();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<PublisherApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(open_store()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let stage = |manifest, source| {
        let archive = artifact(manifest, source);
        let selection = manager.stage(archive.archive_bytes().to_vec()).unwrap();
        store
            .set_grant(
                &archive,
                &PermissionScope::from(&archive.manifest().permissions[0]),
                true,
            )
            .unwrap();
        selection
    };
    let mut publisher: PackageManifest = serde_json::from_str(PUBLISHER).unwrap();
    let fixture: PackageManifest =
        serde_json::from_str(include_str!("fixtures/published_palette/service.json")).unwrap();
    publisher.publishes_services = fixture.publishes_services;
    publisher.publishes_services[0].methods[0].budget.timeout_ms = 1_000;
    let use_service = |owner: &str, name: &str, optional| -> ServiceRequirement {
        serde_json::from_value(
            json!({"owner": owner, "key": format!("{owner}.{name}@1"), "optional": optional, "methods": ["color"]}),
        )
        .unwrap()
    };
    let grant = serde_json::from_value(json!({"kind":"service", "scope":"palette-read", "required":true})).unwrap();
    publisher.permissions = vec![grant];
    publisher.uses_services = vec![use_service("studio.palette", "lookup", false)];

    let relay = |mut manifest: PackageManifest, optional| {
        let mut service = publisher.publishes_services[0].clone();
        service.owner = manifest.id.clone();
        service.key = format!("{}.relay@1", manifest.id).parse().unwrap();
        service.methods[0].handler = Some("relay-color".parse().unwrap());
        manifest.publishes_services = vec![service];
        manifest.permissions = publisher.permissions.clone();
        manifest.uses_services = vec![
            use_service("studio.palette", "lookup", optional),
            use_service(manifest.id.as_str(), "relay", false),
        ];
        manifest
    };
    let b = stage(
        relay(serde_json::from_str(CONSUMER).unwrap(), false),
        include_bytes!("fixtures/published_palette/service_consumer.js"),
    );
    let c = stage(
        relay(independently_published("studio.optional", true), true),
        include_bytes!("fixtures/published_palette/service_optional.js"),
    );
    let a = stage(
        publisher.clone(),
        include_bytes!("fixtures/published_palette/service_publisher.js"),
    );
    let n_archive = artifact(
        independently_published("studio.counter", false),
        b"let calls = 0; export default {activate(ctx){ctx.features.bind('original',()=>({rgb:[++calls/8,0.25,0.5]}))}}",
    );
    let n = manager.stage(n_archive.archive_bytes().to_vec()).unwrap();
    let enable = |selection: &PackageSelection| {
        manager.apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
    };
    let root = |owner: &PackageSelection, service: &str| {
        let lease = runtime.extension_registry().lease(&owner.package).unwrap();
        runtime
            .resolve_published_service_method(
                &lease,
                &format!("{}.{service}@1", owner.package).parse().unwrap(),
                &"color".parse().unwrap(),
            )
            .unwrap()
            .unwrap()
    };
    let invoke = |handle: &_, name: &str| {
        runtime
            .invoke_published_service_method(handle, &serde_json::to_vec(name).unwrap())
            .unwrap_or_else(|error| panic!("service call {name} failed: {error:?}"))
    };

    assert_eq!(enable(&b).unwrap_err().code, DiagnosticCode::DependencyMissing);
    enable(&n).unwrap();
    let n_lease = runtime.extension_registry().lease(&n.package).unwrap();
    let counter = runtime
        .resolve_published_decision(&n_lease, &"studio.counter.echo@1".parse().unwrap())
        .unwrap()
        .unwrap();
    let count = || {
        runtime
            .invoke_published_decision(&counter, ChoiceRequest::Selected(None), MIX)
            .unwrap()
            .output
    };
    assert_eq!(count(), json!({"rgb":[0.125,0.25,0.5]}));
    enable(&c).unwrap();
    assert_eq!(invoke(&root(&c, "relay"), "orange"), json!(11));
    assert_eq!(invoke(&root(&c, "relay"), "availability"), json!(22));
    enable(&a).unwrap();
    let a_lookup = root(&a, "lookup");
    assert_eq!(invoke(&a_lookup, "providers"), json!(1));
    enable(&b).unwrap();
    assert_eq!(invoke(&a_lookup, "providers"), json!(2));
    let b_lease = runtime.extension_registry().lease(&b.package).unwrap();
    let mix = runtime
        .resolve_published_decision(&b_lease, &"studio.palette.mix@1".parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        runtime
            .invoke_published_decision(
                &mix,
                ChoiceRequest::Keyed(&"studio.blender:blend".parse().unwrap()),
                MIX
            )
            .unwrap()
            .output,
        json!({"rgb":[0.5,0.25,0.5]})
    );
    let b_relay = root(&b, "relay");
    assert_eq!(invoke(&b_relay, "orange"), json!(16744448));
    assert_eq!(invoke(&root(&c, "relay"), "orange"), json!(16744448));
    assert_eq!(invoke(&root(&c, "relay"), "availability"), json!(21));
    assert_eq!(invoke(&b_relay, "recursive"), json!(777));
    assert_eq!(invoke(&b_relay, "count"), json!(3));

    let pending = runtime
        .start_published_service_method(&b_relay, br#""orange""#)
        .unwrap();
    manager
        .apply(ExtensionChange::Disable {
            package: a.package.clone(),
        })
        .unwrap();
    assert_eq!(pending.wait().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert!(runtime.extension_registry().lease(&b.package).is_none());
    assert_eq!(invoke(&root(&c, "relay"), "orange"), json!(11));
    assert_eq!(invoke(&root(&c, "relay"), "availability"), json!(22));
    enable(&a).unwrap();
    assert_eq!(
        runtime
            .invoke_published_service_method(&b_relay, br#""orange""#)
            .unwrap_err()
            .code,
        DiagnosticCode::StaleGeneration
    );

    let before = runtime.extension_registry();
    publisher.version = "1.0.1".parse().unwrap();
    let broken = stage(publisher, PUBLISHER_JS);
    assert_eq!(enable(&broken).unwrap_err().code, DiagnosticCode::InvalidPackage);
    assert!(Arc::ptr_eq(&before, &runtime.extension_registry()));
    assert_eq!(invoke(&root(&b, "relay"), "orange"), json!(16744448));

    let c_after_restore = root(&c, "relay");
    assert_eq!(invoke(&c_after_restore, "availability"), json!(21));
    let failure = runtime
        .invoke_published_service_method(&root(&a, "lookup"), br#""fault""#)
        .unwrap_err();
    assert_eq!(failure.code, DiagnosticCode::GuestFault);
    assert_eq!(invoke(&c_after_restore, "availability"), json!(22));
    assert_eq!(invoke(&c_after_restore, "orange"), json!(11));
    assert_eq!(count(), json!({"rgb":[0.25,0.25,0.5]}));
    assert_eq!(
        runtime.extension_registry().lease(&n.package).unwrap().identity(),
        n_lease.identity()
    );
}

#[test]
fn service_depth_allows_eight_nested_calls_and_rejects_the_ninth() {
    let directory = tempfile::tempdir().unwrap();
    let open_store = || PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
    let store = open_store();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<PublisherApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(open_store()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let fixture = include_str!("fixtures/published_palette/service.json");
    let service_id = |owner: &str| format!("{owner}.lookup@1");
    let names: Vec<_> = (0..10).map(|index| format!("studio.depth{index}")).collect();
    for (index, owner) in names.iter().enumerate().rev() {
        let next = names.get(index + 1);
        let mut manifest: PackageManifest = serde_json::from_str(fixture).unwrap();
        manifest.id = owner.parse().unwrap();
        let service = &mut manifest.publishes_services[0];
        service.owner = manifest.id.clone();
        service.key = service_id(owner).parse().unwrap();
        service.methods[0].budget.timeout_ms = 1_000;
        manifest.permissions =
            vec![serde_json::from_value(json!({"kind":"service", "scope":"palette-read", "required":true})).unwrap()];
        manifest.uses_services = std::iter::once(owner)
            .chain(next)
            .map(|publisher| {
                serde_json::from_value(json!({
                    "owner": publisher, "key": service_id(publisher), "methods": ["color"]
                }))
                .unwrap()
            })
            .collect();
        manifest.dependencies = next
            .into_iter()
            .map(|publisher| serde_json::from_value(json!({"id":publisher,"range":"^1"})).unwrap())
            .collect();
        let next = serde_json::to_string(&next.map(|owner| service_id(owner))).unwrap();
        let source = format!(
            "const next = {next};{}",
            include_str!("fixtures/published_palette/service_chain.js")
        );
        let archive = artifact(manifest, source.as_bytes());
        let selection = manager.stage(archive.archive_bytes().to_vec()).unwrap();
        store
            .set_grant(
                &archive,
                &PermissionScope::from(&archive.manifest().permissions[0]),
                true,
            )
            .unwrap();
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
    }
    let invoke = |owner: &str| {
        let lease = runtime.extension_registry().lease(&owner.parse().unwrap()).unwrap();
        let handle = runtime
            .resolve_published_service_method(&lease, &service_id(owner).parse().unwrap(), &"color".parse().unwrap())
            .unwrap()
            .unwrap();
        runtime
            .invoke_published_service_method(&handle, br#""orange""#)
            .unwrap()
    };
    assert_eq!(invoke(&names[1]), json!(9));
    assert_eq!(invoke(&names[0]), json!(7));
}

#[test]
fn published_decisions_run_without_a_host_parser_and_follow_exact_owner_lifetimes() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        create_new_project_engine::<PublisherApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let manager = runtime.extensions();
    let b = stage(&runtime, serde_json::from_str(CONSUMER).unwrap(), CONSUMER_JS);
    let c = stage(&runtime, independently_published("studio.optional", true), PUBLISHER_JS);
    let a = stage(&runtime, serde_json::from_str(PUBLISHER).unwrap(), PUBLISHER_JS);
    let independent = stage(
        &runtime,
        independently_published("studio.counter", false),
        b"let calls = 0; export default {activate(ctx){ctx.features.bind('original',()=>({rgb:[++calls/8,0.25,0.5]}))}}",
    );
    let enable = |selection: &PackageSelection| {
        manager.apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
    };
    assert_eq!(enable(&b).err().unwrap().code, DiagnosticCode::DependencyMissing);
    enable(&c).unwrap();
    enable(&independent).unwrap();
    let key = "studio.palette.mix@1".parse().unwrap();
    let registry = runtime.extension_registry();
    let c_lease = registry.lease(&c.package).unwrap();
    assert!(runtime.resolve_published_decision(&c_lease, &key).unwrap().is_none());
    let independent_lease = registry.lease(&independent.package).unwrap();
    assert_eq!(
        runtime
            .resolve_published_decision(&independent_lease, &key)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied,
    );
    let counter = runtime
        .resolve_published_decision(&independent_lease, &"studio.counter.echo@1".parse().unwrap())
        .unwrap()
        .unwrap();
    let count = || {
        runtime
            .invoke_published_decision(&counter, ChoiceRequest::Selected(None), MIX)
            .unwrap()
            .output
    };
    assert_eq!(count(), json!({"rgb":[0.125,0.25,0.5]}));

    enable(&a).unwrap();
    let a_lease = runtime.extension_registry().lease(&a.package).unwrap();
    let a_handle = runtime.resolve_published_decision(&a_lease, &key).unwrap().unwrap();
    let default = runtime
        .invoke_published_decision(&a_handle, ChoiceRequest::Selected(None), MIX)
        .unwrap();
    assert_eq!(default.status, ChoiceStatus::Default);
    assert_eq!(default.output, json!({"rgb":[0.25,0.25,0.75]}));
    enable(&b).unwrap();
    let catalog = runtime.inspect_published_decision(&a_handle).unwrap();
    assert_eq!(catalog.descriptor.key, key);
    assert_eq!(
        catalog.candidates.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["studio.blender:blend", "studio.palette:original"],
    );
    assert!(
        runtime.extension_registry().plan().unwrap().active[&a.package]
            .bindings
            .is_empty()
    );
    let blend = "studio.blender:blend".parse().unwrap();
    let blended = runtime
        .invoke_published_decision(&a_handle, ChoiceRequest::Keyed(&blend), MIX)
        .unwrap();
    assert_eq!(blended.output, json!({"rgb":[0.5,0.25,0.5]}));
    let b_lease = runtime.extension_registry().lease(&b.package).unwrap();
    let consumer_handle = runtime.resolve_published_decision(&b_lease, &key).unwrap().unwrap();
    assert_eq!(
        runtime
            .invoke_published_decision(&consumer_handle, ChoiceRequest::Keyed(&blend), MIX)
            .unwrap()
            .output,
        blended.output,
    );
    assert_eq!(
        runtime
            .invoke_published_decision(
                &a_handle,
                ChoiceRequest::Keyed(&blend),
                br#"{"a":[0,0,0],"b":[1,1,1],"mix":0}"#
            )
            .err()
            .unwrap()
            .code,
        DiagnosticCode::InvalidPayload,
    );
    assert_eq!(
        runtime
            .invoke_published_decision(
                &a_handle,
                ChoiceRequest::Keyed(&blend),
                br#"{"a":[0,0,0],"b":[1,1,1],"mix":2}"#
            )
            .err()
            .unwrap()
            .code,
        DiagnosticCode::InvalidPayload,
    );
    let registry = runtime.extension_registry();
    assert!(
        registry
            .description()
            .contracts
            .iter()
            .all(|feature| feature.descriptor.key != key)
    );
    let c_lease = registry.lease(&c.package).unwrap();
    assert!(runtime.resolve_published_decision(&c_lease, &key).unwrap().is_some());

    manager
        .apply(ExtensionChange::Disable {
            package: a.package.clone(),
        })
        .unwrap();
    let registry = runtime.extension_registry();
    assert!(registry.plan().unwrap().blocked.contains(&b.package));
    assert!(registry.lease(&b.package).is_none());
    let c_lease = registry.lease(&c.package).unwrap();
    assert!(runtime.resolve_published_decision(&c_lease, &key).unwrap().is_none());
    let echo = runtime
        .resolve_published_decision(&c_lease, &"studio.optional.echo@1".parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        runtime
            .invoke_published_decision(&echo, ChoiceRequest::Selected(None), MIX)
            .unwrap()
            .output,
        default.output
    );
    assert_eq!(
        runtime.inspect_published_decision(&a_handle).err().unwrap().code,
        DiagnosticCode::StaleGeneration
    );

    enable(&a).unwrap();
    let restored = runtime.extension_registry();
    assert!(restored.lease(&b.package).is_some());
    let handle = runtime
        .resolve_published_decision(&restored.lease(&a.package).unwrap(), &key)
        .unwrap()
        .unwrap();
    let mut broken: PackageManifest = serde_json::from_str(PUBLISHER).unwrap();
    broken.version = "1.0.1".parse().unwrap();
    let broken = stage(&runtime, broken, b"export default {activate(){}}");
    assert_eq!(enable(&broken).err().unwrap().code, DiagnosticCode::InvalidPackage);
    assert!(Arc::ptr_eq(&restored, &runtime.extension_registry()));
    assert_eq!(
        runtime
            .invoke_published_decision(&handle, ChoiceRequest::Keyed(&blend), MIX)
            .unwrap()
            .output,
        blended.output
    );
    assert_eq!(
        runtime.inspect_published_decision(&a_handle).err().unwrap().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(count(), json!({"rgb":[0.25,0.25,0.5]}));
    assert_eq!(
        runtime
            .extension_registry()
            .lease(&independent.package)
            .unwrap()
            .identity(),
        independent_lease.identity()
    );

    drop(manager);
    drop(runtime);
    let restarted = ProductionRuntime::with_extension_store(
        create_new_project_engine::<PublisherApp>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let registry = restarted.extension_registry();
    let handle = restarted
        .resolve_published_decision(&registry.lease(&c.package).unwrap(), &key)
        .unwrap()
        .unwrap();
    assert_eq!(
        restarted
            .invoke_published_decision(&handle, ChoiceRequest::Keyed(&blend), MIX)
            .unwrap()
            .output,
        blended.output,
    );
}
