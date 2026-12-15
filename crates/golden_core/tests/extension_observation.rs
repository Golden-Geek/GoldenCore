#[path = "fixtures/extension_level.rs"]
#[allow(dead_code)]
mod level;

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::{
        ApplicationError, ExtensionObservationScope, ExtensionObservationSource, ExtensionObservationTarget,
        ProductionRuntime, ProjectReplacement,
    },
    edit::Edit,
    engine::Engine,
    extensions::{
        ArchiveLimits, ContractResult, DiagnosticCode, ExecutionClass, ExtensionBuilder, ExtensionChange, LocalId,
        PackageArtifact, PackageManifest, PackageStore, PermissionKind, PermissionNeed, PermissionScope,
    },
    node::{DeclId, Node, NodeId, NodeUuid},
    parameter::{ParamValue, ParameterEventBehaviour},
    ui_sync::{UiEditIntent, UiProjectFileSpec},
};
use level::Level;

golden_core::define_node_enum!(
    pub enum WatchNode {
        Level,
    }
);

impl ProjectLifecycle for WatchNode {
    fn application_id() -> &'static str {
        "fixture"
    }

    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        level::register_level_decision(builder, ExecutionClass::Rust, false, false)
    }

    fn extension_observation_scope(scope: &LocalId) -> Option<ExtensionObservationScope> {
        (scope.as_str() == "levels").then(|| ExtensionObservationScope {
            feature: level::key(),
            target_type: ExtensionObservationTarget::Native("level".into()),
            fields: [DeclId("value".into())].into(),
        })
    }

    fn apply_app_operation(
        engine: &mut Engine<Self>,
        namespace: &str,
        operation: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if namespace != "fixture" {
            return Err("unsupported operation".into());
        }
        if operation == "reject_removal" {
            let node = serde_json::from_value(payload).map_err(|error| error.to_string())?;
            engine.edits.push(Edit::RemoveNode { node });
            engine
                .settle_edit_notifications(16)
                .map_err(|error| error.to_string())?;
            return Err("fixture veto after removal".into());
        }
        if !matches!(operation, "attributed" | "reject") {
            return Err("unsupported operation".into());
        }
        let (source, node, value): (NodeId, NodeId, f64) =
            serde_json::from_value(payload).map_err(|error| error.to_string())?;
        engine.edits.push_from(
            source,
            Edit::SetParam {
                node,
                value: ParamValue::Float(value),
                behaviour: ParameterEventBehaviour::Append,
            },
        );
        if operation == "reject" {
            engine
                .settle_edit_notifications(16)
                .map_err(|error| error.to_string())?;
            return Err("fixture veto after the write".into());
        }
        Ok(serde_json::Value::Null)
    }
}

fn set_level(runtime: &ProductionRuntime<WatchNode>, node: NodeId, value: f64) {
    assert!(
        runtime
            .apply_ui_transaction(
                UiEditIntent::SetParam {
                    node,
                    value: ParamValue::Float(value),
                    behaviour: ParameterEventBehaviour::Append,
                },
                None,
            )
            .unwrap()
            .acknowledgement
            .success
    );
}

fn error_code(error: ApplicationError) -> DiagnosticCode {
    match error {
        ApplicationError::Extension(error) => error.code,
        other => panic!("expected an extension diagnostic, got {other}"),
    }
}

fn attributed_write(
    runtime: &ProductionRuntime<WatchNode>,
    operation: &str,
    source: NodeId,
    node: NodeId,
    value: f64,
) -> bool {
    runtime
        .apply_ui_transaction(
            UiEditIntent::InvokeAppOperation {
                namespace: "fixture".into(),
                operation: operation.into(),
                payload: serde_json::json!([source, node, value]),
            },
            None,
        )
        .unwrap()
        .acknowledgement
        .success
}

