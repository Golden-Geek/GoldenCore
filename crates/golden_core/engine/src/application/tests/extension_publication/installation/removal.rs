use super::*;
use crate::extensions::InstallAction;

fn publish(profile: &ServiceProfile, review: &InstallPlanReview) {
    let manager = profile.runtime.extensions();
    let prepared = manager
        .prepare_installation(review.plan, &approvals(review), &[])
        .unwrap();
    manager.commit(prepared).unwrap();
}

fn second_root() -> PackageArtifact {
    PackageArtifact::pack(
        serde_json::from_value(json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"studio.other", "name":"Other", "version":"1.0.0",
            "dependencies":[{"id":"studio.palette","range":"^1"}]
        }))
        .unwrap(),
        Default::default(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

#[test]
fn shared_provider_survives_reviewed_cleanup_and_restart_even_for_a_disabled_root() {
    for disabled in [false, true] {
        let mut profile = ServiceProfile::new();
        let manager = profile.runtime.extensions();
        let mut graph = Graph::new(false);
        publish(&profile, &graph.review(&profile));
        let leaf = graph.leaf.manifest().id.clone();
        graph.leaf = second_root();
        let other = graph.leaf.manifest().id.clone();
        let review = graph.review(&profile);
        let relay = &graph.relay.manifest().id;
        let provider = &graph.publisher.manifest().id;
        assert!(
            review
                .items
                .iter()
                .filter(|row| row.selection.package != other)
                .all(|row| row.action == InstallAction::Reuse)
        );
        publish(&profile, &review);
        if disabled {
            publish(&profile, &manager.plan_removal(&other, true, false, false).unwrap());
        }
        let live = manager.status().active[provider].clone();
        let preview = manager.plan_removal(&leaf, false, false, false).unwrap();
        let impact = preview.removal.as_ref().unwrap();
        assert_eq!(impact.changes().collect::<Vec<_>>(), [&leaf]);
        assert_eq!(impact.entries.len(), 2);
        assert!(impact.entries[1].orphan);
        assert_eq!(impact.entries[1].package, *relay);
        let before = profile.store.profile().unwrap();
        let cleanup = manager.plan_removal(&leaf, false, false, true).unwrap();
        assert!(manager.prepare_installation(preview.plan, &[], &[]).is_err());
        let candidate = manager.prepare_installation(cleanup.plan, &[], &[]).unwrap();
        assert_eq!(profile.store.profile().unwrap(), before);
        manager.commit(candidate).unwrap();
        let durable = profile.store.profile().unwrap();
        assert_eq!(durable.installed.len(), 2);
        assert_eq!(durable.installation_lock.packages.len(), 2);
        assert!(durable.installation_lock.packages[&other].root.is_some());
        assert!(durable.installation_lock.packages[provider].root.is_none());
        assert_eq!(durable.enabled.contains_key(&other), !disabled);
        assert!(!durable.repositories.contains_key(relay));
        assert!(!durable.grants.allows(
            &graph.relay,
            &PermissionScope::from(&graph.relay.manifest().permissions[0])
        ));
        assert_eq!(manager.status().active[provider], live);
        drop(manager);
        profile.runtime = ServiceProfile::open(profile.directory.path());
        let restored = profile.runtime.extensions().status();
        assert_eq!(restored.installed, durable.installed);
        assert_eq!(restored.confirmed_enabled, durable.enabled);
        assert_eq!(restored.active.contains_key(&other), !disabled);
        assert_eq!(
            fs::read_dir(profile.directory.path().join("content")).unwrap().count(),
            2
        );
        let method = profile.service(&PackageSelection::from(&graph.publisher));
        assert!(
            profile
                .runtime
                .invoke_published_service_method(&method, br#""orange""#)
                .is_ok()
        );
    }
}

#[test]
fn cascade_is_explicit_consumer_first_cancellable_and_covers_disabled_roots() {
    let profile = ServiceProfile::new();
    let manager = profile.runtime.extensions();
    let mut graph = Graph::new(false);
    publish(&profile, &graph.review(&profile));
    let provider = &graph.publisher.manifest().id;
    let before = profile.store.profile().unwrap();
    for disable_only in [false, true] {
        let blocked = manager.plan_removal(provider, disable_only, false, false).unwrap();
        assert!(blocked.removal.as_ref().unwrap().needs_cascade());
        assert_eq!(
            manager.prepare_installation(blocked.plan, &[], &[]).err().unwrap().code,
            DiagnosticCode::Conflict
        );
        assert_eq!(profile.store.profile().unwrap(), before);
        let reviewed = manager.plan_removal(provider, disable_only, true, false).unwrap();
        let order = reviewed
            .removal
            .as_ref()
            .unwrap()
            .changes()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        assert_eq!(order, ["studio.leaf", "studio.relay", "studio.palette"]);
        let prepared = manager.prepare_installation(reviewed.plan, &[], &[]).unwrap();
        assert_eq!(
            prepared
                .retirement_order()
                .map(|identity| identity.selection.package.to_string())
                .collect::<Vec<_>>(),
            order
        );
        if disable_only {
            manager.commit(prepared).unwrap();
            let disabled = profile.store.profile().unwrap();
            assert!(disabled.enabled.is_empty());
            assert_eq!(disabled.installed, before.installed);
            assert_eq!(disabled.installation_lock, before.installation_lock);
        } else {
            manager.cancel_installation(reviewed.plan).unwrap();
            assert!(manager.commit(prepared).is_err());
            graph.verify(&profile);
        }
    }
    assert!(manager.remove(provider).is_err());
    let review = manager.plan_removal(provider, false, true, false).unwrap();
    assert!(review.removal.as_ref().unwrap().entries.iter().all(|row| !row.enabled));
    publish(&profile, &review);
    let after = profile.store.profile().unwrap();
    assert!(after.installed.is_empty());
    assert!(after.installation_lock.packages.is_empty());
    assert!(after.grants == Default::default());
}

#[test]
fn a_new_project_invalidates_a_removal_even_before_preparation() {
    let profile = ServiceProfile::new();
    let manager = profile.runtime.extensions();
    let mut graph = Graph::new(false);
    publish(&profile, &graph.review(&profile));
    let review = manager
        .plan_removal(&graph.leaf.manifest().id, false, false, true)
        .unwrap();
    profile
        .runtime
        .replace_project(ProjectReplacement {
            engine: Engine::new(crate::node::Folder::new("other").into()),
            project_file: UiProjectFileSpec::default(),
            reason: "new project".into(),
            recover: false,
        })
        .unwrap();
    let prepared = manager.prepare_installation(review.plan, &[], &[]).unwrap();
    assert_eq!(manager.commit(prepared).unwrap_err().code, DiagnosticCode::StaleProject);
    graph.verify(&profile);
}

#[test]
fn a_pinned_transitive_package_is_never_an_orphan() {
    let profile = ServiceProfile::new();
    let mut graph = Graph::new(false);
    publish(&profile, &graph.review(&profile));
    let path = profile.directory.path().join("profile.json");
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["installationLock"]["packages"]["studio.palette"]["pinned"] = json!(true);
    fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let snapshot = profile.store.installation_snapshot().unwrap();
    let cleanup = snapshot
        .review_removal(&graph.leaf.manifest().id, false, false, true, &Default::default())
        .unwrap();
    assert_eq!(
        cleanup.changes().map(ToString::to_string).collect::<Vec<_>>(),
        ["studio.leaf", "studio.relay"]
    );
    let approved = snapshot.approve_removal(&cleanup, &Default::default()).unwrap();
    assert!(approved.profile().installation_lock.packages[&graph.publisher.manifest().id].pinned);
}

#[test]
fn project_references_exclude_the_entire_provider_chain_from_cleanup() {
    let profile = ServiceProfile::new();
    let mut graph = Graph::new(false);
    publish(&profile, &graph.review(&profile));
    let (_, snapshot) = profile.runtime.extensions().installation_snapshot().unwrap();
    let leaf = &graph.leaf.manifest().id;
    let project = [graph.relay.manifest().id.clone()].into();
    let cleanup = snapshot.review_removal(leaf, false, false, true, &project).unwrap();
    assert_eq!(cleanup.changes().collect::<Vec<_>>(), [leaf]);
    let stale = snapshot
        .review_removal(leaf, false, false, true, &Default::default())
        .unwrap();
    assert_eq!(stale.changes().count(), 3);
    assert!(snapshot.approve_removal(&stale, &project).is_err());
}
