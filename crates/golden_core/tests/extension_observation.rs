#[path = "fixtures/extension_level.rs"]
#[allow(dead_code)]
mod level;

use std::collections::HashSet;
use std::{sync::mpsc, thread, time::Duration};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::{
        ApplicationError, ExtensionCommandCancellation, ExtensionDecisionCommand, ExtensionDecisionReceipt,
        ExtensionObservation, ExtensionObservationCause, ExtensionObservationScope, ExtensionObservationSource,
        ExtensionObservationTarget, ExtensionParameterWrite, ProductionRuntime, ProjectReplacement, UiClientLease,
    },
    edit::Edit,
    engine::Engine,
    extensions::{
        ArchiveLimits, ContractResult, DiagnosticCode, ExecutionClass, ExtensionBuilder, ExtensionChange, LocalId,
        PackageArtifact, PackageManifest, PackageSelection, PackageStore, PermissionKind, PermissionNeed,
        PermissionScope, QualifiedId,
    },
    node::{DeclId, Node, NodeId, NodeUuid},
    parameter::{ParamValue, ParameterEventBehaviour},
    ui_sync::{UiEditIntent, UiProjectFileSpec},
};
use level::{Level, LevelInput, LevelOutput};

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

    fn extension_gesture_scope(scope: &LocalId) -> Option<golden_core::application::ExtensionProjectScope> {
        Self::extension_observation_scope(scope)
    }

    fn extension_reaction_fields(scope: &LocalId) -> HashSet<DeclId> {
        if scope.as_str() == "levels" {
            [DeclId("value".into())].into()
        } else {
            HashSet::new()
        }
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

fn stage_reactor(
    runtime: &ProductionRuntime<WatchNode>,
    store: &PackageStore,
    package: &str,
    may_write: bool,
) -> PackageSelection {
    let grants = [
        PermissionKind::ProjectRead,
        PermissionKind::ProjectObserve,
        PermissionKind::ProjectWrite,
        PermissionKind::Command,
        PermissionKind::AutonomousBehavior,
    ]
    .into_iter()
    .filter(|kind| may_write || matches!(kind, PermissionKind::ProjectRead | PermissionKind::ProjectObserve));
    stage_scoped_package(runtime, store, package, grants)
}

fn stage_scoped_package(
    runtime: &ProductionRuntime<WatchNode>,
    store: &PackageStore,
    package: &str,
    grants: impl IntoIterator<Item = PermissionKind>,
) -> PackageSelection {
    let mut manifest: PackageManifest = serde_json::from_str(include_str!(
        "../../golden_extensions/tests/fixtures/level-package/manifest.json"
    ))
    .unwrap();
    manifest.id = package.parse().unwrap();
    manifest.permissions = grants
        .into_iter()
        .map(|kind| PermissionNeed {
            kind,
            scope: "levels".parse().unwrap(),
            required: false,
        })
        .collect();
    let grants = manifest.permissions.clone();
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
    for grant in &grants {
        store.set_grant(&archive, &PermissionScope::from(grant), true).unwrap();
    }
    manager
        .apply(ExtensionChange::Enable {
            selection: selection.clone(),
        })
        .unwrap();
    selection
}

fn react(
    runtime: &ProductionRuntime<WatchNode>,
    cause: &ExtensionObservationCause,
    target: NodeUuid,
    provider: &str,
    batch_size: usize,
) -> Result<ExtensionDecisionReceipt<LevelOutput>, ApplicationError> {
    runtime.apply_observed_extension_decision(
        cause,
        reaction_command(target),
        observe_level(provider),
        move |engine, node, output: &LevelOutput| {
            let Some(WatchNode::Level(level)) = engine.nodes.get(node) else {
                return Err("expected a Level".into());
            };
            let target = engine.nodes.get(level.value_id()).unwrap().node_data().meta.uuid;
            Ok((0..batch_size)
                .map(|index| ExtensionParameterWrite {
                    target,
                    value: ParamValue::Float(if index % 2 == 0 {
                        output.value
                    } else {
                        output.value - 1.0
                    }),
                })
                .collect())
        },
    )
}

fn reaction_command(target: NodeUuid) -> ExtensionDecisionCommand {
    ExtensionDecisionCommand {
        label: "React to Level".into(),
        key: level::key(),
        target,
        cancellation: Default::default(),
    }
}

fn observe_level(
    provider: &str,
) -> impl Fn(&Engine<WatchNode>, NodeId) -> Result<(Option<QualifiedId>, LevelInput), String> + Send + 'static {
    let provider: QualifiedId = provider.parse().unwrap();
    move |engine, node| {
        let Some(WatchNode::Level(level)) = engine.nodes.get(node) else {
            return Err("expected a Level".into());
        };
        let ParamValue::Float(value) = level::value(engine, level.value_id()) else {
            return Err("expected a Float".into());
        };
        Ok((Some(provider.clone()), LevelInput { value }))
    }
}

