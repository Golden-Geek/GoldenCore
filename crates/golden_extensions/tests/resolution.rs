use std::collections::BTreeMap;

use golden_extensions::*;
use serde_json::{Value, json};
use uuid::Uuid;

const SCRIPT: &[u8] = include_bytes!("fixtures/level-package/behavior.js");

fn host() -> HostDescription {
    let mut host: HostDescription = serde_json::from_str(include_str!("fixtures/level-host.json")).unwrap();
    let transform = &mut host.contracts[0].descriptor;
    transform
        .participation
        .extend([Participation::Modify, Participation::Replace]);
    transform.fallback = FallbackPolicy::UseBuiltIn;
    host
}

fn id(text: &str) -> PackageId {
    text.parse().unwrap()
}

fn key() -> ContractKey {
    "fixture.level.transform@1".parse().unwrap()
}

fn implementation(name: &str) -> ImplementationKey {
    ImplementationKey {
        contract: key(),
        implementation: name.parse().unwrap(),
    }
}

fn package(name: &str, version: &str, overrides: Value) -> PackageArtifact {
    let mut manifest = json!({
        "format": "golden.package/1", "sdkAbi": 1, "id": name, "name": name, "version": version,
    });
    manifest
        .as_object_mut()
        .unwrap()
        .extend(overrides.as_object().unwrap().clone());
    let mut files = BTreeMap::new();
    if manifest["publishesServices"]
        .as_array()
        .is_some_and(|services| !services.is_empty())
        || manifest["contributes"]
            .as_array()
            .is_some_and(|contributions| contributions.iter().any(|entry| entry["handler"].is_string()))
    {
        manifest["behavior"] = json!("behavior.js");
        files.insert("behavior.js".parse().unwrap(), SCRIPT.to_vec());
    }
    PackageArtifact::pack(
        serde_json::from_value(manifest).unwrap(),
        files,
        ArchiveLimits::default(),
    )
    .unwrap()
}

fn palette_service() -> Value {
    json!({
        "owner": "studio.palette", "key": "studio.palette.lookup@1", "minor": 2,
        "effect": "readOnly", "cancellation": "cancel", "methods": [{
            "id": "color", "handler": "lookup-color", "scope": "palette-read",
            "input": {"root": {"kind": "string", "maxBytes": 32}},
            "output": {"root": {"kind": "integer", "min": 0, "max": 16777215}},
            "budget": {"maxInputBytes": 40, "maxOutputBytes": 8, "timeoutMs": 100}
        }]
    })
}

fn palette_consumer(name: &str, optional: bool, minor: u32, method: &str) -> PackageArtifact {
    package(
        name,
        "1.0.0",
        json!({
            "dependencies": [{"id": "studio.palette", "range": "^1", "optional": optional}],
            "permissions": [{"kind": "service", "scope": "palette-read", "required": false}],
            "usesServices": [{"owner": "studio.palette", "key": "studio.palette.lookup@1", "minMinor": minor, "optional": optional, "methods": [method]}]
        }),
    )
}

#[test]
fn read_only_service_bindings_follow_compatible_exact_publisher_revisions() {
    let c = palette_consumer("studio.optional", true, 2, "color");
    let b = palette_consumer("studio.required", false, 2, "color");
    let a = package(
        "studio.palette",
        "1.0.0",
        json!({"publishesServices": [palette_service()]}),
    );
    let artifacts = [c, b, a];
    let selections = enabled(&artifacts);
    let grants = GrantSet::default();
    let palette = "studio.palette.lookup@1".parse().unwrap();

    let absent = resolve(&host(), &artifacts, &selections[..2], &grants);
    assert!(absent.blocked.contains(&id("studio.required")));
    assert!(
        absent.active[&id("studio.optional")]
            .service_binding(&palette)
            .unwrap()
            .target
            .is_none()
    );

    let present = resolve(&host(), &artifacts, &selections, &grants);
    assert_eq!(&present.prepare_order[0], &id("studio.palette"));
    assert_eq!(present.service(&palette).unwrap().publisher, selections[2]);
    assert!(present.active[&id("studio.palette")].bindings.is_empty());
    for selection in &selections[..2] {
        let package = &present.active[&selection.package];
        assert_eq!(
            package.service_binding(&palette).unwrap().target,
            Some(BindingTarget::Package {
                selection: selections[2].clone()
            })
        );
        // A compatible descriptor and an admitted dependency grant no call authority.
        assert!(package.grants.is_empty());
    }
    assert_eq!(present.impact_from(&absent).prepare, present.prepare_order);

    let incompatible = [
        palette_consumer("studio.optional", true, 3, "color"),
        palette_consumer("studio.required", false, 2, "missing"),
        artifacts[2].clone(),
    ];
    let plan = resolve(&host(), &incompatible, &enabled(&incompatible), &grants);
    assert!(plan.blocked.contains(&id("studio.required")));
    assert!(
        plan.active[&id("studio.optional")]
            .service_binding(&palette)
            .unwrap()
            .target
            .is_none()
    );
    assert!(
        plan.diagnostics
            .iter()
            .any(|entry| entry.details.path == "/usesServices" && entry.message.contains("no method"))
    );
}

