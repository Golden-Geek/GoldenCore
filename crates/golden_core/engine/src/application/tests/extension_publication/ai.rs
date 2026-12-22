use super::*;
use crate::extensions::{ContractKey, ExtensionLease, PermissionKind, ai::Usage};

fn install(
    profile: &ServiceProfile,
    owner: &str,
    grant: bool,
    schema: serde_json::Value,
    code: &[u8],
) -> (ExtensionLease, ContractKey) {
    let key = format!("{owner}.create@1");
    let text = json!({"kind":"string","maxBytes":256});
    let budget = json!({"maxInputBytes":2048,"maxOutputBytes":2048,"timeoutMs":1000});
    let manifest:PackageManifest = serde_json::from_value(json!({
        "format":"golden.package/1","sdkAbi":1,"id":owner,"version":"1.0.0","name":owner,
        "permissions":[{"kind":"service","scope":"create","required":true},
            {"kind":"aiGeneration","scope":"create","required":false}],
        "usesServices":[{"owner":owner,"key":key,"methods":["prepare","finish"]}],
        "publishesServices":[{"owner":owner,"key":key,"minor":0,"effect":"readOnly","cancellation":"cancel",
            "methods":[
                {"id":"prepare","handler":"prepare","scope":"create","input":{"root":text},
                "output":{"root":{"kind":"record","fields":[{"name":"instructions","schema":text},{"name":"input","schema":text},
                    {"name":"imageCount","schema":{"kind":"integer","min":0,"max":8},"required":false}]}},
                "budget":budget},
                {"id":"finish","handler":"finish","scope":"create","input":{"root":schema},"output":{"root":text},"budget":budget}
            ]}],
        "behavior":"behavior.js"
    })).unwrap();
    let artifact = PackageArtifact::pack(
        manifest,
        [("behavior.js".parse().unwrap(), code.to_vec())].into(),
        ArchiveLimits::default(),
    )
    .unwrap();
    let selection = profile
        .runtime
        .extensions()
        .stage(artifact.archive_bytes().to_vec())
        .unwrap();
    for permission in &artifact.manifest().permissions {
        if grant || permission.kind == PermissionKind::Service {
            profile
                .store
                .set_grant(&artifact, &PermissionScope::from(permission), true)
                .unwrap();
        }
    }
    profile.enable(&selection);
    (
        profile.runtime.extension_registry().lease(&selection.package).unwrap(),
        key.parse().unwrap(),
    )
}

fn palette(profile: &ServiceProfile, grant: bool) -> (ExtensionLease, ContractKey) {
    install(
        profile,
        "studio.palette",
        grant,
        json!({"kind":"record","fields":[
        {"name":"red","schema":{"kind":"integer","min":0,"max":255}}]}),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Red intensity",input}));
            ctx.services.bind("finish", value=>"red "+value.red);
        }}"#,
    )
}

