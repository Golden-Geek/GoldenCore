#[path = "fixtures/extension_level.rs"]
mod level;

use std::{
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::{ProductionRuntime, ProjectReplacement},
    extensions::{
        ChoiceRequest, ChoiceStatus, ContractResult, DiagnosticCode, ExecutionClass, ExtensionBuilder, GrantSet,
        HostDescription, ResolutionInput, describe_host, resolve_extensions,
    },
    parameter::{ParamValue, ParameterEventBehaviour},
    transport::{UiServerConfig, UiServerShutdown, run_with_ui_server_config_and_ready},
    ui_sync::{UiEditIntent, UiEventKind, UiProjectFileSpec},
};
use level::{DOUBLE, FixtureNode, IDENTITY, LevelInput, LevelOutput};
use serde_json::json;

golden_core::define_node_enum!(
    enum Empty {}
);
impl ProjectLifecycle for Empty {}

golden_core::define_node_enum!(
    enum Duplicate {}
);
impl ProjectLifecycle for Duplicate {
    fn application_id() -> &'static str {
        "fixture"
    }
    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        level::register(builder, ExecutionClass::Rust, true)
    }
}

golden_core::define_node_enum!(
    enum Unsupported {}
);
impl ProjectLifecycle for Unsupported {
    fn application_id() -> &'static str {
        "fixture"
    }
    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        level::register(builder, ExecutionClass::NativeHelper, false)
    }
}

golden_core::define_node_enum!(
    enum ExportOnly {}
);
impl ProjectLifecycle for ExportOnly {
    fn application_id() -> &'static str {
        "fixture"
    }

    fn create_project_root() -> Self {
        panic!("host export must not create a project")
    }

    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        level::register(builder, ExecutionClass::Rust, false)
    }
}

#[test]
fn malformed_host_registrations_stop_startup() {
    // A native-only contract cannot register a Rust builtin. Hosts without a
    // native process owner reject the execution class before that check.
    let native_error = if describe_host::<Empty>()
        .unwrap()
        .classes
        .contains(&ExecutionClass::NativeHelper)
    {
        DiagnosticCode::InvalidContract
    } else {
        DiagnosticCode::Unsupported
    };
    for (diagnostic, code) in [
        (describe_host::<Duplicate>().unwrap_err(), DiagnosticCode::Conflict),
        (describe_host::<Unsupported>().unwrap_err(), native_error),
    ] {
        assert_eq!(diagnostic.code, code);
        assert_eq!(diagnostic.declaration.as_deref(), Some("fixture.level.transform@1"));
    }
    let duplicate = create_new_project_engine::<Duplicate>().unwrap();
    assert!(ProductionRuntime::new(duplicate, UiProjectFileSpec::default()).is_err());
}

#[test]
fn empty_app_starts_and_offline_export_matches_the_live_fixture_registration() {
    let runtime = ProductionRuntime::new(
        create_new_project_engine::<Empty>().unwrap(),
        UiProjectFileSpec::default(),
    )
    .unwrap();
    assert!(runtime.extension_registry().description().contracts.is_empty());
    let mut expected = [
        ExecutionClass::Rust,
        ExecutionClass::QuickJs,
        #[cfg(feature = "wasm-extensions")]
        ExecutionClass::Wasm,
    ]
    .into_iter()
    .collect::<std::collections::BTreeSet<_>>();
    // Linux and macOS support depends on the available process owner.
    if cfg!(all(windows, target_arch = "x86_64"))
        || (cfg!(any(
            all(target_os = "linux", target_arch = "x86_64"),
            target_os = "macos"
        )) && runtime
            .extension_registry()
            .description()
            .classes
            .contains(&ExecutionClass::NativeHelper))
    {
        expected.insert(ExecutionClass::NativeHelper);
    }
    assert_eq!(runtime.extension_registry().description().classes, expected);

    let bytes = describe_host::<ExportOnly>().unwrap().canonical_bytes().unwrap();
    let runtime = ProductionRuntime::new(
        create_new_project_engine::<FixtureNode>().unwrap(),
        UiProjectFileSpec::default(),
    )
    .unwrap();
    assert_eq!(
        runtime.extension_registry().description().canonical_bytes().unwrap(),
        bytes
    );
    let description: HostDescription = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(description.contracts.len(), 1);
    assert_eq!(description.classes, expected);
    assert_eq!(
        description.archive_limits,
        golden_core::extensions::ArchiveLimits::default()
    );
    assert_eq!(description.platform.as_ref().unwrap().os.as_str(), std::env::consts::OS);
    assert_eq!(description.contracts[0].descriptor.key, level::key());
    assert!(
        description.contracts[0]
            .descriptor
            .output
            .clone()
            .compile()
            .unwrap()
            .validate(&json!({"value":"6"}))
            .is_err()
    );
}

