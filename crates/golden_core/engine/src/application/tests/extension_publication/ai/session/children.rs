use super::*;
use crate::extensions::PublishedServiceCall;

pub(super) fn install_child(profile: &ServiceProfile, id: &str, handler: &str) -> PackageSelection {
    let mut manifest = json!({
        "format":"golden.package/1", "sdkAbi":1,"id":id,"version":"1.0.0","name":"Linear",
        "dependencies":[{"id":"studio.tint","range":"^1"}],
        "requires":[{"id":"studio.tint.scale","owner":"studio.tint","major":1}],
        "contributes":[{"id":"linear","kind":"provide","contract":"studio.tint.scale","major":1,"handler":"color"}],
        "behavior":"behavior.js"
    });
    let bind = if handler == "cycle" {
        manifest["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"studio.paint","range":"^1"}));
        manifest["requires"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"studio.paint.back","owner":"studio.paint","major":1}));
        manifest["contributes"][0]["children"] = json!([{"input":"back","contract":"studio.paint.back@1"}]);
        "bindComposite('color',async(x,c)=>await c.invoke('back',c.catalog('back')[0].handle,x))".to_owned()
    } else {
        format!("bind('color',{handler})")
    };
    let source = format!("export default {{activate(ctx){{ctx.features.{bind};}}}}");
    let child = PackageArtifact::pack(
        serde_json::from_value(manifest).unwrap(),
        [("behavior.js".parse().unwrap(), source.into_bytes())].into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let selected = profile
        .runtime
        .extensions()
        .stage(child.archive_bytes().to_vec())
        .unwrap();
    profile.enable(&selected);
    selected
}

fn start(profile: &ServiceProfile, lease: &ExtensionLease, key: &ContractKey, input: &str) -> PublishedServiceCall {
    let method = profile
        .runtime
        .resolve_published_service_method(lease, key, &"probe".parse().unwrap())
        .unwrap()
        .unwrap();
    profile
        .runtime
        .start_published_service_method(&method, &serde_json::to_vec(input).unwrap())
        .unwrap()
}

#[test]
fn explicit_choices_reject_replay_substitution_and_silent_local_defaults() {
    let (profile, lease, key, _, _) = setup();
    install_child(&profile, "studio.linear", "x=>x*3");
    assert_eq!(start(&profile, &lease, &key, "retain").wait().unwrap(), "21");
    for (name, code) in [
        ("replay", DiagnosticCode::Unavailable),
        ("ignore", DiagnosticCode::Rejected),
        ("unknown", DiagnosticCode::PermissionDenied),
        ("substitute", DiagnosticCode::PermissionDenied),
    ] {
        let error = start(&profile, &lease, &key, name).wait().unwrap_err();
        assert_eq!(error.code, code, "{name}: {error:?}");
    }
    assert_eq!(start(&profile, &lease, &key, "first").wait().unwrap(), "21");
}

#[test]
fn child_inputs_must_be_unique_declared_and_exclusive_to_the_handler() {
    let artifact = provider(json!("Test"), 2);
    for case in ["duplicate", "missing", "mode"] {
        let mut manifest = artifact.manifest().clone();
        let entry = &mut manifest.contributes[0];
        match case {
            "duplicate" => entry.children.push(entry.children[0].clone()),
            "missing" => entry.children[0].contract = "studio.unknown.scale@1".parse().unwrap(),
            _ => {
                let mut other = entry.clone();
                other.id = "plain".parse().unwrap();
                other.children.clear();
                manifest.contributes.push(other);
            }
        }
        let error = manifest.check(Default::default()).unwrap_err();
        assert_eq!(error.code, DiagnosticCode::InvalidPackage, "{case}: {error:?}");
    }
}

#[test]
fn same_label_choices_are_exact_and_deterministic_on_cold_workers() {
    let mut outputs = Vec::new();
    for reverse in [false, true] {
        let (profile, lease, key, _, _) = setup();
        let mut providers = [("studio.linear", "x=>x*2"), ("studio.twice", "x=>x*3")];
        if reverse {
            providers.reverse()
        }
        for (id, handler) in providers {
            install_child(&profile, id, handler);
        }
        for (input, expected) in [("first", "14"), ("second", "21")] {
            let result = start(&profile, &lease, &key, input).wait().unwrap();
            assert_eq!(result, expected);
            outputs.push(crate::extensions::canonical_bytes(&result).unwrap());
        }
        for (input, code) in [
            ("cross", DiagnosticCode::Unavailable),
            ("duplicate", DiagnosticCode::InvalidPayload),
        ] {
            assert_eq!(start(&profile, &lease, &key, input).wait().unwrap_err().code, code);
        }
    }
    assert_eq!(outputs[..2], outputs[2..]);
}

#[test]
fn child_failures_keep_the_complete_route_and_never_switch_providers() {
    for (handler, input, code) in [
        ("x=>101", "first", DiagnosticCode::InvalidPayload),
        ("cycle", "first", DiagnosticCode::Cycle),
        ("x=>x", "fanout", DiagnosticCode::Deferred),
        ("x=>{while(true){}}", "first", DiagnosticCode::Timeout),
    ] {
        let (profile, lease, key, _, _) = setup();
        install_child(&profile, "studio.linear", handler);
        let issue = start(&profile, &lease, &key, input).wait().unwrap_err();
        assert_eq!(issue.code, code, "{handler}: {issue:?}");
        let mut path = vec!["studio.paint", "studio.tint", "studio.linear"];
        if handler == "cycle" {
            path.push("studio.paint")
        }
        assert_eq!(
            issue
                .details
                .dependency_chain
                .iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>(),
            path,
            "{handler}: {issue:?}"
        );
        assert_eq!(profile.runtime.history_state().unwrap().undo_len, 0);
    }
}

#[test]
fn shared_wall_deadline_identifies_the_blocked_child() {
    let (profile, lease, key, _, _) = setup();
    install_child(&profile, "studio.linear", "x=>x*3");
    let (entered, release) = profile.hold_next_provider_reply();
    let pending = start(&profile, &lease, &key, "first");
    entered.recv_timeout(WAIT).unwrap();
    let error = pending.wait().unwrap_err();
    release.send(()).unwrap();
    assert_eq!(error.code, DiagnosticCode::Timeout, "{error:?}");
    assert_eq!(
        error.details.dependency_chain,
        ["studio.paint", "studio.tint", "studio.linear"].map(|s| s.parse().unwrap()),
        "{error:?}"
    );
}

#[test]
fn dropping_the_caller_while_the_child_is_running_discards_the_reply() {
    let (profile, lease, key, _, _) = setup();
    install_child(&profile, "studio.linear", "x=>x*3");
    let (entered, release) = profile.hold_next_provider_reply();
    let pending = start(&profile, &lease, &key, "first");
    entered.recv_timeout(WAIT).unwrap();
    assert_eq!(pending.decision_trace().len(), 2);
    drop(pending);
    release.send(()).unwrap();
    assert_eq!(start(&profile, &lease, &key, "first").wait().unwrap(), "21");
}
