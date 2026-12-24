use std::{
    fs,
    path::Path,
    sync::{Mutex, mpsc},
    time::Duration,
};

use super::*;
use crate::extensions::{
    ArchiveLimits, DiagnosticCode, PackageArtifact, PackageManifest, PackageSelection, PackageStore, PermissionScope,
    PublishedServiceMethod,
};
use serde_json::json;

mod ai;
mod churn;
mod installation;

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

const WAIT: Duration = Duration::from_secs(5);

struct ServiceProfile {
    directory: tempfile::TempDir,
    store: PackageStore,
    runtime: ProductionRuntime<ExtensionPublicationNode>,
}

impl ServiceProfile {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = PackageStore::open(directory.path(), ArchiveLimits::default()).unwrap();
        let runtime = Self::open(directory.path());
        Self {
            directory,
            store,
            runtime,
        }
    }

    fn open(path: &Path) -> ProductionRuntime<ExtensionPublicationNode> {
        let mut root = crate::node::Folder::new("root");
        root.allow_authored_items();
        ProductionRuntime::with_extension_store(
            Engine::new(root.into()),
            UiProjectFileSpec::default(),
            Some(PackageStore::open(path, ArchiveLimits::default()).unwrap()),
        )
        .unwrap()
    }

    fn install(
        &self,
        owner: &str,
        version: &str,
        lookup: Option<bool>,
    ) -> (PackageArtifact, PackageSelection, PermissionScope) {
        let (manifest, source) = Self::service_package(owner, version, lookup);
        let approval = PermissionScope::from(&manifest.permissions[0]);
        let artifact = PackageArtifact::pack(
            manifest,
            [("behavior.js".parse().unwrap(), source.to_vec())].into(),
            ArchiveLimits::default(),
        )
        .unwrap();
        let selection = self
            .runtime
            .extensions()
            .stage(artifact.archive_bytes().to_vec())
            .unwrap();
        self.store.set_grant(&artifact, &approval, true).unwrap();
        (artifact, selection, approval)
    }

    fn service_package(owner: &str, version: &str, lookup: Option<bool>) -> (PackageManifest, &'static [u8]) {
        let handler = if lookup.is_some() { "relay" } else { "color" };
        let mut manifest: PackageManifest = serde_json::from_value(json!({
            "format":"golden.package/1", "sdkAbi":1, "id":owner, "version":version, "name":owner,
            "permissions":[{"kind":"service","scope":"palette-read","required":true}],
            "usesServices":[{
                "owner":owner, "key":format!("{owner}.lookup@1"), "methods":["color"]
            }],
            "publishesServices":[{
                "owner":owner, "key":format!("{owner}.lookup@1"), "minor":0, "effect":"readOnly", "cancellation":"cancel",
                "methods":[{
                    "id":"color", "handler":handler, "scope":"palette-read",
                    "input":{"root":{"kind":"string","maxBytes":32}}, "output":{"root":{"kind":"integer","min":0,"max":100}},
                    "budget":{"maxInputBytes":40,"maxOutputBytes":16,"timeoutMs":2000}
                }]
            }],
            "behavior":"behavior.js"
        })).unwrap();
        let source: &[u8] =
            if let Some(optional) = lookup {
                manifest.dependencies.push(
                    serde_json::from_value(json!({
                        "id":"studio.palette", "range":"^1", "optional":optional
                    }))
                    .unwrap(),
                );
                manifest.uses_services.push(serde_json::from_value(json!({
                "owner":"studio.palette", "key":"studio.palette.lookup@1", "optional":optional, "methods":["color"]
            })).unwrap());
                br#"export default {activate(ctx){ctx.services.bind('relay', async (name,{services})=>{
                const lookup = services.resolve('studio.palette.lookup@1','color');
                return lookup === null ? 11 : await lookup(name);
            })}}"#
            } else {
                br#"export default {activate(ctx){ctx.services.bind('color',()=>42)}}"#
            };
        (manifest, source)
    }

    fn enable(&self, selection: &PackageSelection) {
        self.runtime
            .extensions()
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap();
    }

    fn service(&self, selection: &PackageSelection) -> PublishedServiceMethod {
        let lease = self.runtime.extension_registry().lease(&selection.package).unwrap();
        self.runtime
            .resolve_published_service_method(
                &lease,
                &format!("{}.lookup@1", selection.package).parse().unwrap(),
                &"color".parse().unwrap(),
            )
            .unwrap()
            .unwrap()
    }

    fn hold_next_provider_reply(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, waiting) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let barrier = Mutex::new(Some((entered, gate)));
        self.runtime
            .inner
            .extension_manager
            .set_guest_reply_hook(Arc::new(move |handler| {
                if handler == "color" {
                    let gate = barrier.lock().unwrap().take();
                    if let Some((entered, gate)) = gate {
                        let _ = entered.send(());
                        let _ = gate.recv_timeout(WAIT);
                    }
                }
            }));
        (waiting, release)
    }
}