#[test]
fn level_uses_both_rust_proposals_through_the_real_headless_apply_operation() {
    let engine = create_new_project_engine::<FixtureNode>().unwrap();
    let shutdown = UiServerShutdown::default();
    let (send, receive) = mpsc::sync_channel(1);
    let config = UiServerConfig {
        bind_addr: "127.0.0.1:0".into(),
        shutdown: Some(shutdown.clone()),
        ..Default::default()
    };
    struct StopServer(UiServerShutdown);
    impl Drop for StopServer {
        fn drop(&mut self) {
            self.0.request();
        }
    }
    let _stop = StopServer(shutdown.clone());
    let worker = thread::spawn(move || {
        run_with_ui_server_config_and_ready(engine, config, |runtime| {
            send.send(runtime).map_err(std::io::Error::other)
        })
    });
    let runtime = receive.recv_timeout(Duration::from_secs(10)).unwrap();
    let (level, value) = runtime.capture_app(level::level_ids).unwrap();
    let initial_history = runtime.capture_app(|engine| engine.undo_len()).unwrap();
    let registry = runtime.extension_registry();
    let decision = registry.decision::<LevelInput, LevelOutput>(&level::key()).unwrap();
    assert_eq!(
        decision.candidates().map(ToString::to_string).collect::<Vec<_>>(),
        [DOUBLE, IDENTITY]
    );
    assert!(registry.decision::<f64, f64>(&level::key()).is_err());
    let builtins: Vec<_> = registry.builtin_implementations().collect();
    let plan = resolve_extensions(ResolutionInput {
        host: registry.description(),
        installed: &[],
        enabled: &[],
        grants: &GrantSet::default(),
        development: &[],
        builtins: &builtins,
        modifiers: &[],
    })
    .unwrap();
    let missing = "studio.levels:removed".parse().unwrap();
    let projected = plan.choice(&level::key(), ChoiceRequest::Selected(Some(&missing)));
    let native = decision.invoke(Some(&missing), LevelInput { value: 3.0 }).unwrap();
    assert_eq!(native.requested, Some(missing.clone()));
    assert_eq!(native.status, ChoiceStatus::Fallback);
    assert_eq!(projected.effective, Some(native.implementation));
    assert_eq!(native.output.value, 3.0);
    assert_eq!(
        decision
            .invoke_keyed(&missing, LevelInput { value: 3.0 })
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Unavailable
    );
    assert_eq!(
        decision.invoke(None, LevelInput { value: 3.0 }).unwrap().output.value,
        3.0
    );
    assert_eq!(
        decision
            .invoke(None, LevelInput { value: f64::NAN })
            .err()
            .unwrap()
            .code,
        DiagnosticCode::InvalidPayload
    );

    let identity = runtime.apply_ui_transaction(level::apply(level), None).unwrap();
    assert_eq!(
        identity.acknowledgement.result.unwrap().value,
        json!({"value":3.0,"implementation":IDENTITY})
    );
    assert_eq!(identity.acknowledgement.history.undo_len, initial_history);

    let choice = runtime.capture_app(level::choice_id).unwrap();
    let changed = runtime
        .apply_ui_transaction(
            UiEditIntent::SetParam {
                node: choice,
                value: ParamValue::Enum(DOUBLE.into()),
                behaviour: ParameterEventBehaviour::Append,
            },
            None,
        )
        .unwrap();
    assert!(changed.acknowledgement.success);
    assert_eq!(changed.acknowledgement.history.undo_len, initial_history + 1);
    let doubled = runtime.apply_ui_transaction(level::apply(level), None).unwrap();
    assert_eq!(
        doubled.acknowledgement.result.unwrap().value,
        json!({"value":6.0,"implementation":DOUBLE})
    );
    assert_eq!(doubled.acknowledgement.history.undo_len, initial_history + 2);
    assert_eq!(doubled.events.events.iter().filter(|event| matches!(&event.kind, UiEventKind::ParamChanged { param, new_value: ParamValue::Float(6.0), .. } if *param == value)).count(), 1);

    let rejected = runtime.apply_ui_transaction(level::apply(level), None).unwrap();
    assert!(!rejected.acknowledgement.success);
    assert!(
        rejected
            .acknowledgement
            .error_message
            .as_deref()
            .unwrap()
            .contains("value 12 is higher than max 10")
    );
    assert_eq!(rejected.acknowledgement.history.undo_len, initial_history + 2);
    assert!(
        rejected
            .events
            .events
            .iter()
            .all(|event| !matches!(&event.kind, UiEventKind::ParamChanged { param, .. } if *param == value))
    );
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(6.0)
    );

    let undo = runtime.apply_ui_transaction(UiEditIntent::Undo, None).unwrap();
    assert!(undo.acknowledgement.success);
    assert_eq!(
        runtime.capture_app(move |engine| level::value(engine, value)).unwrap(),
        ParamValue::Float(3.0)
    );
    runtime
        .replace_project(ProjectReplacement {
            engine: create_new_project_engine::<FixtureNode>().unwrap(),
            project_file: UiProjectFileSpec::default(),
            reason: "fixture new project".into(),
            recover: false,
        })
        .unwrap();
    let active = runtime.extension_registry();
    assert!(Arc::ptr_eq(&registry, &active));
    assert!(
        runtime
            .capture_app(move |engine| { std::ptr::eq(engine.extension_registry().unwrap(), Arc::as_ref(&active)) })
            .unwrap()
    );
    shutdown.request();
    worker.join().unwrap().unwrap();
}
