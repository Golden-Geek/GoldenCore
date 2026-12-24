use super::*;
use crate::extensions::{ContentDigest, ai::GenerationSession};

const RULE: &str = "studio.paint.rule@1";
const SCRIPT: &[u8] = br#"export default {activate(ctx) {
  const key = "studio.paint.rule@1";
  ctx.services.bind("preflight", (input,{features})=>{
    const [entry] = features.catalog(key);
    const route = {handle:"r1", contract:key, implementation:entry.implementation, revision:entry.revision};
    if(input==="wrong") route.revision = "0".repeat(64);
    if(input==="foreign") route.contract = "studio.other.rule@1";
    return {request:{alias:"r1",summary:entry.descriptor.label}, routes: input==="repeat"?[route,route]:[route]};
  });
  ctx.services.bind("prepare", ({alias,summary})=>({instructions:"Pick a rule",input:alias+" "+summary}));
  ctx.services.bind("finish", value=>value.alias);
  ctx.services.bind("compose-generation", async ({request,result},{features})=>{
    if (request.alias !== result) throw new Error("alias mismatch");
    return request.summary + ":" + await features.invokeApproved(key,result,7);
  });
}}"#;

fn setup() -> (
    ServiceProfile,
    ExtensionLease,
    ContractKey,
    PackageSelection,
    PermissionScope,
) {
    let profile = ServiceProfile::new();
    let (_, key) = install_configured(
        &profile,
        "studio.paint",
        true,
        json!({"kind":"record","fields":[{"name":"alias","schema":{"kind":"string","maxBytes":16}}]}),
        SCRIPT,
        |manifest| {
            let text = json!({"kind":"string","maxBytes":128});
            let number = json!({"root":{"kind":"integer","min":0,"max":100}});
            let request =
                json!({"kind":"record","fields":[{"name":"alias","schema":text},{"name":"summary","schema":text}]});
            let route = json!({"kind":"record","fields":[
                {"name":"handle","schema":text},{"name":"contract","schema":text},
                {"name":"implementation","schema":text},{"name":"revision","schema":text}
            ]});
            manifest["publishes"] = json!([{
                "owner":"studio.paint","key":RULE,"minor":1,"documentation":"Map a color intensity.",
                "input":number,"output":number,"contribution":{"root":{"kind":"record","fields":[{"name":"label","schema":text}]}},
                "participation":["provide"],"cardinality":"single","selection":"none","classes":["quickJs"],
                "permissions":[],"budget":{"maxInputBytes":64,"maxOutputBytes":64,"timeoutMs":500},
                "fallback":"rejectInvocation","preparation":"prepare","retirement":"cancel"
            }]);
            add_method(manifest, "preflight", text.clone());
            let methods = &mut manifest["publishesServices"][0]["methods"];
            methods[0]["input"]["root"] = request.clone();
            methods[2]["output"]["root"] = json!({"kind":"record","fields":[
                {"name":"request","schema":request},{"name":"routes","schema":{"kind":"list","maxItems":4,"item":route}}
            ]});
            add_method(
                manifest,
                "compose-generation",
                json!({"kind":"record","fields":[
                    {"name":"request","schema":request},{"name":"result","schema":text}
                ]}),
            );
        },
    );
    let (selection, scope) = stage_provider(&profile, 2);
    profile.enable(&selection);
    let lease = profile
        .runtime
        .extension_registry()
        .lease(&"studio.paint".parse().unwrap())
        .unwrap();
    (profile, lease, key, selection, scope)
}

