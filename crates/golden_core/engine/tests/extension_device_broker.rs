extern crate golden_engine as golden_core;

use std::{
    collections::BTreeSet,
    io,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, DeviceAccess, DeviceConnection, DeviceWrite, DiagnosticCode, ExtensionChange, PackageArtifact,
        PackageSelection, PackageStore, PermissionKind, PermissionScope, PublishedServiceCall, PublishedServiceMethod,
    },
    ui_sync::UiProjectFileSpec,
};
use serde_json::json;

golden_core::define_node_enum!(
    pub enum DeviceApp {}
);
impl ProjectLifecycle for DeviceApp {}

struct Fixture {
    host: ProductionRuntime<DeviceApp>,
    package: PackageSelection,
    _profile: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let profile = tempfile::tempdir().unwrap();
        let open_store = || PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap();
        let host = ProductionRuntime::with_extension_store(
            create_new_project_engine::<DeviceApp>().unwrap(),
            UiProjectFileSpec::default(),
            Some(open_store()),
        )
        .unwrap();
        let service = |handler, effect| {
            json!({
                "owner":"studio.surface", "key":format!("studio.surface.{handler}@1"), "minor":0,
                "effect":effect, "cancellation":"cancel", "methods":[{
                    "id":"call", "handler":handler, "scope":"surface-service",
                    "input":{"root":{"kind":"record", "fields":[
                        {"name":"scope", "schema":{"kind":"string", "maxBytes":24}, "required":true},
                        {"name":"op", "schema":{"kind":"string", "maxBytes":16}, "required":true}
                    ]}},
                    "output":{"root":{"kind":"string", "maxBytes":96}},
                    "budget":{"maxInputBytes":2048, "maxOutputBytes":128, "timeoutMs":2000}
                }]
            })
        };
        let artifact = PackageArtifact::pack(serde_json::from_value(json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"studio.surface", "name":"Surface fixture", "version":"1.0.0",
            "behavior":"behavior.js",
            "permissions":[
                {"kind":"service", "scope":"surface-service", "required":true},
                {"kind":"device", "scope":"selected", "required":true},
                {"kind":"device", "scope":"unapproved", "required":false}
            ],
            "usesServices":[
                {"owner":"studio.surface", "key":"studio.surface.read@1", "methods":["call"]},
                {"owner":"studio.surface", "key":"studio.surface.write@1", "methods":["call"]}
            ],
            "publishesServices":[service("read", "readOnly"), service("write", "localResource")]
        })).unwrap(), [("behavior.js".parse().unwrap(), include_bytes!("fixtures/device_service.js").to_vec())].into(), Default::default()).unwrap();
        let manager = host.extensions();
        let package = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
        let store = open_store();
        for grant in [
            permission(PermissionKind::Service, "surface-service"),
            scope("selected"),
        ] {
            store.set_grant(&artifact, &grant, true).unwrap();
        }
        manager
            .apply(ExtensionChange::Enable {
                selection: package.clone(),
            })
            .unwrap();
        Self {
            host,
            package,
            _profile: profile,
        }
    }

    fn bind(&self, device: &DeviceConnection, access: DeviceAccess) {
        self.host
            .extensions()
            .bind_device(&self.package, &"selected".parse().unwrap(), device.endpoint(), access)
            .unwrap();
    }

    fn service(&self, name: &str) -> PublishedServiceMethod {
        let lease = self.host.extension_registry().lease(&self.package.package).unwrap();
        self.host
            .resolve_published_service_method(
                &lease,
                &format!("studio.surface.{name}@1").parse().unwrap(),
                &"call".parse().unwrap(),
            )
            .unwrap()
            .unwrap()
    }

    fn start(&self, service: &str, operation: &str, selected: &str) -> PublishedServiceCall {
        let bytes = serde_json::to_vec(&json!({"scope":selected, "op":operation})).unwrap();
        self.host
            .start_published_service_with_resources(
                &self.service(service),
                &bytes,
                &BTreeSet::from([scope("selected")]),
            )
            .unwrap()
    }
}

