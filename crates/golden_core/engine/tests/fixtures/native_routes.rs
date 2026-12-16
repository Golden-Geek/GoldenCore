use std::{fs, time::Duration};

use golden_core::extensions::{
    ArchiveLimits, DiagnosticCode, ExtensionChange, Field, PackageArtifact, PermissionKind, PermissionScope, Schema,
    SchemaDocument, ServiceDescriptor, ServiceExecution,
    native_helper::{
        NativeDelivery, NativeDirection, NativeOutcome, NativeRoute, NativeRouteKey, NativeRouteKind,
        NativeRouteSchemas, NativeSession, native_schema_digest,
    },
};
use serde_json::json;

use super::{TestNode, VARIANT, approve, run_directories, runtime, wait_for};
use golden_core::application::ExtensionManager;

fn route(member: &str, kind: NativeRouteKind, direction: NativeDirection) -> NativeRouteKey {
    NativeRouteKey {
        contract: "test.native-routes.measure@1".parse().unwrap(),
        member: member.parse().unwrap(),
        kind,
        direction,
    }
}

fn descriptor() -> ServiceDescriptor {
    let record = |name: &str, schema: Schema| SchemaDocument {
        root: Schema::Record {
            fields: vec![Field {
                name: name.into(),
                required: true,
                schema,
            }],
        },
        definitions: vec![],
    };
    let reading = record("value", Schema::Integer { min: 0, max: 100 });
    serde_json::from_value(json!({
        "owner":"test.native-routes", "key":"test.native-routes.measure@1", "minor":0,
        "effect":"readOnly", "cancellation":"cancel", "execution":"nativeHelper",
        "methods":[{
            "id":"read", "scope":"read-measurement",
            "input":record("action", Schema::String { max_bytes: 16 }), "output":reading,
            "budget":{"maxInputBytes":64,"maxOutputBytes":64,"timeoutMs":1000}
        }],
        "events":[{"id":"reading","scope":"emit-reading","payload":reading,"maxBytes":64}]
    }))
    .unwrap()
}

pub(super) fn schemas() -> Vec<NativeRouteSchemas> {
    let declaration = descriptor();
    let method = &declaration.methods[0];
    vec![
        NativeRouteSchemas {
            key: route("read", NativeRouteKind::Service, NativeDirection::HostToHelper),
            input: method.input.clone(),
            output: Some(method.output.clone()),
        },
        NativeRouteSchemas {
            key: route("reading", NativeRouteKind::Event, NativeDirection::HelperToHost),
            input: declaration.events[0].payload.clone(),
            output: None,
        },
    ]
}

pub(super) fn fingerprints(schemas: &[NativeRouteSchemas]) -> Vec<NativeRoute> {
    schemas
        .iter()
        .map(|schema| NativeRoute {
            key: schema.key.clone(),
            schema_digest: native_schema_digest(&schema.input, schema.output.as_ref()).unwrap(),
        })
        .collect()
}

pub(super) fn handle(session: &mut NativeSession, delivery: NativeDelivery, now: Duration, can_emit: bool) {
    match delivery {
        NativeDelivery::Request { id, input, .. } => match input["action"].as_str().unwrap() {
            "read" => {
                let output = json!({"value": 7});
                if can_emit {
                    session
                        .send_event(
                            &route("reading", NativeRouteKind::Event, NativeDirection::HelperToHost),
                            output.clone(),
                        )
                        .unwrap();
                }
                session.complete_request(id, NativeOutcome::Ok { output }, now).unwrap();
            }
            "hold" => fs::write("held", []).unwrap(),
            "crash" => std::process::exit(19),
            _ => panic!("unexpected fixture action"),
        },
        NativeDelivery::CancelRequest { id } => {
            fs::write("cancelled", []).unwrap();
            session.complete_request(id, NativeOutcome::Cancelled {}, now).unwrap();
        }
        NativeDelivery::PeerShutdown { .. } => {}
        _ => panic!("unexpected delivery to native fixture"),
    }
}

