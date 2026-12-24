use std::{
    collections::BTreeMap,
    task::{Context, Poll, Waker},
};

use super::*;
use crate::extensions::{
    ContentDigest, ContractResult, GitRepository, InstallCatalog, InstallInput, InstallOffer, InstallPlanReview,
    InstallTarget, PackageApproval, PackageId, PackageProfile, PackageProvenance, PackageVersion, solve_install,
};

const REPO: &str = "https://packages.example.test/team/relay";

mod removal;

struct Graph {
    leaf: PackageArtifact,
    relay: PackageArtifact,
    publisher: PackageArtifact,
    registration: PackageProvenance,
}

fn service(id: &str, relay: bool, bad: bool) -> PackageArtifact {
    let (manifest, source) = ServiceProfile::service_package(id, "1.0.0", relay.then_some(false));
    let bytes = if bad {
        br#"export default {activate(){throw new Error('preparation failed')}}"#.as_slice()
    } else {
        source
    };
    PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), bytes.to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

impl Graph {
    fn new(bad: bool) -> Self {
        let leaf = PackageArtifact::pack(
            serde_json::from_value(json!({
                "format":"golden.package/1","sdkAbi":1,"id":"studio.leaf","name":"Leaf","version":"1.0.0",
                "dependencies":[{"id":"studio.relay","range":"^1","source":{"kind":"git","url":REPO}}]
            }))
            .unwrap(),
            Default::default(),
            ArchiveLimits::default(),
        )
        .unwrap();
        Self {
            leaf,
            relay: service("studio.relay", true, bad),
            publisher: service("studio.palette", false, false),
            registration: PackageProvenance::Official {
                publisher: "Studio".into(),
                repository: "https://packages.example.test/team/palette".parse().unwrap(),
                index: ContentDigest::hash(b"verified index"),
            },
        }
    }

    fn review(&mut self, profile: &ServiceProfile) -> InstallPlanReview {
        let manager = profile.runtime.extensions();
        let (epoch, snapshot) = manager.installation_snapshot().unwrap();
        let registry = profile.runtime.extension_registry();
        let builtins: Vec<_> = registry.builtin_implementations().collect();
        let leaf = self.leaf.clone();
        let solution = {
            let input = InstallInput {
                host: registry.description(),
                builtins: &builtins,
                profile: snapshot.profile(),
                installed: snapshot.artifacts(),
                target: &InstallTarget::LocalFile {},
                local: Some(&leaf),
                optional: &Default::default(),
                limits: Default::default(),
            };
            let mut future = std::pin::pin!(solve_install(input, self));
            let Poll::Ready(result) = future.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
                panic!("in-memory catalog suspended")
            };
            result.unwrap()
        };
        manager.plan_installation(epoch, snapshot, solution).unwrap()
    }

    fn verify(&self, profile: &ServiceProfile) {
        let durable = profile.store.profile().unwrap();
        let status = profile.runtime.extensions().status();
        assert_eq!(durable.enabled, status.confirmed_enabled);
        assert_eq!(durable.installed, status.installed);
        assert_eq!(durable.installation_lock.packages.len(), 3);
        assert_eq!(durable.repositories[&self.relay.manifest().id], REPO);
        assert_eq!(
            durable.installation_lock.source_pins[&self.relay.manifest().id].as_str(),
            REPO
        );
        for artifact in [&self.publisher, &self.relay, &self.leaf] {
            let id = &artifact.manifest().id;
            let locked = &durable.installation_lock.packages[id];
            assert_eq!(locked.version, artifact.manifest().version);
            assert_eq!(locked.digest, artifact.digest());
            assert_eq!(locked.root.is_some(), id == &self.leaf.manifest().id);
            assert_eq!(locked.dependencies, artifact.manifest().dependencies);
            assert_eq!(
                profile.store.confirmed(id).unwrap().unwrap().digest(),
                artifact.digest()
            );
            assert_eq!(status.active[id].selection.digest, artifact.digest());
            for need in &artifact.manifest().permissions {
                assert!(durable.grants.allows(artifact, &PermissionScope::from(need)));
            }
        }
        let method = profile.service(&PackageSelection::from(&self.relay));
        assert_eq!(
            profile
                .runtime
                .invoke_published_service_method(&method, br#""orange""#)
                .unwrap(),
            json!(42)
        );
    }
}

impl InstallCatalog for Graph {
    type Entry = PackageArtifact;
    fn official(&self, id: &PackageId) -> Option<&PackageProvenance> {
        (id == &self.publisher.manifest().id).then_some(&self.registration)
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
        let artifact = if id == &self.publisher.manifest().id {
            &self.publisher
        } else {
            assert_eq!(id, &self.relay.manifest().id);
            &self.relay
        };
        Ok(vec![InstallOffer {
            version: artifact.manifest().version.clone(),
            prerelease: false,
            digest: Some(artifact.digest()),
            entry: artifact.clone(),
        }])
    }
    async fn inspect(&mut self, _: &PackageId, entry: PackageArtifact) -> ContractResult<PackageArtifact> {
        Ok(entry)
    }
}

