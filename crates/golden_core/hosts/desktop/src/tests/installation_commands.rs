use super::*;
use golden_engine::{
    engine::Engine,
    extensions::{ArchiveLimits, PackageApproval, PackageStore},
    node::Folder,
    ui_sync::UiProjectFileSpec,
};
use serde_json::json;

golden_engine::define_node_enum!(
    enum TestNode {}
);
impl ProjectLifecycle for TestNode {}

#[tokio::test]
async fn local_commands_leave_a_working_installation_intact_until_consent() {
    tokio::task::spawn_blocking(|| {
        let dir = tempfile::tempdir().unwrap();
        let store = || PackageStore::open(dir.path(), ArchiveLimits::default()).unwrap();
        let runtime = ProductionRuntime::<TestNode>::with_extension_store(
            Engine::new(Folder::new("root").into()), UiProjectFileSpec::default(), Some(store())
        ).unwrap();
        let desktop = LocalExtensionManager::new(runtime.clone(), None, None);
        let send = |task| (desktop.0)(task, Arc::new(|event| assert_eq!(event.requests, 0)));
        assert!(matches!(send(Task::Manage(Request::OfficialCatalog)).unwrap(), Reply::OfficialCatalog {configured:false,..}));
        let file = dir.path().join("chosen.golden-extension");
        let archive = |version:&str| {
            let artifact = PackageArtifact::pack(
                serde_json::from_value(json!({"format":"golden.package/1", "sdkAbi":1, "id":"example.local", "name":"Test", "version":version})).unwrap(),
                Default::default(), ArchiveLimits::default()
            ).unwrap();
            std::fs::write(&file,artifact.archive_bytes()).unwrap();
            artifact
        };
        let request = || {
            let Reply::Plan {review} = send(Task::Install(file.clone(),true)).unwrap() else {panic!()};
            let Reply::Plan {review: same} = send(Task::Manage(Request::ReviewPlan {plan:review.plan})).unwrap() else {panic!()};
            assert_eq!(same,review);
            let approval = PackageApproval {selection: review.items[0].selection.clone(),grants: Default::default(),reenable:false};
            (review.plan,Task::Manage(Request::CommitPlan{plan:review.plan,approvals:vec![approval],native:vec![]}))
        };
        let initial = archive("1.0.0");
        let (_,commit) = request();
        assert!(store().profile().unwrap().installed.is_empty());
        let Reply::Status {status,..} = send(commit).unwrap() else {panic!()};
        let baseline = store().profile().unwrap();
        let id = &initial.manifest().id;
        assert_eq!(baseline.enabled[id],initial.digest());
        archive("2.0.0");
        let (plan,stale) = request();
        assert_eq!(store().profile().unwrap(),baseline);
        assert!(matches!(send(Task::Manage(Request::CancelPlan{plan})).unwrap(),Reply::Cancelled));
        assert!(send(stale).is_err());
        assert_eq!(store().profile().unwrap(),baseline);
        assert_eq!(runtime.extensions().status().epoch,status.epoch);
        assert_eq!(runtime.extensions().status().active[id].selection.digest,initial.digest());
    }).await.unwrap();
}