fn pack(manifest: serde_json::Value, files: impl IntoIterator<Item = (&'static str, Vec<u8>)>) -> PackageArtifact {
    PackageArtifact::pack(
        serde_json::from_value(manifest).unwrap(),
        files
            .into_iter()
            .map(|(path, bytes)| (path.parse().unwrap(), bytes))
            .collect(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn grant(
    manager: &ExtensionManager<TestNode>,
    selection: &golden_core::extensions::PackageSelection,
    scope: PermissionScope,
) {
    let review = manager.review_activation(selection).unwrap();
    manager
        .approve_activation(selection, review.epoch, &[scope].into())
        .unwrap();
}

pub(super) fn verify() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let host = runtime(profile);
    let manager = host.extensions();
    let executable = fs::read(std::env::current_exe().unwrap()).unwrap();
    let provider = pack(
        json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"test.native-routes", "name":"Measurement Helper", "version":"1.0.0",
            "permissions":[
                {"kind":"nativeHelper", "scope":VARIANT, "required":true},
                {"kind":"event", "scope":"emit-reading", "required":false}
            ],
            "variants":[{"id":VARIANT,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"execution":"nativeHelper",
                "path":"payload/helper.exe","dependencies":["payload/mode.txt"]}],
            "publishesServices":[descriptor()]
        }),
        [
            ("payload/helper.exe", executable),
            ("payload/mode.txt", b"service".to_vec()),
        ],
    );
    let selection = manager.stage(provider.archive_bytes().to_vec()).unwrap();
    approve(&manager, &selection);
    let event_scope = PermissionScope {
        kind: PermissionKind::Event,
        scope: "emit-reading".parse().unwrap(),
    };
    let key = descriptor().key;
    let reading = "reading".parse().unwrap();
    let method = "read".parse().unwrap();
    let enable = || {
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap()
    };
    enable();
    let unapproved = host.extension_registry().lease(&selection.package).unwrap();
    assert_eq!(
        host.subscribe_native_service_event(&unapproved, &key, &reading)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    manager
        .apply(ExtensionChange::Disable {
            package: selection.package.clone(),
        })
        .unwrap();
    wait_for(|| run_directories(profile).is_empty().then_some(()));
    grant(&manager, &selection, event_scope.clone());
    enable();

    let mut relay = descriptor();
    relay.owner = "test.native-caller".parse().unwrap();
    relay.key = "test.native-caller.relay@1".parse().unwrap();
    relay.execution = ServiceExecution::QuickJs;
    relay.methods[0].handler = Some("relay-reading".parse().unwrap());
    relay.events.clear();
    let caller = pack(
        json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"test.native-caller", "name":"Measurement Consumer", "version":"1.0.0",
            "dependencies":[{"id":"test.native-routes","range":"^1"}],
            "permissions":[{"kind":"service","scope":"read-measurement","required":false}],
            "usesServices":[
                {"owner":"test.native-routes","key":key,"methods":["read"]},
                {"owner":"test.native-caller","key":relay.key,"methods":["read"]}
            ],
            "publishesServices":[relay], "behavior":"behavior.js"
        }),
        [(
            "behavior.js",
            br#"export default {
            activate(ctx) {
                ctx.services.bind("relay-reading", (payload, { services }) =>
                    services.resolve("test.native-routes.measure@1", "read")(payload));
            }
        };"#
            .to_vec(),
        )],
    );
    let caller = manager.stage(caller.archive_bytes().to_vec()).unwrap();
    let enable_caller = || {
        manager
            .apply(ExtensionChange::Enable {
                selection: caller.clone(),
            })
            .unwrap()
    };
    enable_caller();
    let caller_lease = || host.extension_registry().lease(&caller.package).unwrap();
    assert_eq!(
        host.resolve_published_service_method(&caller_lease(), &key, &method)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    manager
        .apply(ExtensionChange::Disable {
            package: caller.package.clone(),
        })
        .unwrap();
    grant(
        &manager,
        &caller,
        PermissionScope {
            kind: PermissionKind::Service,
            scope: "read-measurement".parse().unwrap(),
        },
    );
    enable_caller();
    let lease = host.extension_registry().lease(&selection.package).unwrap();
    let call = host
        .resolve_published_service_method(&caller_lease(), &key, &method)
        .unwrap()
        .unwrap();
    let events = host.subscribe_native_service_event(&lease, &key, &reading).unwrap();
    assert!(
        host.invoke_published_service_method(&call, br#"{"unknown":"read"}"#)
            .is_err()
    );
    assert_eq!(
        host.invoke_published_service_method(&call, br#"{"action":"read"}"#)
            .unwrap(),
        json!({"value":7})
    );
    assert_eq!(wait_for(|| events.try_receive().unwrap()), json!({"value":7}));
    let proxy = host
        .resolve_published_service_method(&caller_lease(), &relay.key, &method)
        .unwrap()
        .unwrap();
    assert_eq!(
        host.invoke_published_service_method(&proxy, br#"{"action":"read"}"#)
            .unwrap(),
        json!({"value":7})
    );
    assert_eq!(wait_for(|| events.try_receive().unwrap()), json!({"value":7}));

    let payloads = run_directories(profile).pop().unwrap().join("payload");
    let pending = host
        .start_published_service_method(&call, br#"{"action":"hold"}"#)
        .unwrap();
    wait_for(|| payloads.join("held").is_file().then_some(()));
    assert_eq!(pending.wait().unwrap_err().code, DiagnosticCode::Timeout);
    wait_for(|| payloads.join("cancelled").is_file().then_some(()));
    assert_eq!(
        host.invoke_published_service_method(&call, br#"{"action":"read"}"#)
            .unwrap(),
        json!({"value":7})
    );
    assert_eq!(wait_for(|| events.try_receive().unwrap()), json!({"value":7}));

    let crash = host
        .invoke_published_service_method(&call, br#"{"action":"crash"}"#)
        .unwrap_err();
    assert!(matches!(
        crash.code,
        DiagnosticCode::Unavailable | DiagnosticCode::StaleGeneration
    ));
    assert_eq!(events.try_receive().unwrap_err().code, DiagnosticCode::StaleGeneration);
    wait_for(|| run_directories(profile).is_empty().then_some(()));
    assert!(!manager.status().active.contains_key(&selection.package));
    manager
        .apply(ExtensionChange::Update {
            selection: selection.clone(),
        })
        .unwrap();
    let current = host.extension_registry().lease(&selection.package).unwrap();
    let events = host.subscribe_native_service_event(&current, &key, &reading).unwrap();
    let replaced = run_directories(profile).pop().unwrap();
    manager.revoke_grant(&selection, &event_scope).unwrap();
    assert_eq!(events.try_receive().unwrap_err().code, DiagnosticCode::StaleGeneration);
    wait_for(|| (!replaced.exists()).then_some(()));
    if !manager.status().active.contains_key(&selection.package) {
        manager
            .apply(ExtensionChange::Update {
                selection: selection.clone(),
            })
            .unwrap();
    }
    let reduced = host.extension_registry().lease(&selection.package).unwrap();
    assert_eq!(
        host.subscribe_native_service_event(&reduced, &key, &reading)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    let call = host
        .resolve_published_service_method(&caller_lease(), &key, &method)
        .unwrap()
        .unwrap();
    assert_eq!(
        host.invoke_published_service_method(&call, br#"{"action":"read"}"#)
            .unwrap(),
        json!({"value":7})
    );
    manager.shutdown();
    wait_for(|| run_directories(profile).is_empty().then_some(()));
    println!(
        "Native routes verified caller and event grants, typed replies and events, timeout and cancellation, and generation fences"
    );
}