#[test]
fn service_manifest_rejects_authority_schemas_ambiguous_methods_and_foreign_claims() {
    let a = package(
        "studio.palette",
        "1.0.0",
        json!({"publishesServices": [palette_service()]}),
    );
    for (field, invalid, path) in [
        (
            "owner",
            json!("studio.foreign"),
            "/publishesServices/studio.palette.lookup@1",
        ),
        ("methods", json!([]), "/publishesServices/studio.palette.lookup@1"),
        (
            "methods",
            json!([palette_service()["methods"][0], palette_service()["methods"][0]]),
            "/publishesServices/studio.palette.lookup@1/methods/color",
        ),
    ] {
        let mut service = palette_service();
        service[field] = invalid;
        let mut manifest = a.manifest().clone();
        manifest.publishes_services = vec![serde_json::from_value(service).unwrap()];
        assert_eq!(manifest.check(SchemaLimits::default()).unwrap_err().details.path, path);
    }
    let mut service = palette_service();
    service["methods"][0]["output"] = json!({"root": {"kind": "named", "id": "pointer"}, "definitions": [{"id": "pointer", "schema": {"kind": "reference"}}]});
    let mut manifest = a.manifest().clone();
    manifest.publishes_services = vec![serde_json::from_value(service).unwrap()];
    assert!(
        manifest
            .check(SchemaLimits::default())
            .unwrap_err()
            .message
            .contains("cannot carry")
    );
}

fn enabled(artifacts: &[PackageArtifact]) -> Vec<PackageSelection> {
    artifacts
        .iter()
        .map(|artifact| PackageSelection::from(artifact))
        .collect()
}

fn resolve(
    host: &HostDescription,
    installed: &[PackageArtifact],
    selections: &[PackageSelection],
    grants: &GrantSet,
) -> ResolutionPlan {
    resolve_extensions(ResolutionInput {
        host,
        installed,
        enabled: selections,
        grants,
        development: &[],
        builtins: &[implementation("fixture.core:identity")],
        modifiers: &[],
    })
    .unwrap()
}

#[test]
fn required_cycles_report_paths_and_block_only_required_dependents() {
    let installed = [
        package(
            "test.first",
            "1.0.0",
            json!({"dependencies":[{"id":"test.second","range":"^1"}]}),
        ),
        package(
            "test.second",
            "1.0.0",
            json!({"dependencies":[{"id":"test.first","range":"^1"}]}),
        ),
        package(
            "test.blocked",
            "1.0.0",
            json!({"dependencies":[{"id":"test.second","range":"^1"}]}),
        ),
        package(
            "test.healthy",
            "1.0.0",
            json!({"dependencies":[{"id":"test.second","range":"^1","optional":true}]}),
        ),
    ];
    let plan = resolve(&host(), &installed, &enabled(&installed), &GrantSet::default());
    assert_eq!(plan.prepare_order, [id("test.healthy")]);
    assert_eq!(
        plan.blocked,
        [id("test.first"), id("test.second"), id("test.blocked")].into()
    );
    let cycle = plan
        .diagnostics
        .iter()
        .find(|error| error.code == DiagnosticCode::Cycle && error.package == Some(id("test.first")))
        .unwrap();
    assert_eq!(
        cycle.details.dependency_chain,
        [id("test.first"), id("test.second"), id("test.first")]
    );
    let downstream = plan
        .diagnostics
        .iter()
        .find(|error| error.package == Some(id("test.blocked")) && error.code == DiagnosticCode::DependencyMissing)
        .unwrap();
    assert_eq!(
        downstream.details.dependency_chain,
        [id("test.blocked"), id("test.second")]
    );
    assert!(
        plan.active[&id("test.healthy")]
            .bindings
            .iter()
            .any(|entry| entry.target.is_none() && !entry.required)
    );
}