#[test]
fn live_grant_revocation_fences_a_nested_reply_and_rebinds_optional_consumers() {
    let profile = ServiceProfile::new();
    let (archive, publisher, approval) = profile.install("studio.palette", "1.0.0", None);
    let (_, consumer, _) = profile.install("studio.relay", "1.0.0", Some(false));
    let (_, optional, _) = profile.install("studio.optional", "1.0.0", Some(true));
    let (healthy_archive, healthy, healthy_approval) = profile.install("studio.healthy", "1.0.0", None);
    for selection in [&publisher, &consumer, &optional, &healthy] {
        profile.enable(selection);
    }
    let manager = profile.runtime.extensions();
    let base = profile.runtime.extension_registry();
    let required = profile.service(&consumer);
    let optional_before = profile.service(&optional);
    let unaffected = base.lease(&healthy.package).unwrap();
    assert_eq!(
        profile
            .runtime
            .invoke_published_service_method(&optional_before, br#""orange""#)
            .unwrap(),
        json!(42)
    );

    let (entered, release) = profile.hold_next_provider_reply();
    let awaiting = profile
        .runtime
        .start_published_service_method(&required, br#""orange""#)
        .unwrap();
    entered.recv_timeout(WAIT).unwrap();
    let revoked = manager.revoke_grant(&publisher, &approval).unwrap();
    assert!(!profile.store.grants().unwrap().allows(&archive, &approval));
    assert!(
        profile
            .store
            .grants()
            .unwrap()
            .allows(&healthy_archive, &healthy_approval)
    );
    assert_eq!(awaiting.wait().unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(
        profile
            .runtime
            .invoke_published_service_method(&optional_before, br#""orange""#)
            .unwrap_err()
            .code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(
        profile
            .runtime
            .invoke_published_service_method(&profile.service(&optional), br#""orange""#)
            .unwrap(),
        json!(11)
    );
    assert_eq!(revoked.active[&healthy.package], *unaffected.identity());
    assert_eq!(revoked.desired_enabled[&publisher.package], publisher.digest);
    assert_eq!(revoked.confirmed_enabled[&consumer.package], consumer.digest);
    assert!(!revoked.active.contains_key(&publisher.package));
    assert!(!revoked.active.contains_key(&consumer.package));
    assert!(revoked.retiring.iter().any(|entry| entry.selection == publisher));
    assert!(
        revoked
            .diagnostics
            .iter()
            .any(|entry| entry.code == DiagnosticCode::PermissionDenied)
    );
    let worker = &base.guests[&publisher.package];
    assert!(!worker.is_retired());
    release.send(()).unwrap();
    assert!(worker.wait_for_retirement(WAIT));
    assert!(
        manager
            .status()
            .retiring
            .iter()
            .all(|entry| entry.selection != publisher)
    );

    let restarted = ServiceProfile::open(profile.directory.path());
    let status = restarted.extensions().status();
    assert_eq!(status.confirmed_enabled, revoked.confirmed_enabled);
    assert!(!status.active.contains_key(&publisher.package));
    assert!(!status.active.contains_key(&consumer.package));
    assert!(status.active.contains_key(&optional.package));
}

#[test]
fn approval_storage_failure_leaves_the_live_revision_fenced_until_durable_retry() {
    let profile = ServiceProfile::new();
    let (archive, publisher, approval) = profile.install("studio.palette", "1.0.0", None);
    profile.enable(&publisher);
    let manager = profile.runtime.extensions();
    let stale = manager
        .prepare(ExtensionChange::Enable {
            selection: publisher.clone(),
        })
        .unwrap();
    let profile_path = profile.directory.path().join("profile.json");
    let backup = profile.directory.path().join("backup.json");
    fs::rename(&profile_path, &backup).unwrap();
    fs::create_dir(&profile_path).unwrap();
    assert!(manager.revoke_grant(&publisher, &approval).is_err());
    assert!(!manager.status().active.contains_key(&publisher.package));

    fs::remove_dir(&profile_path).unwrap();
    fs::rename(&backup, &profile_path).unwrap();
    assert!(profile.store.grants().unwrap().allows(&archive, &approval));
    assert_eq!(
        manager.commit(stale).err().unwrap().code,
        DiagnosticCode::PermissionDenied
    );
    assert_eq!(
        manager
            .apply(ExtensionChange::Enable {
                selection: publisher.clone()
            })
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied
    );
    manager.revoke_grant(&publisher, &approval).unwrap();
    assert!(!profile.store.grants().unwrap().allows(&archive, &approval));
    assert!(
        !ServiceProfile::open(profile.directory.path())
            .extensions()
            .status()
            .active
            .contains_key(&publisher.package)
    );
}

#[test]
fn revocation_keeps_a_pending_selection_confirmable_without_restoring_authority() {
    let profile = ServiceProfile::new();
    let (_, first, _) = profile.install("studio.palette", "1.0.0", None);
    let (archive, second, approval) = profile.install("studio.palette", "1.1.0", None);
    profile.enable(&first);
    let manager = profile.runtime.extensions();
    let active_profile = profile.directory.path().join("profile.json");
    let backup = profile.directory.path().join("backup.json");
    profile.runtime.set_read_model_publication_hook(Some(Arc::new({
        let active_profile = active_profile.clone();
        let backup = backup.clone();
        move || {
            fs::rename(&active_profile, &backup).unwrap();
            fs::create_dir(&active_profile).unwrap();
        }
    })));
    assert!(
        manager
            .apply(ExtensionChange::Update {
                selection: second.clone()
            })
            .is_err()
    );
    profile.runtime.set_read_model_publication_hook(None);
    assert!(manager.status().active_but_unsaved);
    fs::remove_dir(&active_profile).unwrap();
    fs::rename(&backup, &active_profile).unwrap();

    let pending = manager.revoke_grant(&second, &approval).unwrap();
    assert!(pending.active_but_unsaved);
    assert_eq!(pending.desired_enabled[&second.package], second.digest);
    assert_eq!(pending.confirmed_enabled[&first.package], first.digest);
    assert!(!pending.active.contains_key(&second.package));
    let confirmed = manager.retry_confirmation().unwrap();
    assert_eq!(confirmed.confirmed_enabled[&second.package], second.digest);
    assert!(!confirmed.active_but_unsaved);
    assert!(!confirmed.active.contains_key(&second.package));
    assert!(!profile.store.grants().unwrap().allows(&archive, &approval));
}

#[test]
fn a_saturated_guest_retires_off_actor_and_releases_capacity_after_exit() {
    let profile = ServiceProfile::new();
    let (_, first, _) = profile.install("studio.palette", "1.0.0", None);
    let (_, second, _) = profile.install("studio.palette", "1.1.0", None);
    let (_, third, _) = profile.install("studio.palette", "1.2.0", None);
    profile.enable(&first);
    let manager = profile.runtime.extensions();
    let old = profile.runtime.extension_registry();
    let handle = profile.service(&first);
    let invoke = || profile.runtime.start_published_service_method(&handle, br#""orange""#);
    let (entered, release) = profile.hold_next_provider_reply();
    let first_call = invoke().unwrap();
    entered.recv_timeout(WAIT).unwrap();
    let queued: Vec<_> = (0..63).map(|_| invoke().unwrap()).collect();
    assert_eq!(invoke().err().unwrap().code, DiagnosticCode::Busy);
    let update = |selection: &PackageSelection| {
        manager.apply(ExtensionChange::Update {
            selection: selection.clone(),
        })
    };
    let switched = update(&second).unwrap();
    assert_eq!(switched.active[&second.package].selection, second);
    assert!(switched.retiring.iter().any(|entry| entry.selection == first));
    assert_eq!(update(&third).unwrap_err().code, DiagnosticCode::Deferred);
    assert_eq!(
        profile
            .runtime
            .capture_app(|engine| engine.extension_registry().unwrap().epoch())
            .unwrap(),
        switched.epoch
    );
    for pending in std::iter::once(first_call).chain(queued) {
        assert_eq!(pending.wait().unwrap_err().code, DiagnosticCode::StaleGeneration);
    }
    let worker = &old.guests[&first.package];
    assert!(!worker.is_retired());
    release.send(()).unwrap();
    assert!(worker.wait_for_retirement(WAIT));
    assert_eq!(update(&third).unwrap().active[&third.package].selection, third);
}