fn reactor_fixture(profile: &std::path::Path) -> (ProductionRuntime<WatchNode>, PackageStore, NodeUuid, NodeId) {
    let store = PackageStore::open(profile, ArchiveLimits::default()).unwrap();
    let mut engine = create_new_project_engine::<WatchNode>().unwrap();
    engine.add_node(Level::new().into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let (target, value) = engine
        .nodes
        .iter()
        .find_map(|(_, node)| match node {
            WatchNode::Level(level) => Some((node.node_data().meta.uuid, level.value_id())),
            _ => None,
        })
        .unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile, ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    (runtime, store, target, value)
}

fn watch_level(
    runtime: &ProductionRuntime<WatchNode>,
    package: &PackageSelection,
    target: NodeUuid,
) -> ExtensionObservation {
    let lease = runtime.extension_registry().lease(&package.package).unwrap();
    runtime
        .open_extension_observation(&lease, "levels".parse().unwrap(), target, vec![DeclId("value".into())])
        .unwrap()
        .0
}

#[test]
fn observed_actions_drop_own_echo_bound_feedback_and_start_a_new_cause_on_undo() {
    let profile = tempfile::tempdir().unwrap();
    let (runtime, store, target, value) = reactor_fixture(profile.path());
    let a = stage_reactor(&runtime, &store, "studio.alpha", true);
    let b = stage_reactor(&runtime, &store, "studio.beta", true);
    let passive = stage_reactor(&runtime, &store, "studio.passive", false);
    let watch = |package: &PackageSelection| watch_level(&runtime, package, target);
    let mut watch_a = watch(&a);
    let mut watch_b = watch(&b);
    let mut watch_passive = watch(&passive);
    set_level(&runtime, value, 1.0);
    let mut a_events = runtime.poll_extension_observation(&mut watch_a).unwrap().changes;
    let mut passive_events = runtime.poll_extension_observation(&mut watch_passive).unwrap().changes;
    let first = a_events.pop().unwrap();
    assert_eq!(first.cause.root_event(), first.at);
    assert_eq!(first.cause.hops(), 0);
    assert_eq!(
        error_code(
            react(
                &runtime,
                &passive_events.pop().unwrap().cause,
                target,
                "studio.passive:double",
                1
            )
            .err()
            .unwrap()
        ),
        DiagnosticCode::PermissionDenied,
    );
    assert_eq!(
        react(&runtime, &first.cause, target, "studio.alpha:double", 1)
            .unwrap()
            .decision
            .output
            .value,
        2.0
    );
    assert!(
        runtime
            .poll_extension_observation(&mut watch_a)
            .unwrap()
            .changes
            .is_empty()
    );
    let mut b_events = runtime.poll_extension_observation(&mut watch_b).unwrap().changes;
    assert_eq!(b_events.len(), 2);
    assert_eq!(b_events[0].cause.root_event(), first.at);
    let after_a = b_events.pop().unwrap();
    assert_eq!(after_a.cause.root_event(), first.at);
    assert_eq!(after_a.cause.hops(), 1);
    assert_eq!(
        react(&runtime, &after_a.cause, target, "studio.beta:double", 1)
            .unwrap()
            .decision
            .output
            .value,
        4.0
    );
    assert!(
        runtime
            .poll_extension_observation(&mut watch_b)
            .unwrap()
            .changes
            .is_empty()
    );
    let mut a_events = runtime.poll_extension_observation(&mut watch_a).unwrap().changes;
    assert_eq!(a_events.len(), 1);
    let after_b = a_events.pop().unwrap();
    assert_eq!(after_b.cause.root_event(), first.at);
    assert_eq!(after_b.cause.hops(), 2);
    let cursor = runtime.read_model().current_cursor();
    let cycle = react(&runtime, &after_b.cause, target, "studio.alpha:double", 1)
        .err()
        .unwrap();
    assert_eq!(error_code(cycle), DiagnosticCode::Cycle);
    assert_eq!(runtime.read_model().current_cursor(), cursor);

    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    let mut a_events = runtime.poll_extension_observation(&mut watch_a).unwrap().changes;
    let undo = a_events.pop().unwrap();
    assert_ne!(undo.cause.root_event(), first.at);
    assert_eq!(undo.cause.hops(), 0);
    assert_eq!(undo.new_value, ParamValue::Float(2.0));

    // Both branches draw from the same root. The failing suffix must restore the
    // first write from B, including its observations.
    react(&runtime, &undo.cause, target, "studio.alpha:double", 63).unwrap();
    let mut b_events = runtime.poll_extension_observation(&mut watch_b).unwrap().changes;
    let budget = b_events.pop().unwrap();
    assert_eq!(budget.cause.root_event(), undo.at);
    let cursor = runtime.read_model().current_cursor();
    let exhausted = react(&runtime, &budget.cause, target, "studio.beta:double", 2)
        .err()
        .unwrap();
    assert_eq!(error_code(exhausted), DiagnosticCode::Rejected);
    assert_eq!(runtime.read_model().current_cursor(), cursor);
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(4.0),
    );

    set_level(&runtime, value, 3.0);
    let root_a = runtime
        .poll_extension_observation(&mut watch_a)
        .unwrap()
        .changes
        .pop()
        .unwrap();
    let root_b = runtime
        .poll_extension_observation(&mut watch_b)
        .unwrap()
        .changes
        .pop()
        .unwrap();
    let cursor = runtime.read_model().current_cursor();
    let cancellation = ExtensionCommandCancellation::default();
    let mut command = reaction_command(target);
    command.cancellation = cancellation.clone();
    let (ready, reached_commit) = mpsc::sync_channel(1);
    let (finish, cancelled) = mpsc::sync_channel(1);
    let pending = {
        let runtime = runtime.clone();
        thread::spawn(move || {
            runtime.apply_observed_extension_decision(
                &root_a.cause,
                command,
                observe_level("studio.alpha:double"),
                move |engine, _, output: &LevelOutput| {
                    ready.send(()).map_err(|error| error.to_string())?;
                    cancelled
                        .recv_timeout(Duration::from_secs(10))
                        .map_err(|error| error.to_string())?;
                    let target = engine.nodes.get(value).unwrap().node_data().meta.uuid;
                    Ok(vec![ExtensionParameterWrite {
                        target,
                        value: ParamValue::Float(output.value),
                    }])
                },
            )
        })
    };
    reached_commit.recv_timeout(Duration::from_secs(10)).unwrap();
    cancellation.cancel();
    finish.send(()).unwrap();
    assert_eq!(
        error_code(pending.join().unwrap().err().unwrap()),
        DiagnosticCode::Cancelled
    );
    assert_eq!(runtime.read_model().current_cursor(), cursor);

    let denied = runtime.apply_observed_extension_decision(
        &root_b.cause,
        reaction_command(target),
        observe_level("studio.beta:double"),
        move |_, _, output: &LevelOutput| {
            Ok(vec![ExtensionParameterWrite {
                target,
                value: ParamValue::Float(output.value),
            }])
        },
    );
    assert_eq!(error_code(denied.err().unwrap()), DiagnosticCode::PermissionDenied);
    assert_eq!(runtime.read_model().current_cursor(), cursor);
}

