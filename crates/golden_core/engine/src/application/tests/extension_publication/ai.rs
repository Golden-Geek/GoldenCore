use super::*;
use crate::extensions::{ContractKey, ExtensionLease, PermissionKind, ai::Usage};

mod session;

fn install(
    profile: &ServiceProfile,
    owner: &str,
    grant: bool,
    schema: serde_json::Value,
    code: &[u8],
) -> (ExtensionLease, ContractKey) {
    install_configured(profile, owner, grant, schema, code, |_| {})
}

fn install_configured(
    profile: &ServiceProfile,
    owner: &str,
    grant: bool,
    schema: serde_json::Value,
    code: &[u8],
    configure: impl FnOnce(&mut serde_json::Value),
) -> (ExtensionLease, ContractKey) {
    let key = format!("{owner}.create@1");
    let text = json!({"kind":"string","maxBytes":256});
    let budget = json!({"maxInputBytes":2048,"maxOutputBytes":2048,"timeoutMs":1000});
    let mut manifest = json!({
        "format":"golden.package/1","sdkAbi":1,"id":owner,"version":"1.0.0","name":owner,
        "permissions":[{"kind":"service","scope":"create","required":true},
            {"kind":"aiGeneration","scope":"create","required":false}],
        "usesServices":[{"owner":owner,"key":key,"methods":["prepare","finish"]}],
        "publishesServices":[{"owner":owner,"key":key,"minor":0,"effect":"readOnly","cancellation":"cancel",
            "methods":[
                {"id":"prepare","handler":"prepare","scope":"create","input":{"root":text},
                "output":{"root":{"kind":"record","fields":[{"name":"instructions","schema":text},{"name":"input","schema":text},
                    {"name":"finishMethod","schema":text,"required":false},
                    {"name":"imageCount","schema":{"kind":"integer","min":0,"max":8},"required":false}]}},
                "budget":budget},
                {"id":"finish","handler":"finish","scope":"create","input":{"root":schema},"output":{"root":text},"budget":budget}
            ]}],
        "behavior":"behavior.js"
    });
    configure(&mut manifest);
    let manifest: PackageManifest = serde_json::from_value(manifest).unwrap();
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

fn add_method(manifest: &mut serde_json::Value, id: &str, input: serde_json::Value) {
    manifest["usesServices"][0]["methods"]
        .as_array_mut()
        .unwrap()
        .push(json!(id));
    let methods = manifest["publishesServices"][0]["methods"].as_array_mut().unwrap();
    let mut method = methods[1].clone();
    method["id"] = json!(id);
    method["handler"] = json!(id);
    method["input"]["root"] = input;
    methods.push(method);
}

#[tokio::test(flavor = "current_thread")]
async fn ai_prepared_finish_selects_the_transport_and_decoder_for_each_package() {
    let profile = ServiceProfile::new();
    let (a, key_a) = install_configured(
        &profile,
        "studio.ink",
        true,
        json!({"kind":"record","fields":[{"name":"color","schema":{"kind":"string","maxBytes":16}}]}),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Pick ink",input,...(input==="pair"?{finishMethod:"finish-pair",imageCount:1}:{})}));
            ctx.services.bind("finish", value=>"ink "+value.color);
            ctx.services.bind("finish-pair", value=>value.pair.join("+")+value.tag.join(""));
            ctx.services.bind("compose-generation", ({request,result})=>request+":"+result);
        }}"#,
        |manifest| {
            add_method(manifest, "finish-pair", json!({"kind":"record","fields":[
                {"name":"pair","schema":{"kind":"list","minItems":2,"maxItems":2,"item":{"kind":"integer","min":0,"max":255}}},
                {"name":"tag","schema":{"kind":"list","minItems":0,"maxItems":1,"item":{"kind":"string","maxBytes":16}}},
                {"name":"parts","schema":{"kind":"list","minItems":1,"maxItems":32,"item":{"kind":"boolean"}}},
                {"name":"samples","schema":{"kind":"list","minItems":1,"maxItems":8192,"item":{"kind":"boolean"}}}
            ]}));
            let text = json!({"kind":"string","maxBytes":256});
            add_method(manifest, "compose-generation", json!({"kind":"record","fields":[
                {"name":"request","schema":text},{"name":"result","schema":text}
            ]}));
        });
    let (b, key_b) = install_configured(
        &profile,
        "studio.captions",
        true,
        json!({"kind":"record","fields":[{"name":"title","schema":{"kind":"string","maxBytes":40}},
            {"name":"notes","schema":{"kind":"string","maxBytes":64}}]}),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Name it",input,finishMethod:input==="short"?"finish-title":"finish"}));
            ctx.services.bind("finish", value=>value.title+" "+value.notes);
            ctx.services.bind("finish-title", value=>value.title);
        }}"#,
        |manifest| {
            add_method(manifest, "finish-title", json!({"kind":"record","fields":[
                {"name":"title","schema":{"kind":"string","maxBytes":40}}
            ]}));
        });
    let runtime = &profile.runtime;
    let images = [vec![1, 2, 3]];
    let pair = runtime
        .generate_with_schema(
            &a,
            &key_a,
            br#""pair""#,
            &images,
            |request, approved, document| async move {
                assert_eq!(request.prompt.instructions, "Pick ink");
                assert_eq!(request.prompt.input, "pair");
                assert_eq!(approved, &[vec![1, 2, 3]]);
                assert_eq!(request.schema["required"], json!(["pair", "parts", "samples", "tag"]));
                assert_eq!(request.schema["additionalProperties"], false);
                assert!(request.schema["properties"].get("color").is_none());
                assert!(request.schema["properties"]["tag"].get("maxItems").is_none());
                let local = request.with_local_bounds(&document).unwrap();
                assert_eq!(local.schema["properties"]["pair"]["minItems"], 2);
                assert_eq!(local.schema["properties"]["pair"]["maxItems"], 2);
                assert_eq!(local.schema["properties"]["tag"]["minItems"], 0);
                assert_eq!(local.schema["properties"]["tag"]["maxItems"], 1);
                assert_eq!(local.schema["properties"]["parts"]["minItems"], 1);
                assert_eq!(local.schema["properties"]["parts"]["maxItems"], 32);
                assert_eq!(local.schema["properties"]["samples"]["minItems"], 1);
                assert!(local.schema["properties"]["samples"].get("maxItems").is_none());
                Ok((
                    r#"{"pair":[32,90],"parts":[true],"samples":[true],"tag":[]}"#.into(),
                    Usage::default(),
                ))
            },
        )
        .await
        .unwrap();
    assert_eq!(pair.output, "pair:32+90");
    let title = runtime
        .generate_with(&b, &key_b, br#""short""#, |request| async move {
            assert_eq!(request.schema["required"], json!(["title"]));
            assert!(request.schema["properties"].get("notes").is_none());
            Ok((r#"{"title":"Orbit"}"#.into(), Usage::default()))
        })
        .await
        .unwrap();
    assert_eq!(title.output, "Orbit");
    for invalid in [r#"{"title":"Orbit","notes":"disabled"}"#, r#"{"pair":[1,2]}"#] {
        let issue = runtime
            .generate_with(&b, &key_b, br#""short""#, |_| async move {
                Ok((invalid.into(), Usage::default()))
            })
            .await
            .unwrap_err();
        assert_eq!(issue.code, DiagnosticCode::InvalidPayload);
    }
    let full = runtime
        .generate_with(&b, &key_b, br#""long""#, |request| async move {
            assert!(request.schema["properties"].get("notes").is_some());
            Ok((r#"{"title":"Orbit","notes":"Twice"}"#.into(), Usage::default()))
        })
        .await
        .unwrap();
    assert_eq!(full.output, "Orbit Twice");
    let plain = runtime
        .generate_with(&a, &key_a, br#""one""#, |request| async move {
            assert_eq!(request.schema["required"], json!(["color"]));
            Ok((r#"{"color":"blue"}"#.into(), Usage::default()))
        })
        .await
        .unwrap();
    assert_eq!(plain.output, "one:ink blue");
    let denied = runtime
        .generate_with(&a, &key_a, br#""pair""#, |_| async { panic!("missing image") })
        .await
        .unwrap_err();
    assert_eq!(denied.code, DiagnosticCode::PermissionDenied);
}

#[tokio::test(flavor = "current_thread")]
async fn ai_prepared_constraints_narrow_only_the_selected_package_and_call() {
    let profile = ServiceProfile::new();
    let variants = json!({"kind":"taggedUnion","tag":"kind","variants":[
        {"id":"ink","fields":[
            {"name":"color","schema":{"kind":"enum","keys":["blue","red"]}},
            {"name":"label","schema":{"kind":"string","maxBytes":16}}
        ]},
        {"id":"paper","fields":[]}
    ]});
    let input = json!({"kind":"record","fields":[
        {"name":"choices","schema":{"kind":"list","minItems":1,"maxItems":4,"item":variants}}
    ]});
    let (a, key_a) = install_configured(
        &profile,
        "studio.ink",
        true,
        input.clone(),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=> {
                const kind = input === "unbounded" ? "max-items" : "choices";
                const path = input === "bad-path" ? ["choices", "ink"] : ["choices", "[]"];
                const rule = kind === "max-items"
                    ? {kind, path:["choices"], max:5}
                    : {kind, path, allow:input === "unknown" ? ["ink","missing"] : ["ink"]};
                const label = input === "overlong" ? "overlong-swatches-id"
                    : input === "invalid-label" ? "invalid label" : "sample-1";
                return {instructions:"Pick ink", input, finishConstraints:[
                    rule,
                    {kind:"choices",path:["choices","[]","ink","color"],allow:["blue"]},
                    {kind:"choices",path:["choices","[]","ink","label"],allow:[label]},
                    {kind:"max-items",path:["choices"],max:1}
                ]};
            });
            ctx.services.bind("finish", value=>value.choices[0].color + ":" + value.choices[0].label);
        }}"#,
        |manifest| {
            let limits = json!({
                "kind":"list","maxItems":16,"item":{"kind":"taggedUnion","tag":"kind","variants":[
                    {"id":"choices","fields":[
                        {"name":"path","schema":{"kind":"list","maxItems":12,"item":{"kind":"string","maxBytes":64}}},
                        {"name":"allow","schema":{"kind":"list","maxItems":64,"item":{"kind":"string","maxBytes":64}}}
                    ]},
                    {"id":"max-items","fields":[
                        {"name":"path","schema":{"kind":"list","maxItems":12,"item":{"kind":"string","maxBytes":64}}},
                        {"name":"max","schema":{"kind":"integer","min":0,"max":256}}
                    ]}
                ]}
            });
            manifest["publishesServices"][0]["methods"][0]["output"]["root"]["fields"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name":"finishConstraints","schema":limits}));
        },
    );
    let (b, key_b) = install(
        &profile,
        "studio.swatches",
        true,
        input,
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Pick swatches",input}));
            ctx.services.bind("finish", value=>value.choices.map(row=>row.kind).join("+"));
        }}"#,
    );
    let runtime = &profile.runtime;
    let ink = runtime
        .generate_with_schema(&a, &key_a, br#""blue""#, &[], |request, _, document| async move {
            let local = request.with_local_bounds(&document).unwrap();
            let choices = &local.schema["properties"]["choices"];
            assert_eq!(choices["minItems"], 1);
            assert_eq!(choices["maxItems"], 1);
            let variants = choices["items"]["anyOf"].as_array().unwrap();
            assert_eq!(variants.len(), 1);
            assert_eq!(variants[0]["properties"]["kind"]["enum"], json!(["ink"]));
            assert_eq!(variants[0]["properties"]["color"]["enum"], json!(["blue"]));
            assert_eq!(variants[0]["properties"]["label"]["enum"], json!(["sample-1"]));
            Ok((
                r#"{"choices":[{"kind":"ink","color":"blue","label":"sample-1"}]}"#.into(),
                Usage::default(),
            ))
        })
        .await
        .unwrap();
    assert_eq!(ink.output, "blue:sample-1");
    for reply in [
        r#"{"choices":[{"kind":"paper"}]}"#,
        r#"{"choices":[{"kind":"ink","color":"red","label":"sample-1"}]}"#,
        r#"{"choices":[{"kind":"ink","color":"blue","label":"foreign"}]}"#,
        r#"{"choices":[{"kind":"ink","color":"blue","label":"sample-1"},{"kind":"ink","color":"blue","label":"sample-1"}]}"#,
    ] {
        let error = runtime
            .generate_with(&a, &key_a, br#""blue""#, |_| async move {
                Ok((reply.into(), Usage::default()))
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, DiagnosticCode::InvalidPayload);
    }
    for request in [
        br#""bad-path""#.as_slice(),
        br#""unbounded""#,
        br#""unknown""#,
        br#""overlong""#,
        br#""invalid-label""#,
    ] {
        let error = runtime
            .generate_with(&a, &key_a, request, |_| async {
                panic!("invalid constraint reached transport")
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, DiagnosticCode::InvalidPayload);
    }
    let swatches = runtime
        .generate_with(&b, &key_b, br#""both""#, |request| async move {
            let variants = request.schema["properties"]["choices"]["items"]["anyOf"]
                .as_array()
                .unwrap();
            assert_eq!(variants.len(), 2);
            assert_eq!(variants[0]["properties"]["label"]["type"], "string");
            assert!(variants[0]["properties"]["label"].get("enum").is_none());
            Ok((
                r#"{"choices":[{"kind":"paper"},{"kind":"ink","color":"red","label":"allowed text"}]}"#.into(),
                Usage::default(),
            ))
        })
        .await
        .unwrap();
    assert_eq!(swatches.output, "paper+ink");
}