fn provider(label: serde_json::Value, factor: i32) -> PackageArtifact {
    let permission = json!({"kind":"file","scope":"palette"});
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1,"id":"studio.tint","version":"1.0.0","name":"Tint",
        "dependencies":[{"id":"studio.paint","range":"^1"}],
        "publishes":[{"owner":"studio.tint","key":"studio.tint.scale@1","minor":0,
            "documentation":"Scale a channel.",
            "input":{"root":{"kind":"integer","min":0,"max":100}},
            "output":{"root":{"kind":"integer","min":0,"max":100}},
            "participation":["provide"],"cardinality":"single","selection":"none","classes":["quickJs"],
            "permissions":[],"budget":{"maxInputBytes":64,"maxOutputBytes":64,"timeoutMs":500},
            "fallback":"rejectInvocation","preparation":"prepare","retirement":"cancel"}],
        "requires":[{"id":"studio.paint.rule","owner":"studio.paint","major":1}],
        "permissions":[{"kind":"file","scope":"palette","required":false}],
        "contributes":[{"id":"bright","kind":"provide","contract":"studio.paint.rule","major":1,
            "handler":"bright","permissions":[permission],"data":{"label":label}}],
        "behavior":"behavior.js"
    }))
    .unwrap();
    let source = format!("export default {{activate(ctx){{ctx.features.bind('bright',value=>value*{factor});}}}}");
    PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), source.into_bytes())].into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn stage_provider(profile: &ServiceProfile, factor: i32) -> (PackageSelection, PermissionScope) {
    let artifact = provider(json!("Double"), factor);
    let selected = profile
        .runtime
        .extensions()
        .stage(artifact.archive_bytes().to_vec())
        .unwrap();
    let scope = PermissionScope::from(&artifact.manifest().permissions[0]);
    profile.store.set_grant(&artifact, &scope, true).unwrap();
    (selected, scope)
}

