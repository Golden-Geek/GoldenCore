use std::fs;

use super::*;
use crate::extensions::{ArchiveLimits, DiagnosticCode, PackageArtifact, PackageStore};

crate::define_node_enum!(
    pub(super) enum ExtensionPublicationNode {}
);
impl ProjectLifecycle for ExtensionPublicationNode {}

#[test]
fn extension_confirmation_failure_preserves_the_live_epoch_and_recovers_the_confirmed_revision() {
    let directory = tempfile::tempdir().unwrap();
    let open = || {
        ProductionRuntime::<ExtensionPublicationNode>::with_extension_store(
            Engine::new(crate::node::Folder::new("root").into()),
            UiProjectFileSpec::default(),
            Some(PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap()),
        )
        .unwrap()
    };
    let runtime = open();
    let manager = runtime.extensions();
    let stage = |version| {
        let artifact = PackageArtifact::pack(serde_json::from_value(serde_json::json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"studio.publication", "version":version, "name":"Publication fixture"
        })).unwrap(), Default::default(), ArchiveLimits::default()).unwrap();
        manager.stage(artifact.archive_bytes().to_vec()).unwrap()
    };
    let a = stage("1.0.0");
    let b = stage("1.1.0");
    let update = ExtensionChange::Update { selection: b.clone() };
    assert_eq!(
        manager.apply(update.clone()).unwrap_err().code,
        DiagnosticCode::Unavailable
    );
    manager.apply(ExtensionChange::Enable { selection: a.clone() }).unwrap();
    let generation = runtime.current_project_generation();
    let history = runtime.read_model().current_snapshot().history.clone();
    let old = runtime.extension_registry().lease(&a.package).unwrap();
    let profile = directory.path().join("profile.json");
    let backup = directory.path().join("interrupted-confirmation.json");

    // The production publication callback runs after registry cutover and before
    // the caller can confirm the journal. Make the atomic replacement fail there.
    runtime.set_read_model_publication_hook(Some(Arc::new({
        let profile = profile.clone();
        let backup = backup.clone();
        move || {
            fs::rename(&profile, &backup).unwrap();
            fs::create_dir(&profile).unwrap();
        }
    })));
    assert_eq!(manager.apply(update).unwrap_err().code, DiagnosticCode::Rejected);
    runtime.set_read_model_publication_hook(None);
    let live = manager.status();
    assert!(live.active_but_unsaved);
    assert_eq!(live.active[&b.package].selection, b);
    assert_eq!(live.desired_enabled[&b.package], b.digest);
    assert_eq!(live.confirmed_enabled[&a.package], a.digest);
    assert_eq!(old.check().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(
        manager
            .apply(ExtensionChange::Disable {
                package: a.package.clone()
            })
            .unwrap_err()
            .code,
        DiagnosticCode::Deferred
    );

    fs::remove_dir(&profile).unwrap();
    fs::rename(&backup, &profile).unwrap();
    let restarted = open();
    assert_eq!(restarted.extensions().status().active[&a.package].selection, a);
    drop(restarted);

    let confirmed = manager.retry_confirmation().unwrap();
    assert_eq!(confirmed.epoch, live.epoch);
    assert_eq!(confirmed.active, live.active);
    assert_eq!(confirmed.confirmed_enabled[&b.package], b.digest);
    assert!(!confirmed.active_but_unsaved);
    assert!(confirmed.candidate.is_none());
    assert_eq!(runtime.current_project_generation(), generation);
    assert_eq!(runtime.read_model().current_snapshot().history, history);
    assert_eq!(open().extensions().status().active[&b.package].selection, b);
}