fn approvals(review: &InstallPlanReview) -> Vec<PackageApproval> {
    review
        .items
        .iter()
        .map(|item| PackageApproval {
            selection: item.selection.clone(),
            reenable: item.manually_disabled,
            grants: item
                .permissions
                .iter()
                .filter(|need| need.required)
                .map(PermissionScope::from)
                .collect(),
        })
        .collect()
}

#[test]
fn graph_is_private_until_one_cutover_and_restarts_with_exact_routes_and_grants() {
    let mut profile = ServiceProfile::new();
    let manager = profile.runtime.extensions();
    let before = manager.status();
    let mut graph = Graph::new(false);
    let review = graph.review(&profile);
    assert_eq!(
        review
            .items
            .iter()
            .map(|row| row.selection.package.to_string())
            .collect::<Vec<_>>(),
        ["studio.palette", "studio.relay", "studio.leaf"]
    );
    assert_eq!(
        review.items[0].required_by[&graph.relay.manifest().id].to_string(),
        "^1"
    );
    assert_eq!(manager.review_installation(review.plan).unwrap(), review);
    let prepared = manager
        .prepare_installation(review.plan, &approvals(&review), &[])
        .unwrap();
    assert_eq!(profile.store.profile().unwrap(), PackageProfile::default());
    assert!(manager.status().active.is_empty());
    assert!(manager.status().installed.is_empty());
    assert_eq!(
        fs::read_dir(profile.directory.path().join("content")).unwrap().count(),
        0
    );
    let observations = Arc::new(Mutex::new(Vec::new()));
    profile.runtime.set_read_model_publication_hook(Some(Arc::new({
        let observations = observations.clone();
        let runtime = profile.runtime.clone();
        move || {
            let status = runtime.extensions().status();
            observations
                .lock()
                .unwrap()
                .push((status.epoch, status.active.len(), status.installed.len()));
        }
    })));
    let committed = manager.commit(prepared).unwrap();
    profile.runtime.set_read_model_publication_hook(None);
    assert_eq!(committed.epoch.get(), before.epoch.get() + 1);
    assert_eq!(*observations.lock().unwrap(), [(committed.epoch, 3, 3)]);
    assert!(manager.review_installation(review.plan).is_err());
    graph.verify(&profile);
    drop(manager);
    profile.runtime = ServiceProfile::open(profile.directory.path());
    graph.verify(&profile);
}