#[test]
fn different_packages_share_the_same_eight_hop_limit() {
    let profile = tempfile::tempdir().unwrap();
    let (runtime, store, target, value) = reactor_fixture(profile.path());
    let mut routes = (0..9)
        .map(|index| {
            let package = stage_reactor(&runtime, &store, &format!("studio.hop{index}"), true);
            (
                format!("{}:double", package.package),
                watch_level(&runtime, &package, target),
            )
        })
        .collect::<Vec<_>>();
    set_level(&runtime, value, 1.0);
    let mut root = None;
    for (index, (provider, watch)) in routes.iter_mut().enumerate() {
        let observed = runtime
            .poll_extension_observation(watch)
            .unwrap()
            .changes
            .pop()
            .unwrap();
        assert_eq!(observed.cause.root_event(), *root.get_or_insert(observed.at));
        assert_eq!(observed.cause.hops(), index);
        let before = runtime.read_model().current_cursor();
        let outcome = runtime.apply_observed_extension_decision(
            &observed.cause,
            reaction_command(target),
            observe_level(provider),
            move |engine, _, output: &LevelOutput| {
                let target = engine.nodes.get(value).unwrap().node_data().meta.uuid;
                Ok(vec![ExtensionParameterWrite {
                    target,
                    value: ParamValue::Float(output.value / 2.0 + 1.0),
                }])
            },
        );
        if index < 8 {
            outcome.unwrap();
        } else {
            let Some(ApplicationError::Extension(error)) = outcome.err() else {
                panic!("expected the ninth reaction to exceed the limit");
            };
            assert_eq!(error.code, DiagnosticCode::Rejected);
            assert!(error.message.contains("hop limit"));
            assert_eq!(error.details.dependency_chain.len(), 9);
            assert_eq!(runtime.read_model().current_cursor(), before);
        }
    }
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(9.0),
    );
}