#[test]
fn malformed_metadata_is_rejected_at_the_contributor_even_when_its_grant_is_missing() {
    let (profile, lease, _, _, _) = setup();
    let manager = profile.runtime.extensions();
    let invalid = provider(json!(42), 2);
    let replacement = manager.stage(invalid.archive_bytes().to_vec()).unwrap();
    let issue = manager
        .apply(ExtensionChange::Update { selection: replacement })
        .unwrap_err();
    assert_eq!(issue.package.as_ref(), Some(&invalid.manifest().id));
    assert_eq!(issue.code, DiagnosticCode::InvalidPayload, "{issue}");
    assert_eq!(issue.details.path, "/contributes/bright/data/label");
    let entries = profile
        .runtime
        .provider_catalog(&lease, &RULE.parse().unwrap())
        .unwrap();
    assert_eq!(entries[0].descriptor, Some(json!({"label":"Double"})));
    let mut manifest = invalid.manifest().clone();
    for data in [json!({"label":"a".repeat(16 * 1024)}), json!({"label":vec![1;4096]})] {
        manifest.contributes[0].data = Some(data);
        let issue = manifest.check(Default::default()).unwrap_err();
        assert_eq!(issue.details.path, "/contributes/bright/data");
    }
    manifest.contributes[0].data = None;
    manifest.contributes.push(manifest.contributes[0].clone());
    assert!(manifest.check(Default::default()).is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn preflight_capacity_returns_on_drop_and_a_review_alone_cannot_commit() {
    let (profile, lease, key, _, _) = setup();
    let runtime = &profile.runtime;
    let mut held = Vec::new();
    for _ in 0..16 {
        held.push(
            runtime
                .preflight_generation(&lease, &key, br#""choose""#)
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        runtime
            .preflight_generation(&lease, &key, br#""choose""#)
            .await
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Busy
    );
    drop(held);
    let preview = runtime
        .preflight_generation(&lease, &key, br#""choose""#)
        .await
        .unwrap();
    assert!(matches!(
        runtime.apply_generation(preview, edit(&profile, "not generated")),
        Err(ApplicationError::Extension(_))
    ));
    assert_eq!(runtime.history_state().unwrap().undo_len, 0);
}

fn edit(profile: &ServiceProfile, label: &str) -> UiEditIntent {
    UiEditIntent::PatchMeta {
        node: profile.runtime.capture_app(|engine| engine.root).unwrap(),
        patch: crate::node::NodeMetaPatch {
            label: Some(label.into()),
            ..Default::default()
        }
        .into(),
    }
}

async fn generate(profile: &ServiceProfile, session: &mut GenerationSession) {
    let result = profile
        .runtime
        .generate_approved(session, &[], |request, _, _| async move {
            assert_eq!(request.prompt.input, "r1 Double");
            assert_eq!(request.prompt.instructions, "Pick a rule");
            Ok((
                r#"{"alias":"r1"}"#.into(),
                Usage {
                    input_tokens: 3,
                    output_tokens: 1,
                },
            ))
        })
        .await
        .unwrap();
    assert_eq!(result.output, "Double:14");
}

#[tokio::test(flavor = "current_thread")]
async fn reviewed_request_survives_retries_and_baked_history_survives_retirement() {
    let (profile, lease, key, selection, _) = setup();
    let runtime = &profile.runtime;
    let mut session = runtime
        .preflight_generation(&lease, &key, br#"  "choose" "#)
        .await
        .unwrap();
    assert_eq!(session.input_digest(), ContentDigest::hash(br#""choose""#));
    assert_eq!(session.request(), br#"{"alias":"r1","summary":"Double"}"#);
    let entries = runtime.provider_catalog(&lease, &RULE.parse().unwrap()).unwrap();
    assert_eq!(session.routes().next().unwrap().revision, entries[0].revision);
    assert!(session.used_routes().is_empty());
    for _ in 0..2 {
        generate(&profile, &mut session).await;
        assert_eq!(session.used_routes(), session.routes().cloned().collect::<Vec<_>>());
    }
    let before = runtime.history_state().unwrap();
    let receipt = runtime.apply_generation(session, edit(&profile, "Double:14")).unwrap();
    assert!(receipt.acknowledgement.success, "{:?}", receipt.acknowledgement);
    assert_eq!(runtime.history_state().unwrap().undo_len, before.undo_len + 1);
    runtime.extensions().remove(&selection.package).unwrap();
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Undo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::Redo, None)
            .unwrap()
            .acknowledgement
            .success
    );
    assert_eq!(
        runtime.history_state().unwrap().current_history_state_id,
        receipt.acknowledgement.history.current_history_state_id
    );
}

#[tokio::test(flavor = "current_thread")]
async fn retirement_of_a_child_provider_invalidates_review_even_when_the_parent_stays_live() {
    let (profile, lease, key, parent, _) = setup();
    let runtime = &profile.runtime;
    let child = PackageArtifact::pack(serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1,"id":"studio.linear","version":"1.0.0","name":"Linear",
        "dependencies":[{"id":"studio.tint","range":"^1"}],
        "requires":[{"id":"studio.tint.scale","owner":"studio.tint","major":1}],
        "contributes":[{"id":"linear","kind":"provide","contract":"studio.tint.scale","major":1,"handler":"linear"}],
        "behavior":"behavior.js"
    })).unwrap(),[("behavior.js".parse().unwrap(),b"export default {activate(ctx){ctx.features.bind('linear',x=>x)}}".to_vec())].into(),ArchiveLimits::default()).unwrap();
    let manager = runtime.extensions();
    let selected = manager.stage(child.archive_bytes().to_vec()).unwrap();
    profile.enable(&selected);
    let current = manager.status().active[&parent.package].clone();
    let registry = runtime.extension_registry();
    let parent_lease = registry.lease(&parent.package).unwrap();
    let scale = "studio.tint.scale@1".parse().unwrap();
    assert_eq!(runtime.provider_catalog(&parent_lease, &scale).unwrap().len(), 1);
    assert_eq!(
        runtime.provider_catalog(&lease, &scale).unwrap_err().code,
        DiagnosticCode::PermissionDenied
    );
    let mut preview = runtime
        .preflight_generation(&lease, &key, br#""choose""#)
        .await
        .unwrap();
    generate(&profile, &mut preview).await;
    manager.remove(&selected.package).unwrap();
    assert_eq!(manager.status().active[&parent.package], current);
    assert!(runtime.provider_catalog(&parent_lease, &scale).unwrap().is_empty());
    let history = runtime.history_state().unwrap();
    assert!(matches!(runtime.apply_generation(preview,edit(&profile,"stale")),
        Err(ApplicationError::Extension(issue)) if issue.code == DiagnosticCode::StaleRoute));
    assert_eq!(runtime.history_state().unwrap(), history);
}

#[tokio::test(flavor = "current_thread")]
async fn stale_routes_cannot_write_after_same_version_rebuild_revocation_removal_or_project_changes() {
    for case in ["rebuild", "revoke", "remove", "switch", "edit"] {
        let (profile, lease, key, selection, scope) = setup();
        let runtime = &profile.runtime;
        let manager = runtime.extensions();
        let mut session = runtime
            .preflight_generation(&lease, &key, br#""choose""#)
            .await
            .unwrap();
        generate(&profile, &mut session).await;
        match case {
            "rebuild" => {
                let (replacement, _) = stage_provider(&profile, 3);
                assert_ne!(replacement.digest, selection.digest);
                manager
                    .apply(ExtensionChange::Update { selection: replacement })
                    .unwrap();
            }
            "revoke" => {
                manager.revoke_grant(&selection, &scope).unwrap();
                assert!(
                    runtime
                        .provider_catalog(&lease, &RULE.parse().unwrap())
                        .unwrap()
                        .is_empty()
                );
            }
            "remove" => {
                manager.remove(&selection.package).unwrap();
            }
            "switch" => {
                runtime
                    .replace_project(ProjectReplacement {
                        engine: Engine::new(crate::node::Folder::new("other").into()),
                        project_file: UiProjectFileSpec::default(),
                        reason: "change project".into(),
                        recover: false,
                    })
                    .unwrap();
            }
            _ => {
                assert!(
                    runtime
                        .apply_ui_transaction(edit(&profile, "changed"), None)
                        .unwrap()
                        .acknowledgement
                        .success
                );
            }
        }
        let history = runtime.history_state().unwrap();
        let Err(ApplicationError::Extension(issue)) = runtime.apply_generation(session, edit(&profile, "stale")) else {
            panic!("expected stale route for {case}")
        };
        assert_eq!(issue.code, DiagnosticCode::StaleRoute, "{case}");
        assert!(issue.details.recovery.is_some());
        assert_eq!(runtime.history_state().unwrap(), history);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn scoped_preflight_rejects_bad_choices_and_cancels_pending_transport() {
    let (profile, lease, key, selection, scope) = setup();
    let runtime = &profile.runtime;
    for input in ["wrong", "repeat", "foreign"] {
        assert!(
            runtime
                .preflight_generation(&lease, &key, &serde_json::to_vec(input).unwrap())
                .await
                .is_err()
        );
    }
    assert!(
        runtime
            .generate_with(&lease, &key, b"{}", |_| async { panic!("unreviewed dispatch") })
            .await
            .is_err()
    );
    for revoke in [false, true] {
        let mut session = runtime
            .preflight_generation(&lease, &key, br#""choose""#)
            .await
            .unwrap();
        let cancel = session.cancellation();
        let (selection, scope) = (&selection, &scope);
        let result = tokio::time::timeout(
            WAIT,
            runtime.generate_approved(&mut session, &[], |_, _, _| async move {
                if revoke {
                    runtime.extensions().revoke_grant(selection, scope).unwrap();
                } else {
                    cancel.cancel();
                }
                std::future::pending().await
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            result.unwrap_err().code,
            if revoke {
                DiagnosticCode::StaleRoute
            } else {
                DiagnosticCode::Cancelled
            }
        );
    }
}