#[tokio::test(flavor = "current_thread")]
async fn ai_two_independent_packages_use_one_host() {
    let profile = ServiceProfile::new();
    let (a, key_a) = palette(&profile, true);
    let (b, key_b) = install(
        &profile,
        "studio.words",
        true,
        json!({"kind":"record","fields":[
        {"name":"labels","schema":{"kind":"list","maxItems":4,"item":{"kind":"string","maxBytes":16}}}]}),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", subject=>({instructions:"Suggest labels",input:"For "+subject}));
            ctx.services.bind("finish", value=>value.labels.join("/"));
        }}"#,
    );
    let runtime = &profile.runtime;
    let usage = Usage {
        input_tokens: 17,
        output_tokens: 5,
    };
    let first = runtime
        .generate_with(&a, &key_a, br#""sun""#, |request| async move {
            assert_eq!(request.prompt.instructions, "Red intensity");
            assert_eq!(request.prompt.input, "sun");
            assert_eq!(request.schema["properties"]["red"]["type"], "integer");
            assert_eq!(request.schema["additionalProperties"], false);
            Ok((r#"{"red":199}"#.into(), usage))
        })
        .await
        .unwrap();
    assert_eq!(first.output, "red 199");
    assert_eq!(first.usage, usage);
    let second = runtime
        .generate_with(&b, &key_b, br#""bus""#, |request| async move {
            assert_eq!(request.prompt.input, "For bus");
            assert_eq!(request.schema["properties"]["labels"]["items"]["type"], "string");
            Ok((r#"{"labels":["road","travel"]}"#.into(), usage))
        })
        .await
        .unwrap();
    assert_eq!(second.output, "road/travel");
    assert!(
        runtime
            .generate_with(&a, &key_b, br#""x""#, |_| async { panic!("foreign publisher") })
            .await
            .is_err()
    );
    let malformed = runtime
        .generate_with(&a, &key_a, br#""x""#, |_| async {
            Ok((r#"{"red":256}"#.into(), usage))
        })
        .await
        .unwrap_err();
    assert_eq!(malformed.code, DiagnosticCode::InvalidPayload);
}

#[tokio::test(flavor = "current_thread")]
async fn ai_checks_prepared_image_count_before_transport() {
    let profile = ServiceProfile::new();
    let (lease, key) = install(
        &profile,
        "studio.review",
        true,
        json!({"kind":"record","fields":[{"name":"label","schema":{"kind":"string","maxBytes":16}}]}),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Suggest label",input,imageCount:input==="review"?1:0}));
            ctx.services.bind("finish", value=>value.label);
        }}"#,
    );
    let images = &[vec![1, 2], vec![3, 4]];
    for (input, expected) in [(br#""text""#.as_slice(), 0), (br#""review""#.as_slice(), 1)] {
        for count in 0..=2 {
            let result = profile
                .runtime
                .generate_with_images(&lease, &key, input, &images[..count], |_, actual| async move {
                    assert_eq!(count, expected, "unapproved transport");
                    assert_eq!(actual, &images[..expected]);
                    Ok((r#"{"label":"ok"}"#.into(), Usage::default()))
                })
                .await;
            if count == expected {
                assert_eq!(result.unwrap().output, "ok");
            } else {
                assert_eq!(result.unwrap_err().code, DiagnosticCode::PermissionDenied);
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn ai_bakes_distinct_packages_on_one_service_host_and_recovers() {
    let profile = ServiceProfile::new();
    let (path, path_key) = install(
        &profile,
        "studio.sampler",
        true,
        json!({"kind":"record","fields":[{"name":"body","schema":{"kind":"string","maxBytes":256}}]}),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Sample a function",input}));
            ctx.services.bind("finish", async ({body}, {scripts}) => {
                try {
                    const samples = await scripts.bake(body, [0,1,2,3]);
                    return Array.isArray(samples) && samples.length === 4 && samples.every(Number.isFinite)
                        ? samples.join(",") : "invalid samples";
                } catch (issue) { return issue.code; }
            });
        }}"#,
    );
    let (labels, label_key) = install(
        &profile,
        "studio.titles",
        true,
        json!({"kind":"record","fields":[{"name":"rule","schema":{"kind":"string","maxBytes":256}}]}),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Design a title rule",input}));
            ctx.services.bind("finish", async ({rule}, {scripts}) => {
                const title = await scripts.bake(rule, {name:"tide", volume:5});
                return typeof title === "string" ? title : "invalid title";
            });
        }}"#,
    );
    let runtime = &profile.runtime;
    for (body, expected) in [
        ("while(true){}", "timeout"),
        ("return { value: 1 }", "invalid samples"),
        ("globalThis.privateState = 4; return input.map(n=>n*n)", "0,1,4,9"),
    ] {
        let response = runtime
            .generate_with(&path, &path_key, br#""curve""#, |request| async move {
                assert_eq!(request.prompt.instructions, "Sample a function");
                Ok((json!({"body":body}).to_string(), Usage::default()))
            })
            .await
            .unwrap();
        assert_eq!(response.output, expected);
    }
    let response = runtime.generate_with(&labels, &label_key, br#""book""#, |request| async move {
        assert_eq!(request.prompt.instructions, "Design a title rule");
        Ok((json!({"rule":"if ('privateState' in globalThis) throw Error(); return input.name.toUpperCase()+' '+input.volume"}).to_string(),Usage::default()))
    }).await.unwrap();
    assert_eq!(response.output, "TIDE 5");
}

#[tokio::test(flavor = "current_thread")]
async fn ai_requires_a_live_grant_and_cancels_pending_transport() {
    let denied = ServiceProfile::new();
    let (a, key) = palette(&denied, false);
    let result = denied
        .runtime
        .generate_with(&a, &key, br#""sun""#, |_| async { panic!("unauthorized") })
        .await
        .unwrap_err();
    assert_eq!(result.code, DiagnosticCode::PermissionDenied);
    let profile = ServiceProfile::new();
    let (lease, key) = palette(&profile, true);
    let runtime = &profile.runtime;
    let scope = PermissionScope {
        kind: PermissionKind::AiGeneration,
        scope: "create".parse().unwrap(),
    };
    let future = runtime.generate_with(&lease, &key, br#""sun""#, |_| async {
        runtime
            .extensions()
            .revoke_grant(&lease.identity().selection, &scope)
            .unwrap();
        std::future::pending().await
    });
    let issue = tokio::time::timeout(WAIT, future).await.unwrap().unwrap_err();
    assert_eq!(issue.code, DiagnosticCode::StaleGeneration);
}