#[test]
fn scoped_gestures_keep_only_the_accepted_prefix_on_disconnect_and_retirement() {
    let profile = tempfile::tempdir().unwrap();
    let (runtime, store, target, value) = reactor_fixture(profile.path());
    let field_uuid = runtime
        .capture_app(move |engine| engine.nodes.get(value).unwrap().node_data().meta.uuid)
        .unwrap();
    let editor = stage_scoped_package(
        &runtime,
        &store,
        "studio.editor",
        [PermissionKind::Command, PermissionKind::ProjectWrite],
    );
    let passive = stage_reactor(&runtime, &store, "studio.passive", false);
    let registry = runtime.extension_registry();
    let owner = registry.lease(&editor.package).unwrap();
    let reader = registry.lease(&passive.package).unwrap();
    let panel = UiClientLease::new(Some("level-panel"));
    let begin = |owner: &_, panel: &_| {
        runtime.begin_extension_gesture(
            owner,
            panel,
            "levels".parse().unwrap(),
            target,
            vec![DeclId("value".into())],
            "Adjust Level".into(),
        )
    };
    let write = |v| ExtensionParameterWrite {
        target: field_uuid,
        value: ParamValue::Float(v),
    };
    assert_eq!(
        error_code(begin(&reader, &panel).err().unwrap()),
        DiagnosticCode::PermissionDenied
    );
    let initial_history = runtime.history_state().unwrap();
    let (old, opened) = begin(&owner, &panel).unwrap();
    assert!(opened.acknowledgement.history.active_edit_session);
    assert!(runtime.history_state().unwrap().active_edit_session);
    assert!(
        runtime
            .update_extension_gesture(&old, vec![write(4.0)])
            .unwrap()
            .acknowledgement
            .success
    );
    let cursor = runtime.read_model().current_cursor();
    let oversized = runtime.update_extension_gesture(
        &old,
        vec![ExtensionParameterWrite {
            target: field_uuid,
            value: ParamValue::Bytes(vec![0; 256 * 1024]),
        }],
    );
    assert_eq!(error_code(oversized.err().unwrap()), DiagnosticCode::InvalidPayload);
    let bad_suffix = runtime.update_extension_gesture(&old, vec![write(5.0), write(12.0)]);
    assert_eq!(error_code(bad_suffix.err().unwrap()), DiagnosticCode::Rejected);
    assert_eq!(runtime.read_model().current_cursor(), cursor);
    let forged = ExtensionParameterWrite {
        target,
        value: ParamValue::Float(5.0),
    };
    assert_eq!(
        error_code(runtime.update_extension_gesture(&old, vec![forged]).err().unwrap()),
        DiagnosticCode::PermissionDenied
    );
    let competing = runtime
        .apply_ui_transaction(
            UiEditIntent::SetParam {
                node: value,
                value: ParamValue::Float(8.0),
                behaviour: ParameterEventBehaviour::Append,
            },
            Some("level-panel"),
        )
        .unwrap();
    assert!(!competing.acknowledgement.success);
    assert_eq!(runtime.read_model().current_cursor(), cursor);

    panel.close();
    assert_eq!(
        error_code(runtime.update_extension_gesture(&old, vec![write(6.0)]).err().unwrap()),
        DiagnosticCode::Cancelled
    );
    let ended = runtime.history_state().unwrap();
    assert!(!ended.active_edit_session);
    assert_eq!(ended.undo_len, initial_history.undo_len + 1);
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(4.0)
    );

    let replacement = UiClientLease::new(Some("level-panel"));
    let (next, _) = begin(&owner, &replacement).unwrap();
    assert!(runtime.end_extension_gesture(&old).is_err());
    runtime.cancel_ui_edit_session("level-panel").unwrap();
    assert!(runtime.history_state().unwrap().active_edit_session);
    assert!(
        runtime
            .update_extension_gesture(&next, vec![write(7.0)])
            .unwrap()
            .acknowledgement
            .success
    );
    assert!(
        runtime
            .update_extension_gesture(&next, vec![write(6.0)])
            .unwrap()
            .acknowledgement
            .success
    );

    runtime
        .extensions()
        .apply(ExtensionChange::Disable {
            package: editor.package.clone(),
        })
        .unwrap();
    assert!(!runtime.read_model().current_snapshot().history.active_edit_session);
    assert_eq!(runtime.history_state().unwrap().undo_len, initial_history.undo_len + 2);
    assert!(runtime.update_extension_gesture(&next, vec![write(9.0)]).is_err());
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(6.0)
    );
    for expected in [4.0, 3.0] {
        assert!(
            runtime
                .apply_ui_transaction(UiEditIntent::Undo, None)
                .unwrap()
                .acknowledgement
                .success
        );
        assert_eq!(
            runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
            ParamValue::Float(expected)
        );
    }

    runtime
        .extensions()
        .apply(ExtensionChange::Enable {
            selection: editor.clone(),
        })
        .unwrap();
    let owner = runtime.extension_registry().lease(&editor.package).unwrap();
    let (done, _) = begin(&owner, &replacement).unwrap();
    runtime.update_extension_gesture(&done, vec![write(5.0)]).unwrap();
    let final_receipt = runtime.end_extension_gesture(&done).unwrap();
    assert_eq!(
        final_receipt.acknowledgement.history.undo_len,
        initial_history.undo_len + 1
    );
    assert!(!final_receipt.acknowledgement.history.active_edit_session);
    let (unstarted, _) = begin(&owner, &replacement).unwrap();
    drop(unstarted);
    runtime.run_tick(Duration::from_millis(1)).unwrap();
    let history = &runtime.read_model().current_snapshot().history;
    assert!(!history.active_edit_session);
    assert_eq!(history.undo_len, initial_history.undo_len + 1);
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