#[test]
fn committed_observations_are_scoped_ordered_and_bound_to_the_actual_attachment() {
    let profile = tempfile::tempdir().unwrap();
    let store = PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap();
    let mut engine = create_new_project_engine::<WatchNode>().unwrap();
    engine.add_node(Level::new().into(), Some(engine.root));
    engine.add_node(Level::new().into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let levels: Vec<(NodeId, NodeUuid, NodeId)> = engine
        .nodes
        .iter()
        .filter_map(|(id, node)| match node {
            WatchNode::Level(level) => Some((id, node.node_data().meta.uuid, level.value_id())),
            _ => None,
        })
        .collect();
    let (a, a_uuid, a_value) = levels[0];
    let (b, b_uuid, b_value) = levels[1];
    engine.set_ui_event_log_capacity(8);
    let runtime = ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let scope: LocalId = "levels".parse().unwrap();
    let mut manifest: PackageManifest = serde_json::from_str(include_str!(
        "../../golden_extensions/tests/fixtures/level-package/manifest.json"
    ))
    .unwrap();
    manifest.permissions = [PermissionKind::ProjectRead, PermissionKind::ProjectObserve]
        .into_iter()
        .map(|kind| PermissionNeed {
            kind,
            scope: scope.clone(),
            required: false,
        })
        .collect();
    let archive = PackageArtifact::pack(
        manifest,
        [(
            "behavior.js".parse().unwrap(),
            include_bytes!("../../golden_extensions/tests/fixtures/level-package/behavior.js").to_vec(),
        )]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let manager = runtime.extensions();
    let selection = manager.stage(archive.archive_bytes().to_vec()).unwrap();
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let lease = runtime.extension_registry().lease(&selection.package).unwrap();
    let field = DeclId("value".into());
    let denied = runtime.open_extension_observation(&lease, scope.clone(), a_uuid, vec![field.clone()]);
    assert_eq!(error_code(denied.err().unwrap()), DiagnosticCode::PermissionDenied);
    for kind in [PermissionKind::ProjectRead, PermissionKind::ProjectObserve] {
        store
            .set_grant(
                &archive,
                &PermissionScope {
                    kind,
                    scope: scope.clone(),
                },
                true,
            )
            .unwrap();
    }
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    let lease = runtime.extension_registry().lease(&selection.package).unwrap();
    let forgery = runtime.open_extension_observation(&lease, scope.clone(), a_uuid, vec![DeclId("private".into())]);
    assert_eq!(error_code(forgery.err().unwrap()), DiagnosticCode::PermissionDenied);
    let (mut watch_a, snapshot) = runtime
        .open_extension_observation(&lease, scope.clone(), a_uuid, vec![field.clone()])
        .unwrap();
    let (mut watch_b, _) = runtime
        .open_extension_observation(&lease, scope.clone(), b_uuid, vec![field.clone()])
        .unwrap();
    assert_eq!(snapshot.values[&field], ParamValue::Float(3.0));

    assert!(attributed_write(&runtime, "attributed", a, a_value, 4.0));
    set_level(&runtime, b_value, 7.0);
    assert!(attributed_write(&runtime, "attributed", b, a_value, 5.0));
    assert!(!attributed_write(&runtime, "reject", a, a_value, 6.0));
    let a_changes = runtime.poll_extension_observation(&mut watch_a).unwrap().changes;
    let b_changes = runtime.poll_extension_observation(&mut watch_b).unwrap().changes;
    assert_eq!(a_changes.len(), 2);
    assert_eq!(b_changes.len(), 1);
    assert_eq!(a_changes[0].new_value, ParamValue::Float(4.0));
    assert_eq!(a_changes[0].source, ExtensionObservationSource::Target);
    assert_eq!(a_changes[1].old_value, ParamValue::Float(4.0));
    assert_eq!(a_changes[1].new_value, ParamValue::Float(5.0));
    assert_eq!(a_changes[1].source, ExtensionObservationSource::OtherNode);
    assert_eq!(b_changes[0].new_value, ParamValue::Float(7.0));
    assert_eq!(b_changes[0].source, ExtensionObservationSource::Unattributed);
    assert!(
        runtime
            .poll_extension_observation(&mut watch_a)
            .unwrap()
            .changes
            .is_empty()
    );

    let removed = runtime
        .apply_ui_transaction(
            UiEditIntent::InvokeAppOperation {
                namespace: "fixture".into(),
                operation: "reject_removal".into(),
                payload: serde_json::json!(a),
            },
            None,
        )
        .unwrap();
    assert!(!removed.acknowledgement.success);
    assert!(
        runtime
            .poll_extension_observation(&mut watch_a)
            .unwrap()
            .changes
            .is_empty()
    );
    assert_eq!(
        runtime.resnapshot_extension_observation(&mut watch_a).unwrap().values[&field],
        ParamValue::Float(5.0),
    );

    for index in 0..24 {
        set_level(&runtime, b_value, (index % 2 + 7) as f64);
    }
    let gap = runtime.poll_extension_observation(&mut watch_b).err().unwrap();
    assert_eq!(error_code(gap), DiagnosticCode::RevisionConflict);
    let recovered = runtime.resnapshot_extension_observation(&mut watch_b).unwrap();
    assert_eq!(recovered.values[&field], ParamValue::Float(8.0));
    set_level(&runtime, b_value, 9.0);
    let later = runtime.poll_extension_observation(&mut watch_b).unwrap().changes;
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].new_value, ParamValue::Float(9.0));

    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::RemoveNode { node: a }, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    let old = runtime.resnapshot_extension_observation(&mut watch_a).err().unwrap();
    assert_eq!(error_code(old), DiagnosticCode::StaleTarget);
    let (_, restored) = runtime
        .open_extension_observation(&lease, scope, a_uuid, vec![field.clone()])
        .unwrap();
    assert_eq!(restored.values[&field], ParamValue::Float(5.0));
    manager
        .apply(ExtensionChange::Disable {
            package: selection.package,
        })
        .unwrap();
    assert_eq!(
        error_code(runtime.resnapshot_extension_observation(&mut watch_b).err().unwrap()),
        DiagnosticCode::StaleGeneration,
    );
    runtime
        .replace_project(ProjectReplacement {
            engine: create_new_project_engine::<WatchNode>().unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "observation project replacement".into(),
            recover: false,
        })
        .unwrap();
    assert_eq!(
        error_code(runtime.poll_extension_observation(&mut watch_b).err().unwrap()),
        DiagnosticCode::StaleProject,
    );
}