fn permission(kind: PermissionKind, name: &str) -> PermissionScope {
    PermissionScope {
        kind,
        scope: name.parse().unwrap(),
    }
}

fn scope(name: &str) -> PermissionScope {
    permission(PermissionKind::Device, name)
}

fn device(name: &str) -> DeviceConnection {
    DeviceConnection::new(name.parse().unwrap())
}

fn await_value<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "device admission did not reach the expected barrier"
        );
        thread::yield_now();
    }
}

fn await_write(device: &DeviceConnection) -> DeviceWrite {
    device
        .receive_write(Duration::from_secs(2))
        .expect("the selected device never received a command")
}

#[test]
fn selected_connection_delivers_binary_events_and_authorized_commands() {
    let fixture = Fixture::new();
    let first = device("first");
    let target = device("selected-hardware");
    fixture.bind(&target, DeviceAccess::ReadWrite);
    assert_eq!(target.identity().as_str(), "selected-hardware");
    assert_eq!(target.publish_event(&[99]).unwrap(), 0);
    let pending = fixture.start("read", "read", "selected");
    assert_eq!(first.publish_event(&[1, 2, 3]).unwrap(), 0);
    await_value(|| (target.publish_event(&[0, 7, 255]).unwrap() == 1).then_some(()));
    assert_eq!(pending.wait().unwrap(), "0,7,255");

    let pending = fixture.start("write", "send", "selected");
    await_write(&target)
        .apply(|bytes, guard| {
            guard.check().unwrap();
            assert_eq!(bytes, [0, 7, 255]);
            Ok(())
        })
        .unwrap();
    assert_eq!(pending.wait().unwrap(), "sent");
    assert!(first.try_write().is_none());
    assert!(target.try_write().is_none());

    assert_eq!(
        fixture.start("write", "reuse", "selected").wait().unwrap(),
        "stale_target"
    );
    assert_eq!(
        fixture.start("read", "closed", "selected").wait().unwrap(),
        "stale_target"
    );
    assert_eq!(
        fixture.start("read", "concurrent", "selected").wait().unwrap(),
        "busy:stale_target"
    );
}

#[test]
fn requires_both_trusted_call_authority_and_a_matching_mode() {
    let fixture = Fixture::new();
    let target = device("control-surface");
    fixture.bind(&target, DeviceAccess::ReadWrite);
    let input = br#"{"scope":"selected","op":"read"}"#;
    let read = fixture.service("read");
    assert_eq!(
        fixture
            .host
            .start_published_service_method(&read, input)
            .unwrap()
            .wait()
            .unwrap(),
        "permission_denied"
    );
    let invalid =
        fixture
            .host
            .start_published_service_with_resources(&read, input, &BTreeSet::from([scope("unapproved")]));
    assert_eq!(invalid.err().unwrap().code, DiagnosticCode::PermissionDenied);
    assert_eq!(
        fixture.start("read", "read", "different").wait().unwrap(),
        "permission_denied"
    );
    assert_eq!(
        fixture.start("read", "send", "selected").wait().unwrap(),
        "permission_denied"
    );
    fixture.bind(&target, DeviceAccess::Read);
    assert_eq!(
        fixture.start("write", "send", "selected").wait().unwrap(),
        "permission_denied"
    );
    fixture.bind(&target, DeviceAccess::Write);
    assert_eq!(
        fixture.start("write", "read", "selected").wait().unwrap(),
        "permission_denied"
    );
    assert!(target.try_write().is_none());
}

