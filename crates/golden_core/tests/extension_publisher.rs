use std::sync::Arc;

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, ChoiceRequest, ChoiceStatus, DiagnosticCode, ExtensionChange, PackageArtifact, PackageManifest,
        PackageSelection, PackageStore,
    },
    ui_sync::UiProjectFileSpec,
};
use serde_json::json;

golden_core::define_node_enum!(
    pub enum PublisherApp {}
);
impl ProjectLifecycle for PublisherApp {}

const PUBLISHER: &str = include_str!("fixtures/published_palette/publisher.json");
const PUBLISHER_JS: &[u8] = include_bytes!("fixtures/published_palette/publisher.js");
const CONSUMER: &str = include_str!("fixtures/published_palette/consumer.json");
const CONSUMER_JS: &[u8] = include_bytes!("fixtures/published_palette/consumer.js");
const MIX: &[u8] = br#"{"a":[0.25,0.25,0.75],"b":[0.75,0.25,0.25],"mix":0.5}"#;

fn stage(runtime: &ProductionRuntime<PublisherApp>, manifest: PackageManifest, source: &[u8]) -> PackageSelection {
    let artifact = PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), source.to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    runtime.extensions().stage(artifact.archive_bytes().to_vec()).unwrap()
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