#[test]
fn self_cycles_duplicate_selections_and_missing_exact_revisions_are_explicit() {
    let installed = [
        package(
            "test.selfreq",
            "1.0.0",
            json!({"dependencies":[{"id":"test.selfreq","range":"^1"}]}),
        ),
        package(
            "test.selfopt",
            "1.0.0",
            json!({"dependencies":[{"id":"test.selfopt","range":"^1","optional":true}]}),
        ),
        package("test.duplicate", "1.0.0", json!({})),
        package("test.duplicate", "2.0.0", json!({})),
        package("test.unavailable", "1.0.0", json!({})),
    ];
    let mut selections = enabled(&installed);
    selections[4].digest = ContentDigest::hash(b"uninstalled archive");
    let plan = resolve(&host(), &installed, &selections, &GrantSet::default());
    assert_eq!(plan.prepare_order, [id("test.selfopt")]);
    assert_eq!(
        plan.blocked,
        [id("test.selfreq"), id("test.duplicate"), id("test.unavailable")].into()
    );
    for package in ["test.selfreq", "test.selfopt"] {
        let cycles: Vec<_> = plan
            .diagnostics
            .iter()
            .filter(|error| error.code == DiagnosticCode::Cycle && error.package == Some(id(package)))
            .collect();
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].details.dependency_chain, [id(package), id(package)]);
    }
    assert_eq!(plan.desired[&id("test.unavailable")].digest, selections[4].digest);
}