#[tokio::test(flavor = "current_thread")]
async fn ai_prepared_finish_cannot_route_to_unapproved_methods_or_non_result_handlers() {
    let profile = ServiceProfile::new();
    let schema = json!({"kind":"record","fields":[{"name":"tag","schema":{"kind":"boolean"}}]});
    let (lease, key) = install_configured(
        &profile,
        "studio.tags",
        true,
        schema.clone(),
        br#"export default {activate(ctx) {
            ctx.services.bind("prepare", input=>({instructions:"Classify",input,finishMethod:input}));
            for (const id of ["finish","inspect","finish-other","finish-private","finish-invalid"])
                ctx.services.bind(id, value=>"tag");
        }}"#,
        |manifest| {
            add_method(manifest, "inspect", schema.clone());
            add_method(manifest, "finish-other", schema.clone());
            manifest["permissions"]
                .as_array_mut()
                .unwrap()
                .push(json!({"kind":"service","scope":"other","required":true}));
            manifest["publishesServices"][0]["methods"]
                .as_array_mut()
                .unwrap()
                .last_mut()
                .unwrap()["scope"] = json!("other");
            add_method(manifest, "finish-private", schema.clone());
            manifest["usesServices"][0]["methods"].as_array_mut().unwrap().pop();
            add_method(manifest, "finish-invalid", json!({"kind":"boolean"}));
        },
    );
    for (name, expected) in [
        ("", DiagnosticCode::InvalidPayload),
        ("prepare", DiagnosticCode::InvalidPayload),
        ("inspect", DiagnosticCode::InvalidPayload),
        ("finish-", DiagnosticCode::InvalidPayload),
        ("finish-missing", DiagnosticCode::InvalidContract),
        ("finish-other", DiagnosticCode::PermissionDenied),
        ("finish-private", DiagnosticCode::PermissionDenied),
        ("finish-invalid", DiagnosticCode::InvalidContract),
    ] {
        let result = profile
            .runtime
            .generate_with(&lease, &key, &serde_json::to_vec(name).unwrap(), |_| async {
                panic!("unexpected transport")
            })
            .await;
        assert_eq!(result.unwrap_err().code, expected, "{name}");
    }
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