#[test]
fn failed_worker_preparation_and_cancellation_leave_the_previous_registry_and_profile_alone() {
    let profile = ServiceProfile::new();
    let (_, healthy, _) = profile.install("studio.healthy", "1.0.0", None);
    profile.enable(&healthy);
    let manager = profile.runtime.extensions();
    let before = manager.status();
    let disk = profile.store.profile().unwrap();
    let registry = profile.runtime.extension_registry();
    let review = Graph::new(true).review(&profile);
    let issue = manager
        .prepare_installation(review.plan, &approvals(&review), &[])
        .err()
        .unwrap();
    assert_eq!(issue.package.as_ref().unwrap().as_str(), "studio.relay", "{issue}");
    let review = Graph::new(false).review(&profile);
    let candidate = manager
        .prepare_installation(review.plan, &approvals(&review), &[])
        .unwrap();
    manager.cancel_installation(review.plan).unwrap();
    assert_eq!(
        manager.commit(candidate).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(profile.store.profile().unwrap(), disk);
    assert_eq!(before.active, manager.status().active);
    assert!(Arc::ptr_eq(&registry, &profile.runtime.extension_registry()));
    assert_eq!(
        fs::read_dir(profile.directory.path().join("content")).unwrap().count(),
        1
    );
}

#[test]
fn approval_scope_reenable_and_changed_profile_are_checked_before_publication() {
    let profile = ServiceProfile::new();
    let manager = profile.runtime.extensions();
    let mut graph = Graph::new(false);
    manager.stage(graph.publisher.archive_bytes().to_vec()).unwrap();
    let review = graph.review(&profile);
    assert!(review.items[0].manually_disabled);
    let mut decisions = approvals(&review);
    decisions[0].reenable = false;
    assert_eq!(
        manager
            .prepare_installation(review.plan, &decisions, &[])
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    let mut decisions = approvals(&review);
    decisions[1].grants.clear();
    assert_eq!(
        manager
            .prepare_installation(review.plan, &decisions, &[])
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    let mut decisions = approvals(&review);
    decisions[1].selection.digest = graph.leaf.digest();
    assert_eq!(
        manager
            .prepare_installation(review.plan, &decisions, &[])
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    let candidate = manager
        .prepare_installation(review.plan, &approvals(&review), &[])
        .unwrap();
    let other = service("studio.unrelated", false, false);
    manager.stage(other.archive_bytes().to_vec()).unwrap();
    assert_eq!(
        manager.commit(candidate).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(
        manager.review_installation(review.plan).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(profile.store.profile().unwrap().enabled, BTreeMap::new());
    assert!(manager.status().active.is_empty());
    assert!(!profile.store.grants().unwrap().allows(
        &graph.publisher,
        &PermissionScope::from(&graph.publisher.manifest().permissions[0])
    ));
}

fn interrupt_confirmation(profile: &ServiceProfile, graph: &mut Graph) -> InstallPlanReview {
    let manager = profile.runtime.extensions();
    let review = graph.review(profile);
    let prepared = manager
        .prepare_installation(review.plan, &approvals(&review), &[])
        .unwrap();
    let path = profile.directory.path().join("profile.json");
    let backup = profile.directory.path().join("pending.json");
    profile.runtime.set_read_model_publication_hook(Some(Arc::new({
        let path = path.clone();
        let backup = backup.clone();
        move || {
            fs::rename(&path, &backup).unwrap();
            fs::create_dir(&path).unwrap();
        }
    })));
    let failure = manager.commit(prepared).unwrap_err();
    profile.runtime.set_read_model_publication_hook(None);
    assert_eq!(failure.code, DiagnosticCode::Rejected);
    assert!(failure.details.recovery.unwrap().contains("active but unsaved"));
    fs::remove_dir(&path).unwrap();
    fs::rename(&backup, &path).unwrap();
    review
}

#[test]
fn interrupted_confirmation_exposes_one_live_graph_and_retries_only_the_complete_journal() {
    let profile = ServiceProfile::new();
    let manager = profile.runtime.extensions();
    let mut graph = Graph::new(false);
    interrupt_confirmation(&profile, &mut graph);
    let live = manager.status();
    assert!(live.active_but_unsaved);
    assert_eq!(live.active.len(), 3);
    assert_eq!(live.installed.len(), 3);
    assert!(live.confirmed_enabled.is_empty());
    assert_eq!(
        manager
            .installed_artifact(&PackageSelection::from(&graph.relay))
            .unwrap()
            .digest(),
        graph.relay.digest()
    );
    assert_eq!(
        manager.stage(graph.leaf.archive_bytes().to_vec()).unwrap_err().code,
        DiagnosticCode::Deferred
    );
    assert_eq!(
        manager.installation_snapshot().err().unwrap().code,
        DiagnosticCode::Deferred
    );
    assert_eq!(profile.store.profile().unwrap(), PackageProfile::default());
    let restarted = ServiceProfile::open(profile.directory.path());
    assert!(restarted.extensions().status().active.is_empty());
    assert!(restarted.extensions().status().installed.is_empty());
    drop(restarted);

    let path = profile.directory.path().join("profile.json");
    let original = fs::read(&path).unwrap();
    let mut modified: serde_json::Value = serde_json::from_slice(&original).unwrap();
    modified["pending"]["installation"]["grants"] = json!([]);
    fs::write(&path, serde_json::to_vec(&modified).unwrap()).unwrap();
    assert_eq!(
        manager.retry_confirmation().unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert!(manager.status().active_but_unsaved);
    fs::write(&path, original).unwrap();
    let confirmed = manager.retry_confirmation().unwrap();
    assert_eq!(confirmed.active, live.active);
    assert_eq!(confirmed.epoch, live.epoch);
    assert!(!confirmed.active_but_unsaved);
    graph.verify(&profile);
    assert_eq!(
        ServiceProfile::open(profile.directory.path())
            .extensions()
            .status()
            .active
            .len(),
        3
    );
}

#[test]
fn revocation_during_failed_graph_confirmation_never_restores_the_pending_scope() {
    let profile = ServiceProfile::new();
    let manager = profile.runtime.extensions();
    let mut graph = Graph::new(false);
    interrupt_confirmation(&profile, &mut graph);
    let selected = PackageSelection::from(&graph.publisher);
    let scope = PermissionScope::from(&graph.publisher.manifest().permissions[0]);
    let revoked = manager.revoke_grant(&selected, &scope).unwrap();
    assert!(revoked.active_but_unsaved);
    assert!(!revoked.active.contains_key(&selected.package));
    let confirmed = manager.retry_confirmation().unwrap();
    assert!(!confirmed.active_but_unsaved);
    assert!(!profile.store.grants().unwrap().allows(&graph.publisher, &scope));
    assert_eq!(confirmed.confirmed_enabled.len(), 3);
    assert!(
        !ServiceProfile::open(profile.directory.path())
            .extensions()
            .status()
            .active
            .contains_key(&selected.package)
    );
}