#[test]
fn optional_cycles_and_tied_prepare_order_have_identical_permuted_results() {
    let artifacts = vec![
        package(
            "test.alpha",
            "2.0.0",
            json!({"dependencies":[
                {"id":"test.beta","range":"^1","optional":true},{"id":"test.absent","range":"^1","optional":true}
            ]}),
        ),
        package(
            "test.beta",
            "1.0.0",
            json!({"dependencies":[{"id":"test.alpha","range":"^2","optional":true}]}),
        ),
        package("test.extra", "1.0.0", json!({})),
        package("test.alpha", "1.0.0", json!({})),
    ];
    let choices = enabled(&artifacts[..3]);
    let baseline = resolve(&host(), &artifacts, &choices, &GrantSet::default());
    let canonical = serde_json::to_value(&baseline).unwrap();
    assert_eq!(
        baseline.prepare_order,
        [id("test.beta"), id("test.alpha"), id("test.extra")]
    );
    assert_eq!(
        baseline.retire_order,
        [id("test.extra"), id("test.alpha"), id("test.beta")]
    );
    let dropped = baseline
        .diagnostics
        .iter()
        .find(|entry| entry.code == DiagnosticCode::Cycle)
        .unwrap();
    assert_eq!(
        dropped.details.dependency_chain,
        [id("test.beta"), id("test.alpha"), id("test.beta")]
    );
    assert!(
        baseline.active[&id("test.beta")]
            .bindings
            .iter()
            .any(|edge| edge.target.is_none())
    );
    assert_eq!(
        baseline.active[&id("test.alpha")].selection.digest,
        artifacts[0].digest()
    );
    for installed in [
        [3, 1, 0, 2],
        [0, 3, 1, 2],
        [1, 0, 2, 3],
        [3, 2, 0, 1],
        [1, 3, 0, 2],
        [2, 3, 1, 0],
        [1, 2, 3, 0],
        [2, 0, 3, 1],
        [3, 0, 2, 1],
        [0, 2, 1, 3],
    ] {
        let shuffled = installed.map(|index| artifacts[index].clone());
        for enabled in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            let selections = enabled.map(|index| choices[index].clone());
            assert_eq!(
                serde_json::to_value(resolve(&host(), &shuffled, &selections, &GrantSet::default())).unwrap(),
                canonical,
                "installed {installed:?}, enabled {enabled:?}",
            );
        }
    }
    let mut reordered_manifest = serde_json::to_value(artifacts[0].manifest()).unwrap();
    reordered_manifest["dependencies"].as_array_mut().unwrap().reverse();
    let reordered = PackageArtifact::pack(
        serde_json::from_value(reordered_manifest).unwrap(),
        BTreeMap::new(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let shuffled = vec![reordered, artifacts[1].clone(), artifacts[2].clone()];
    let reordered_plan = resolve(&host(), &shuffled, &enabled(&shuffled), &GrantSet::default());
    assert_eq!(reordered_plan.prepare_order, baseline.prepare_order);
    assert_eq!(reordered_plan.diagnostics, baseline.diagnostics);
}

#[test]
fn publishing_adds_only_a_consumer_edge_and_duplicate_owners_fail_closed() {
    let host = host();
    let mut feature = host.contracts[0].descriptor.clone();
    feature.owner = "test.publisher".parse().unwrap();
    feature.key = "test.publisher.child.transform@1".parse().unwrap();
    feature.default_implementation = None;
    feature.fallback = FallbackPolicy::RejectInvocation;
    let owner = package("test.publisher", "1.0.0", json!({"publishes":[feature]}));
    let consumer = package(
        "test.consumer",
        "1.0.0",
        json!({
            "dependencies":[{"id":"test.publisher","range":"^1","optional":true}],
            "optional":[{"id":"test.publisher.child.transform","major":1,"owner":"test.publisher"}],
            "contributes":[{
                "id":"double","contract":"test.publisher.child.transform","major":1,"kind":"provide","handler":"double",
                "gatedBy":{"id":"test.publisher.child.transform","major":1}
            }]
        }),
    );
    let healthy = package("test.healthy", "1.0.0", json!({}));
    let installed = [owner.clone(), consumer.clone(), healthy.clone()];
    let plan = resolve(&host, &installed, &enabled(&installed), &GrantSet::default());
    assert!(plan.active[&id("test.publisher")].bindings.is_empty());
    assert_eq!(
        plan.active[&id("test.consumer")]
            .bindings
            .iter()
            .filter(|binding| binding.target.is_some())
            .count(),
        2
    );
    assert_eq!(
        plan.required_disable(&[id("test.publisher")].into()),
        [id("test.publisher")]
    );

    feature.owner = "test.publisher.child".parse().unwrap();
    let competing = package("test.publisher.child", "1.0.0", json!({"publishes":[feature]}));
    let conflict = [owner, consumer, healthy, competing];
    let plan = resolve(&host, &conflict, &enabled(&conflict), &GrantSet::default());
    assert_eq!(plan.blocked, [id("test.publisher"), id("test.publisher.child")].into());
    assert_eq!(plan.prepare_order, [id("test.consumer"), id("test.healthy")]);
    assert_eq!(
        plan.active[&id("test.consumer")].denied_contributions,
        ["double".parse().unwrap()].into()
    );
    assert_eq!(
        plan.diagnostics
            .iter()
            .filter(|entry| entry.code == DiagnosticCode::Conflict)
            .count(),
        2
    );
}

#[test]
fn updates_prepare_transitive_consumers_and_explicit_disable_uses_only_required_edges() {
    let owner = package("test.owner", "1.0.0", json!({}));
    let updated = package("test.owner", "1.1.0", json!({}));
    let required = package(
        "test.required",
        "1.0.0",
        json!({"dependencies":[{"id":"test.owner","range":"^1"}]}),
    );
    let optional = package(
        "test.optional",
        "1.0.0",
        json!({"dependencies":[{"id":"test.required","range":"^1","optional":true}]}),
    );
    let independent = package("test.independent", "1.0.0", json!({}));
    let installed = [owner.clone(), required.clone(), optional.clone(), independent.clone()];
    let previous = resolve(&host(), &installed, &enabled(&installed), &GrantSet::default());
    let installed = [updated, required, optional, independent];
    let next = resolve(&host(), &installed, &enabled(&installed), &GrantSet::default());
    next.check_update_from(&previous, &[id("test.owner")].into()).unwrap();
    let impact = next.impact_from(&previous);
    assert_eq!(
        impact.prepare,
        [id("test.owner"), id("test.required"), id("test.optional")]
    );
    assert_eq!(
        impact.retire,
        [id("test.optional"), id("test.required"), id("test.owner")]
    );
    assert_eq!(
        previous.required_disable(&[id("test.owner")].into()),
        [id("test.required"), id("test.owner")]
    );

    let enabled = enabled(&installed[1..]);
    let disabled = resolve(&host(), &installed, &enabled, &GrantSet::default());
    assert_eq!(disabled.impact_from(&next).prepare, [id("test.optional")]);
    assert_eq!(
        disabled.desired,
        enabled
            .into_iter()
            .map(|selection| (selection.package.clone(), selection))
            .collect::<BTreeMap<_, _>>()
    );
    let incompatible = [
        package("test.owner", "2.0.0", json!({})),
        installed[1].clone(),
        installed[2].clone(),
        installed[3].clone(),
    ];
    let rejected = resolve(
        &host(),
        &incompatible,
        &self::enabled(&incompatible),
        &GrantSet::default(),
    );
    let error = rejected
        .check_update_from(&next, &[id("test.owner")].into())
        .unwrap_err();
    assert_eq!(error.package, Some(id("test.required")));
    assert_eq!(next.active[&id("test.owner")].selection.digest, installed[0].digest());
}

#[test]
fn development_shadow_has_separate_approvals_and_exact_disconnect() {
    let artifact = package(
        "test.local",
        "1.0.0",
        json!({"permissions":[{"kind":"projectRead","scope":"level","required":true}]}),
    );
    let mut grants = GrantSet::default();
    let permission = PermissionScope {
        kind: PermissionKind::ProjectRead,
        scope: "level".parse().unwrap(),
    };
    grants.set(&artifact, &permission, true).unwrap();
    let installed = [artifact];
    let selected = enabled(&installed);
    let host = host();
    let denied = GrantSet::default();
    let attachment = Uuid::from_u128(1);
    let run = |development: &[DevelopmentAttachment<'_>]| {
        resolve_extensions(ResolutionInput {
            host: &host,
            installed: &installed,
            enabled: &selected,
            grants: &grants,
            development,
            builtins: &[],
            modifiers: &[],
        })
        .unwrap()
    };
    let live = run(&[]);
    let failed = run(&[DevelopmentAttachment {
        attachment,
        artifact: &installed[0],
        grants: &denied,
    }]);
    assert!(failed.blocked.contains(&id("test.local")));
    assert!(failed.check_update_from(&live, &[id("test.local")].into()).is_err());
    assert_eq!(live.active[&id("test.local")].origin, PackageOrigin::Installed);
    let shadowed = run(&[DevelopmentAttachment {
        attachment,
        artifact: &installed[0],
        grants: &grants,
    }]);
    assert_eq!(
        shadowed.active[&id("test.local")].origin,
        PackageOrigin::Development { attachment }
    );
    assert_eq!(live.impact_from(&shadowed).prepare, [id("test.local")]);
    let invalid_edit = package(
        "test.local",
        "1.1.0",
        json!({"permissions":[{"kind":"projectRead","scope":"level","required":true}]}),
    );
    let edits = [DevelopmentAttachment {
        attachment,
        artifact: &invalid_edit,
        grants: &grants,
    }];
    assert!(
        run(&edits)
            .check_update_from(&shadowed, &[id("test.local")].into())
            .is_err()
    );
    assert!(shadowed.revoked_grants(&denied, &edits).is_empty());
    assert_eq!(shadowed.revoked_grants(&grants, &[])[0].permission, permission);
    let ambiguous = run(&[
        DevelopmentAttachment {
            attachment,
            artifact: &installed[0],
            grants: &grants,
        },
        DevelopmentAttachment {
            attachment: Uuid::from_u128(2),
            artifact: &installed[0],
            grants: &grants,
        },
    ]);
    assert!(
        ambiguous
            .diagnostics
            .iter()
            .any(|error| error.code == DiagnosticCode::Conflict)
    );
    assert_eq!(live.revoked_grants(&denied, &[])[0].permission, permission);
}

#[test]
fn selected_routes_preserve_missing_choices_and_keyed_requests_never_fall_back() {
    let alternative = package(
        "test.levels",
        "1.0.0",
        json!({
            "requires":[{"id":"fixture.level.transform","major":1}],
            "contributes":[{"id":"double","contract":"fixture.level.transform","major":1,"kind":"replace","handler":"double"}]
        }),
    );
    let catalog = [alternative];
    let host = host();
    let plan = resolve(&host, &catalog, &enabled(&catalog), &GrantSet::default());
    let wanted = implementation("test.levels:double").implementation;
    let identity = implementation("fixture.core:identity").implementation;
    assert_eq!(
        plan.choice(&key(), ChoiceRequest::Selected(None)).effective,
        Some(identity.clone())
    );
    assert_eq!(
        plan.choice(&key(), ChoiceRequest::Selected(Some(&wanted))).effective,
        Some(wanted.clone())
    );
    assert_eq!(
        plan.choice(&key(), ChoiceRequest::Keyed(&identity)).effective,
        Some(identity.clone())
    );
    let missing = resolve(&host, &catalog, &[], &GrantSet::default());
    let fallback = missing.choice(&key(), ChoiceRequest::Selected(Some(&wanted)));
    assert_eq!(fallback.requested, Some(wanted.clone()));
    assert_eq!(fallback.effective, Some(identity));
    assert_eq!(fallback.status, ChoiceStatus::Fallback);
    assert_eq!(missing.choice(&key(), ChoiceRequest::Keyed(&wanted)).effective, None);
    let mut fail_closed = host.clone();
    fail_closed.contracts[0].descriptor.fallback = FallbackPolicy::RejectInvocation;
    assert_eq!(
        resolve(&fail_closed, &catalog, &[], &GrantSet::default())
            .choice(&key(), ChoiceRequest::Selected(Some(&wanted)))
            .effective,
        None
    );
    let mut output = host.contracts[0].descriptor.clone();
    output.permissions.push(PermissionNeed {
        kind: PermissionKind::Device,
        scope: "output".parse().unwrap(),
        required: true,
    });
    assert!(output.check(SchemaLimits::default()).is_err());
}

#[test]
fn modifier_order_applies_only_enabled_individual_stages_and_reports_bad_chains() {
    let modifier = |name, before: Value, after: Value| {
        package(
            name,
            "1.0.0",
            json!({
                "requires":[{"id":"fixture.level.transform","major":1}],
                "contributes":[{
                    "id":"apply","contract":"fixture.level.transform","major":1,"kind":"modify","handler":"apply",
                    "stage":"input","before":before,"after":after
                }]
            }),
        )
    };
    let installed = [
        modifier("test.alpha", json!([{"implementation":"test.beta:apply"}]), json!([])),
        modifier("test.beta", json!([]), json!([{"implementation":"test.alpha:apply"}])),
        modifier(
            "test.gamma",
            json!([]),
            json!([{"implementation":"test.missing:apply","optional":true}]),
        ),
    ];
    let grants = GrantSet::default();
    let plan = resolve(&host(), &installed, &enabled(&installed), &grants);
    let alpha = implementation("test.alpha:apply").implementation;
    let beta = implementation("test.beta:apply").implementation;
    let gamma = implementation("test.gamma:apply").implementation;
    let selection = ModifierSelection {
        contract: key(),
        stage: ModifierStage::Input,
        scope: ModifierScope::Project,
        enabled: [alpha.clone(), beta.clone(), gamma.clone()].into(),
        user_order: vec![beta.clone()],
    };
    assert_eq!(
        plan.order_modifiers(&selection).unwrap().ordered,
        [alpha.clone(), beta.clone(), gamma.clone()]
    );
    let mut selection = selection;
    selection.user_order = vec![gamma.clone(), beta.clone()];
    assert_eq!(
        plan.order_modifiers(&selection).unwrap().ordered,
        [gamma.clone(), alpha.clone(), beta.clone()]
    );
    selection.enabled.remove(&alpha);
    assert_eq!(
        plan.order_modifiers(&selection).unwrap_err().code,
        DiagnosticCode::DependencyMissing
    );
    selection.enabled.insert(alpha.clone());
    let mut wrong_stage = selection.clone();
    wrong_stage.stage = ModifierStage::Output;
    assert_eq!(
        plan.order_modifiers(&wrong_stage).unwrap_err().code,
        DiagnosticCode::Unavailable
    );
    let mut item_host = host();
    item_host.contracts[0].descriptor.selection = SelectionScope::Item;
    let mut first = selection.clone();
    first.scope = ModifierScope::Item {
        target: Uuid::from_u128(1),
    };
    let mut second = first.clone();
    second.scope = ModifierScope::Item {
        target: Uuid::from_u128(2),
    };
    second.user_order.clear();
    let scoped = resolve_extensions(ResolutionInput {
        host: &item_host,
        installed: &installed,
        enabled: &enabled(&installed),
        grants: &grants,
        development: &[],
        builtins: &[],
        modifiers: &[second, first],
    })
    .unwrap();
    assert_eq!(
        scoped.modifiers[0].ordered,
        [gamma.clone(), alpha.clone(), beta.clone()]
    );
    assert_eq!(
        scoped.modifiers[1].ordered,
        [alpha.clone(), beta.clone(), gamma.clone()]
    );

    let cycle = [
        modifier("test.alpha", json!([]), json!([{"implementation":"test.beta:apply"}])),
        installed[1].clone(),
    ];
    selection.enabled = [alpha, beta].into();
    let invalid = resolve_extensions(ResolutionInput {
        host: &host(),
        installed: &cycle,
        enabled: &enabled(&cycle),
        grants: &grants,
        development: &[],
        builtins: &[],
        modifiers: &[selection],
    })
    .unwrap_err();
    assert_eq!(invalid.code, DiagnosticCode::Cycle);
}