#[test]
fn disconnect_rebind_withdrawal_and_abandonment_cancel_device_work() {
    let fixture = Fixture::new();
    let target = device("surface");
    let replacement = device("surface");
    fixture.bind(&target, DeviceAccess::ReadWrite);

    let pending = fixture.start("write", "send", "selected");
    let old = await_write(&target);
    fixture.bind(&replacement, DeviceAccess::ReadWrite);
    assert_eq!(
        old.apply(|_, _| panic!("a rebound command must not reach the device"))
            .unwrap_err()
            .code,
        DiagnosticCode::StaleTarget
    );
    assert_eq!(pending.wait().unwrap(), "stale_target");
    assert!(replacement.try_write().is_none());

    let pending = fixture.start("write", "send", "selected");
    let command = await_write(&replacement);
    drop(pending);
    assert_eq!(
        command
            .apply(|_, _| panic!("an abandoned command must not run"))
            .unwrap_err()
            .code,
        DiagnosticCode::Cancelled
    );

    let pending = fixture.start("write", "send", "selected");
    let command = await_write(&replacement);
    drop(replacement);
    assert_eq!(
        command
            .apply(|_, _| panic!("a disconnected device must not be used"))
            .unwrap_err()
            .code,
        DiagnosticCode::Unavailable
    );
    assert_eq!(pending.wait().unwrap(), "unavailable");

    fixture.bind(&target, DeviceAccess::ReadWrite);
    let pending = fixture.start("write", "send", "selected");
    let command = await_write(&target);
    fixture
        .host
        .extensions()
        .revoke_grant(&fixture.package, &scope("selected"))
        .unwrap();
    assert_eq!(
        command
            .apply(|_, _| panic!("a revoked grant must not admit writes"))
            .unwrap_err()
            .code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(pending.wait().unwrap_err().code, DiagnosticCode::StaleGeneration);
}

#[test]
fn bounds_packets_and_reports_event_overrun_before_delivering_more() {
    let fixture = Fixture::new();
    let target = device("surface");
    fixture.bind(&target, DeviceAccess::ReadWrite);
    assert_eq!(
        target.publish_event(&[0; 4097]).unwrap_err().code,
        DiagnosticCode::InvalidPayload
    );
    assert_eq!(fixture.start("write", "large", "selected").wait().unwrap(), "TypeError");

    let pending = fixture.start("read", "length", "selected");
    let mut packet = vec![0; 4096];
    packet[4095] = 173;
    await_value(|| (target.publish_event(&packet).unwrap() == 1).then_some(()));
    assert_eq!(pending.wait().unwrap(), "4096:173");

    let pending = fixture.start("write", "gap", "selected");
    let command = await_write(&target);
    for event in 0..96 {
        assert_eq!(target.publish_event(&[event]).unwrap(), 1);
    }
    command
        .apply(|bytes, _| {
            assert_eq!(bytes, [16]);
            Ok(())
        })
        .unwrap();
    assert_eq!(pending.wait().unwrap(), "revision_conflict");
    let pending = fixture.start("read", "read", "selected");
    await_value(|| (target.publish_event(&[42]).unwrap() == 1).then_some(()));
    assert_eq!(pending.wait().unwrap(), "42");
}

#[test]
fn explicit_withdrawal_fences_an_active_device_owner_and_deadlines_fence_held_commands() {
    let fixture = Fixture::new();
    let target = device("surface");
    fixture.bind(&target, DeviceAccess::ReadWrite);
    let pending = fixture.start("write", "send", "selected");
    let write = await_write(&target);
    let (arrived, reached) = mpsc::sync_channel(1);
    let (release, proceed) = mpsc::sync_channel(1);
    let owner = thread::spawn(move || {
        write.apply(|_, guard| {
            arrived.send(()).unwrap();
            proceed.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(guard.check().unwrap_err().code, DiagnosticCode::StaleTarget);
            Err(io::Error::from(io::ErrorKind::Interrupted))
        })
    });
    reached.recv_timeout(Duration::from_secs(2)).unwrap();
    fixture
        .host
        .extensions()
        .unbind_device(&fixture.package, &"selected".parse().unwrap());
    release.send(()).unwrap();
    assert_eq!(owner.join().unwrap().unwrap_err().code, DiagnosticCode::StaleTarget);
    assert_eq!(pending.wait().unwrap(), "stale_target");

    fixture.bind(&target, DeviceAccess::ReadWrite);
    let pending = fixture.start("write", "send", "selected");
    let write = await_write(&target);
    assert_eq!(pending.wait().unwrap_err().code, DiagnosticCode::Timeout);
    assert_eq!(
        write
            .apply(|_, _| panic!("a timed-out command must not run"))
            .unwrap_err()
            .code,
        DiagnosticCode::Timeout
    );
}
