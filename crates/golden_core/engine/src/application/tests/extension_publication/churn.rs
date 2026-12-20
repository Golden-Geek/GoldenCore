use super::*;
#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "../../../../tests/fixtures/process_sample.rs"]
mod process_sample;

use crate::{
    app::load_sparse_project_file,
    extensions::{DiagnosticPhase, ExtensionViewRequest, PublishedServiceCall, WireCounter},
    node::Folder,
};

const OWNER: &str = "studio.palette";
const ITEM: &str = "blueprint::extensions::authored::studio.palette:swatch";
const INPUT: &[u8] = br#""orange""#;

enum Build {
    Valid,
    Fault,
    AvailabilityFault,
    MissingHandler,
    SyntaxError,
    Incompatible,
}

fn revision(value: usize, with_view: bool, build: Build) -> PackageArtifact {
    let (manifest, _) = ServiceProfile::service_package(OWNER, &format!("1.0.{value}"), None);
    let mut definition = serde_json::to_value(manifest).unwrap();
    definition["authoredTypes"] = json!([{
        "id":"studio.palette:swatch", "schema":1, "label":"Swatch",
        "fields":[{"id":"amount","label":"Amount","definition":{"kind":"parameter","default":{"Int":3}}}]
    }]);
    if matches!(build, Build::Incompatible) {
        definition["authoredTypes"][0]["schema"] = json!(2);
    }
    let script = match build {
        Build::Fault => "export default {activate(ctx){ctx.services.bind('color',name=>{if(name==='fault')throw Error('failed');return 2})}}".to_owned(),
        Build::AvailabilityFault => "export default {activate(ctx){ctx.services.bind('color',()=>2);ctx.services.onAvailability(()=>{throw Error('observer failed')})}}".to_owned(),
        Build::MissingHandler => "export default {activate(){}}".to_owned(),
        Build::SyntaxError => "export default {activate(}".to_owned(),
        _ => format!("export default {{activate(ctx){{ctx.services.bind('color',()=>{value})}}}}"),
    };
    let mut files = std::collections::BTreeMap::from([("behavior.js".parse().unwrap(), script.into_bytes())]);
    if with_view {
        definition["permissions"].as_array_mut().unwrap().push(json!({
            "kind":"projectRead", "scope":"meter", "required":true
        }));
        definition["views"] = json!([{
            "id":"meter", "label":"Meter", "target":"studio.palette:swatch", "module":"ui/meter.js", "fields":["amount"]
        }]);
        files.insert("ui/meter.js".parse().unwrap(), renderer(value).into_bytes());
    }
    PackageArtifact::pack(
        serde_json::from_value(definition).unwrap(),
        files,
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn renderer(value: usize) -> String {
    format!("export default fields => String(fields.amount) + ' / {value}';")
}

fn approvals(artifact: &PackageArtifact) -> std::collections::BTreeSet<PermissionScope> {
    artifact
        .manifest()
        .permissions
        .iter()
        .map(PermissionScope::from)
        .collect()
}

struct InFlight {
    view: ExtensionViewRequest,
    call: PublishedServiceCall,
    release: mpsc::Sender<()>,
}

impl ServiceProfile {
    fn create_swatch(&self) {
        let parent = self.runtime.capture_app(|engine| engine.root).unwrap();
        let create = UiEditIntent::CreateUserItem {
            parent,
            node_type: ITEM.into(),
            label: Some("Live swatch".into()),
            initial_params: Vec::new(),
        };
        let ack = self.runtime.apply_ui_transaction(create, None).unwrap().acknowledgement;
        assert!(ack.success, "{ack:?}");
    }

    fn stage_approved(&self, artifact: &PackageArtifact) -> PackageSelection {
        let manager = self.runtime.extensions();
        let selection = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
        manager
            .approve_activation(&selection, manager.status().epoch, &approvals(artifact))
            .unwrap();
        selection
    }

    fn attach(&self, expected: usize) -> ExtensionViewRequest {
        let snapshot = self.runtime.read_model().current_snapshot();
        let item = snapshot
            .nodes
            .iter()
            .find(|node| node.meta.label == "Live swatch")
            .unwrap();
        let descriptor = self.runtime.extension_registry().extension_views().next().unwrap();
        let mut view = ExtensionViewRequest {
            id: descriptor.id,
            generation: descriptor.generation,
            project_generation: WireCounter::new(self.runtime.current_project_generation().get()),
            target: item.uuid.0,
            target_node: WireCounter::new(item.node_id.0),
            attachment: None,
            include_source: true,
        };
        let content = self.runtime.read_extension_view(view.clone()).unwrap();
        assert_eq!(content.source.unwrap(), renderer(expected));
        assert_eq!(content.fields["amount"], ParamValue::Int(3));
        view.attachment = Some(content.attachment);
        view.include_source = false;
        view
    }

    fn suspend(&self, selection: &PackageSelection, expected: usize) -> InFlight {
        let view = self.attach(expected);
        let (entered, release) = self.hold_next_provider_reply();
        let call = self
            .runtime
            .start_published_service_method(&self.service(selection), INPUT)
            .unwrap();
        entered.recv_timeout(WAIT).unwrap();
        InFlight { view, call, release }
    }

    fn resume(&self, pending: InFlight, stale_view: Option<DiagnosticCode>, value: Option<usize>) {
        let projection = self.runtime.read_extension_view(pending.view);
        if let Some(code) = stale_view {
            assert!(
                matches!(projection, Err(ApplicationError::Extension(error)) if error.code == code),
                "expected {code:?}"
            );
        } else {
            assert_eq!(projection.unwrap().fields["amount"], ParamValue::Int(3));
        }
        let cursor = self.runtime.read_model().current_cursor();
        pending.release.send(()).unwrap();
        if let Some(value) = value {
            assert_eq!(pending.call.wait().unwrap(), json!(value));
        } else {
            assert_eq!(pending.call.wait().unwrap_err().code, DiagnosticCode::StaleGeneration);
        }
        assert_eq!(self.runtime.read_model().current_cursor(), cursor);
    }

    fn assert_idle(&self) {
        let state = &self.runtime.inner.extension_manager;
        let host = state.guest_host();
        assert!(host.worker_pool().wait_for_idle(WAIT));
        assert_eq!(host.worker_pool().metrics().rejected, 0);
        assert_eq!(host.admitted_requests(), (0, 0));
        assert_eq!(state.pending_preparations(), 0);
        let status = self.runtime.extensions().status();
        assert!(status.retiring.is_empty(), "{:?}", status.retiring);
        assert!(status.active.is_empty(), "{:?}", status.active);
        assert!(status.candidate.is_none(), "{:?}", status.candidate);
        assert!(status.desired_enabled.is_empty() && status.confirmed_enabled.is_empty());
        let registry = self.runtime.extension_registry();
        assert!(registry.leases.is_empty() && registry.guests.is_empty() && registry.native.is_empty());
        assert!(registry.authored.is_empty() && registry.blueprints.is_empty());
        assert_eq!(registry.extension_views().count(), 0);
        assert!(registry.plan().unwrap().services.is_empty());
    }
}

#[test]
fn availability_fault_in_development_stays_off_until_session_close() {
    let fixture = ServiceProfile::new();
    let runtime = &fixture.runtime;
    let manager = runtime.extensions();
    let installed = fixture.stage_approved(&revision(1, false, Build::Valid));
    fixture.enable(&installed);
    let original = fixture.service(&installed);
    let broken = revision(2, false, Build::AvailabilityFault);
    let session = manager
        .start_development(installed.package.clone(), approvals(&broken))
        .unwrap();
    manager
        .apply_development(&session, broken.archive_bytes().to_vec())
        .unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while runtime.extension_registry().lease(&installed.package).is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "faulting observer stayed published"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let (_, other, _) = fixture.install("studio.other", "1.0.0", None);
    fixture.enable(&other);
    let status = manager.status();
    assert!(!status.active.contains_key(&installed.package));
    assert_eq!(status.confirmed_enabled[&installed.package], installed.digest);
    assert!(
        status
            .diagnostics
            .iter()
            .any(|issue| issue.code == DiagnosticCode::GuestFault)
    );
    let restored = manager.stop_development(&session).unwrap();
    assert_eq!(restored.active[&installed.package].selection, installed);
    assert_eq!(
        runtime
            .invoke_published_service_method(&original, INPUT)
            .unwrap_err()
            .code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(
        runtime
            .invoke_published_service_method(&fixture.service(&installed), INPUT)
            .unwrap(),
        json!(1)
    );
}

#[test]
fn retired_guest_exception_cannot_quarantine_its_replacement() {
    let fixture = ServiceProfile::new();
    let runtime = &fixture.runtime;
    let manager = runtime.extensions();
    let failing = fixture.stage_approved(&revision(2, false, Build::Fault));
    let next = fixture.stage_approved(&revision(3, false, Build::Valid));
    fixture.enable(&failing);
    let old = runtime.extension_registry();
    let (entered, release) = fixture.hold_next_provider_reply();
    let pending = runtime
        .start_published_service_method(&fixture.service(&failing), br#""fault""#)
        .unwrap();
    entered.recv_timeout(WAIT).unwrap();
    manager
        .apply(ExtensionChange::Update {
            selection: next.clone(),
        })
        .unwrap();
    let replacement = runtime.extension_registry();
    release.send(()).unwrap();
    assert!(old.guests[&failing.package].wait_for_retirement(WAIT));
    assert!(pending.wait().is_err());
    assert!(Arc::ptr_eq(&replacement, &runtime.extension_registry()));
    assert_eq!(
        runtime
            .invoke_published_service_method(&fixture.service(&next), INPUT)
            .unwrap(),
        json!(3)
    );
    assert!(manager.status().diagnostics.is_empty());
}

#[test]
fn same_revision_retry_replaces_the_faulted_lease_and_clears_the_diagnostic() {
    let fixture = ServiceProfile::new();
    let runtime = &fixture.runtime;
    let manager = runtime.extensions();
    let failing = fixture.stage_approved(&revision(2, false, Build::Fault));
    fixture.enable(&failing);
    let old = runtime.extension_registry();
    let stale = fixture.service(&failing);
    let issue = runtime
        .invoke_published_service_method(&stale, br#""fault""#)
        .unwrap_err();
    assert_eq!(issue.code, DiagnosticCode::GuestFault);
    assert!(old.guests[&failing.package].wait_for_retirement(WAIT));
    assert!(!manager.status().active.contains_key(&failing.package));
    fixture.enable(&failing);
    let status = manager.status();
    assert_ne!(
        status.active[&failing.package].generation,
        old.lease(&failing.package).unwrap().identity().generation
    );
    assert!(status.diagnostics.is_empty());
    assert_eq!(
        runtime.invoke_published_service_method(&stale, INPUT).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );
    assert_eq!(
        runtime
            .invoke_published_service_method(&fixture.service(&failing), INPUT)
            .unwrap(),
        json!(2)
    );
}

#[test]
fn fatal_guest_fault_withdraws_required_bindings_until_explicit_retry() {
    let fixture = ServiceProfile::new();
    let runtime = &fixture.runtime;
    let manager = runtime.extensions();
    let original = fixture.stage_approved(&revision(1, true, Build::Valid));
    let failing = fixture.stage_approved(&revision(2, true, Build::Fault));
    let (_, required, _) = fixture.install("studio.required", "1.0.0", Some(false));
    let (_, optional, _) = fixture.install("studio.optional", "1.0.0", Some(true));
    let (_, independent, _) = fixture.install("studio.independent", "1.0.0", None);
    for selection in [&original, &required, &optional, &independent] {
        fixture.enable(selection);
    }
    fixture.create_swatch();
    let change = |selection: &PackageSelection| ExtensionChange::Update {
        selection: selection.clone(),
    };
    manager.apply(change(&failing)).unwrap();
    let before = runtime.extension_registry();
    let view = fixture.attach(2);
    let failed = fixture.service(&failing);
    let relay = fixture.service(&required);
    let fallback = fixture.service(&optional);
    let unrelated = fixture.service(&independent);
    let invoke = |method: &PublishedServiceMethod| runtime.invoke_published_service_method(method, INPUT);
    assert_eq!(invoke(&relay).unwrap(), json!(2));
    let history = runtime.read_model().current_snapshot().history.clone();
    let pending = manager.prepare(change(&independent)).unwrap();
    let error = runtime
        .invoke_published_service_method(&failed, br#""fault""#)
        .unwrap_err();
    assert_eq!(error.code, DiagnosticCode::GuestFault);
    assert!(before.guests[&failing.package].wait_for_retirement(WAIT));
    let status = manager.status();
    for package in [&failing.package, &required.package] {
        assert!(!status.active.contains_key(package), "{package} stayed active");
        assert_eq!(
            before.lease(package).unwrap().check().unwrap_err().code,
            DiagnosticCode::StaleGeneration
        );
    }
    assert!(before.guests[&required.package].wait_for_retirement(WAIT));
    assert_eq!(status.confirmed_enabled[&failing.package], failing.digest);
    assert_eq!(status.desired_enabled[&required.package], required.digest);
    assert!(
        status
            .diagnostics
            .iter()
            .any(|issue| issue.package.as_ref() == Some(&failing.package) && issue.code == DiagnosticCode::GuestFault)
    );
    assert!(runtime.extension_registry().extension_views().next().is_none());
    assert!(runtime.read_extension_view(view.clone()).is_err());
    assert_eq!(invoke(&relay).unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(invoke(&fallback).unwrap(), json!(11));
    assert_eq!(invoke(&unrelated).unwrap(), json!(42));
    assert_eq!(
        manager.commit(pending).unwrap_err().code,
        DiagnosticCode::StaleGeneration
    );

    let (_, other, _) = fixture.install("studio.other", "1.0.0", None);
    fixture.enable(&other);
    let after = manager.status();
    assert!(!after.active.contains_key(&failing.package));
    assert!(!after.active.contains_key(&required.package));
    assert_eq!(after.active[&independent.package], status.active[&independent.package]);
    assert_eq!(invoke(&unrelated).unwrap(), json!(42));
    assert_eq!(invoke(&fixture.service(&optional)).unwrap(), json!(11));

    let recovered = manager.apply(change(&original)).unwrap();
    assert_eq!(recovered.active[&original.package].selection, original);
    assert_ne!(
        recovered.active[&required.package].generation,
        before.lease(&required.package).unwrap().identity().generation
    );
    assert_eq!(invoke(&fixture.service(&required)).unwrap(), json!(1));
    assert_eq!(invoke(&fixture.service(&optional)).unwrap(), json!(1));
    assert_eq!(invoke(&failed).unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert_eq!(invoke(&relay).unwrap_err().code, DiagnosticCode::StaleGeneration);
    assert!(runtime.read_extension_view(view).is_err());
    fixture.attach(1);
    assert_eq!(runtime.read_model().current_snapshot().history, history);
}

#[test]
fn rejected_or_superseded_workers_never_own_the_live_view_and_service() {
    let fixture = ServiceProfile::new();
    let runtime = &fixture.runtime;
    let manager = runtime.extensions();
    let original = fixture.stage_approved(&revision(0, true, Build::Valid));
    fixture.enable(&original);
    fixture.create_swatch();
    let current = runtime.extension_registry();
    let history = runtime.read_model().current_snapshot().history.clone();
    let cursor = runtime.read_model().current_cursor();
    let denied = manager
        .stage(revision(1, true, Build::Valid).archive_bytes().to_vec())
        .unwrap();
    for (selection, expected) in [
        (denied, DiagnosticCode::PermissionDenied),
        (
            fixture.stage_approved(&revision(2, true, Build::SyntaxError)),
            DiagnosticCode::GuestFault,
        ),
        (
            fixture.stage_approved(&revision(3, true, Build::MissingHandler)),
            DiagnosticCode::InvalidPackage,
        ),
        (
            fixture.stage_approved(&revision(4, true, Build::Incompatible)),
            DiagnosticCode::Deferred,
        ),
    ] {
        let pending = fixture.suspend(&original, 0);
        let error = manager.apply(ExtensionChange::Update { selection }).unwrap_err();
        assert_eq!(error.code, expected, "{error:?}");
        assert_eq!(error.package.as_ref(), Some(&original.package));
        let status = manager.status();
        assert_eq!(status.candidate.unwrap().phase, ExtensionCandidatePhase::Failed);
        assert_eq!(status.confirmed_enabled[&original.package], original.digest);
        assert!(Arc::ptr_eq(&current, &runtime.extension_registry()));
        fixture.resume(pending, None, Some(0));
        assert_eq!(runtime.read_model().current_cursor(), cursor);
    }

    let b = fixture.stage_approved(&revision(5, true, Build::Valid));
    let c = fixture.stage_approved(&revision(6, true, Build::Valid));
    let pending = fixture.suspend(&original, 0);
    let ready = manager.prepare(ExtensionChange::Update { selection: b }).unwrap();
    assert_eq!(
        manager.status().candidate.unwrap().phase,
        ExtensionCandidatePhase::Ready
    );
    manager.apply(ExtensionChange::Update { selection: c.clone() }).unwrap();
    assert_eq!(manager.commit(ready).unwrap_err().code, DiagnosticCode::StaleGeneration);
    fixture.resume(pending, Some(DiagnosticCode::StaleGeneration), None);
    assert!(current.guests[&original.package].wait_for_retirement(WAIT));
    assert_eq!(manager.status().confirmed_enabled[&c.package], c.digest);
    fixture.attach(6);
    assert_eq!(
        runtime
            .invoke_published_service_method(&fixture.service(&c), INPUT)
            .unwrap(),
        json!(6)
    );
    assert_eq!(runtime.read_model().current_snapshot().history, history);
    manager.remove(&c.package).unwrap();
    fixture.assert_idle();
}

fn churn(with_view: bool) {
    let fixture = ServiceProfile::new();
    let runtime = &fixture.runtime;
    let manager = runtime.extensions();
    let original = revision(0, with_view, Build::Valid);
    let selection = fixture.stage_approved(&original);
    fixture.enable(&selection);
    fixture.create_swatch();
    let file = fixture.directory.path().join("saved.json");
    runtime
        .save_project(ProjectSaveRequest {
            path: file.to_string_lossy().into_owned(),
            ui_state: None,
        })
        .unwrap();
    let history = runtime.read_model().current_snapshot().history.clone();
    let verify = |value| {
        assert_eq!(
            runtime
                .invoke_published_service_method(&fixture.service(&selection), INPUT)
                .unwrap(),
            json!(value)
        );
        if with_view {
            fixture.attach(value);
        }
    };
    let session = manager
        .start_development(selection.package.clone(), approvals(&original))
        .unwrap();
    manager
        .apply_development(&session, original.archive_bytes().to_vec())
        .unwrap();
    verify(0);
    let mut value = 0;
    for edit in 1..=100 {
        let broken = edit % 2 == 1;
        let artifact = revision(
            edit,
            with_view,
            if broken { Build::MissingHandler } else { Build::Valid },
        );
        let live = runtime.extension_registry();
        let cursor = runtime.read_model().current_cursor();
        let pending = with_view.then(|| fixture.suspend(&selection, value));
        let update = manager.apply_development(&session, artifact.archive_bytes().to_vec());
        if broken {
            let error = update.unwrap_err();
            assert_eq!(
                (error.phase, error.code),
                (DiagnosticPhase::Prepare, DiagnosticCode::InvalidPackage)
            );
            assert!(Arc::ptr_eq(&live, &runtime.extension_registry()));
            assert_eq!(runtime.read_model().current_cursor(), cursor);
            if let Some(pending) = pending {
                fixture.resume(pending, None, Some(value));
            }
        } else {
            assert_eq!(
                update.unwrap().active[&selection.package].selection.digest,
                artifact.digest()
            );
            if let Some(pending) = pending {
                fixture.resume(pending, Some(DiagnosticCode::StaleGeneration), None);
            }
            assert!(live.guests[&selection.package].wait_for_retirement(WAIT));
            value = edit;
        }
        verify(value);
        assert_eq!(runtime.read_model().current_snapshot().history, history);
    }
    let live = runtime.extension_registry();
    manager.stop_development(&session).unwrap();
    assert!(live.guests[&selection.package].wait_for_retirement(WAIT));
    drop(live);
    verify(0);
    let disable = || {
        let worker = runtime.extension_registry().guests[&selection.package].clone();
        let pending = with_view.then(|| fixture.suspend(&selection, 0));
        manager
            .apply(ExtensionChange::Disable {
                package: selection.package.clone(),
            })
            .unwrap();
        if let Some(pending) = pending {
            fixture.resume(pending, Some(DiagnosticCode::Unavailable), None);
        }
        // The lifetime permit drops just before the worker signals exit.
        // The manager prunes its retiring list on that final signal.
        assert!(worker.wait_for_retirement(WAIT));
        drop(worker);
        fixture.assert_idle();
    };
    disable();
    for _ in 0..50 {
        fixture.enable(&selection);
        verify(0);
        disable();
    }
    manager.remove(&selection.package).unwrap();
    for _ in 0..25 {
        assert_eq!(fixture.stage_approved(&original), selection);
        fixture.enable(&selection);
        verify(0);
        disable();
        let status = manager.remove(&selection.package).unwrap();
        assert!(status.installed.is_empty());
        assert!(manager.installed_artifact(&selection).is_err());
    }
    assert_eq!(runtime.read_model().current_snapshot().history, history);

    // A project-independent read may finish across New/Open. A view and a
    // prepared registry publication are both fenced to the old project.
    assert_eq!(fixture.stage_approved(&original), selection);
    fixture.enable(&selection);
    let next = fixture.stage_approved(&revision(1, with_view, Build::Valid));
    let registry = runtime.extension_registry();
    let replace = |engine| {
        let prepared = manager
            .prepare(ExtensionChange::Update {
                selection: next.clone(),
            })
            .unwrap();
        runtime
            .replace_project(ProjectReplacement {
                engine,
                project_file: UiProjectFileSpec::default(),
                reason: "churn".into(),
                recover: false,
            })
            .unwrap();
        assert_eq!(manager.commit(prepared).unwrap_err().code, DiagnosticCode::StaleProject);
        assert!(Arc::ptr_eq(&registry, &runtime.extension_registry()));
    };
    for _ in 0..25 {
        let pending = with_view.then(|| fixture.suspend(&selection, 0));
        replace(Engine::new(Folder::new("New").into()));
        if let Some(pending) = pending {
            fixture.resume(pending, Some(DiagnosticCode::StaleTarget), Some(0));
        }
        assert!(
            !runtime
                .read_model()
                .current_snapshot()
                .nodes
                .iter()
                .any(|node| node.meta.label == "Live swatch")
        );
        replace(load_sparse_project_file(&file).unwrap());
        verify(0);
    }
    drop(registry);
    disable();
    assert!(manager.remove(&selection.package).unwrap().installed.is_empty());
    fixture.assert_idle();
    let metrics = runtime.inner.extension_manager.guest_host().worker_pool().metrics();
    println!("churn with_view={with_view} workers={metrics:?} requests=0 bytes=0 preparations=0");
}

#[test]
fn lifecycle_churn_releases_guest_resources() {
    churn(false);
}

#[test]
fn lifecycle_churn_fences_attached_views_and_pending_replies() {
    churn(true);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "measure the isolated process with --ignored --nocapture --test-threads=1"]
fn measure_repeated_extension_churn() {
    // Sample at the same point after each complete pair of workloads. The first
    // pair warms process-wide caches. Use an isolated test process for this run.
    for pass in 0..=6 {
        churn(false);
        churn(true);
        process_sample::record(pass);
    }
}
