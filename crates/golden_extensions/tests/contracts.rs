use golden_extensions::*;
use serde_json::{Value, json};

fn host() -> HostDescription {
    serde_json::from_str(include_str!("fixtures/level-host.json")).unwrap()
}

#[test]
fn packed_schema_validates_exact_width_finite_values_and_endpoint_budget() {
    let input: SchemaDocument = serde_json::from_value(json!({
        "root":{"kind":"packedArray","element":"f64","minItems":1,"maxItems":131072}
    }))
    .unwrap();
    let compiled = input.clone().compile().unwrap();
    let value = json!([-0.5, 1.25]);
    let little_endian = [-0.5_f64, 1.25_f64]
        .into_iter()
        .flat_map(f64::to_le_bytes)
        .collect::<Vec<_>>();
    assert_eq!(compiled.encode_packed(&value, MAX_PACKED_BYTES).unwrap(), little_endian);
    assert_eq!(compiled.decode_packed(&little_endian, MAX_PACKED_BYTES).unwrap(), value);
    assert!(
        compiled
            .decode_packed(&f64::INFINITY.to_le_bytes(), MAX_PACKED_BYTES)
            .is_err()
    );
    assert!(compiled.decode_packed(&little_endian[1..], MAX_PACKED_BYTES).is_err());
    assert!(compiled.decode_packed(&little_endian, 8).is_err());
    assert!(compiled.decode_packed(&[], MAX_PACKED_BYTES).is_err());
    assert!(compiled.decode(b"[0]").is_err());
    assert!(
        compiled
            .decode_packed(&vec![0; MAX_PACKED_BYTES as usize], MAX_PACKED_BYTES)
            .is_ok()
    );
    assert!(
        compiled
            .decode_packed(&vec![0; MAX_PACKED_BYTES as usize + 8], u32::MAX)
            .is_err()
    );

    let mut contract = host().contracts.remove(0).descriptor;
    contract.input = input;
    contract.budget.max_input_bytes = MAX_PACKED_BYTES;
    assert!(contract.check(SchemaLimits::default()).is_err());
    contract.classes = [ExecutionClass::Wasm].into();
    contract.check(SchemaLimits::default()).unwrap();
    contract.budget.max_output_bytes = MAX_PACKED_BYTES;
    assert!(contract.check(SchemaLimits::default()).is_err());
    contract.budget.max_output_bytes = 1024;
    contract.budget.max_input_bytes -= 8;
    assert!(contract.check(SchemaLimits::default()).is_err());
}

#[test]
fn identifiers_are_canonical_and_owned_explicitly() {
    let owner: Namespace = "studio.levels".parse().unwrap();
    let id: ContractId = "studio.levels.gain.transform".parse().unwrap();
    assert!(owner.owns(&id));
    assert!(!"studio.level".parse::<Namespace>().unwrap().owns(&id));
    assert_eq!("studio.levels:double".parse::<QualifiedId>().unwrap().owner(), &owner);
    for bad in [
        "studio",
        "studio..levels",
        "studio.Levels",
        "équipe.levels",
        "studio.levels ",
        "studio.-levels",
    ] {
        assert!(bad.parse::<PackageId>().is_err(), "{bad}");
    }
    let oversized = format!("{}.{}", "a".repeat(64), "b".repeat(56));
    assert!(oversized.parse::<PackageId>().is_err());
    let largest = format!("{}.{}", "a".repeat(64), "b".repeat(55));
    let owner = Namespace::from(largest.parse::<PackageId>().unwrap());
    assert!(owner.owns(&format!("{largest}.apply").parse().unwrap()));
    assert!("a".repeat(65).parse::<LocalId>().is_err());
    let app: Namespace = "mapgyver".parse().unwrap();
    for reserved in ["golden.core", "mapgyver.tools"] {
        assert!(reserved.parse::<PackageId>().unwrap().check_external(&app).is_err());
    }
    "studio.levels"
        .parse::<PackageId>()
        .unwrap()
        .check_external(&app)
        .unwrap();

    let key: ContractKey = serde_json::from_str(r#""studio.levels.gain.transform@1""#).unwrap();
    assert_eq!(key.id(), &id);
    assert_eq!(
        serde_json::to_value(&key).unwrap(),
        json!("studio.levels.gain.transform@1")
    );
    for bad in [
        "studio.levels.gain.transform@0",
        "studio.levels.gain.transform@01",
        "studio.levels.gain.transform@+1",
    ] {
        assert!(bad.parse::<ContractKey>().is_err());
    }
    assert!("studio.levels:foo:bar".parse::<QualifiedId>().is_err());
    assert!("01.0.0".parse::<PackageVersion>().is_err());
    assert_eq!(
        "1.0.0-rc.1+build".parse::<PackageVersion>().unwrap().to_string(),
        "1.0.0-rc.1+build"
    );
    let last = json!("18446744073709551615");
    let counter: WireCounter = serde_json::from_value(last.clone()).unwrap();
    assert_eq!(counter.get(), u64::MAX);
    assert_eq!(serde_json::to_value(counter).unwrap(), last);
    for bad in [
        json!(9007199254740992_u64),
        json!("01"),
        json!("+1"),
        json!("18446744073709551616"),
    ] {
        assert!(serde_json::from_value::<WireCounter>(bad).is_err());
    }
}

#[test]
fn fixture_contract_validates_the_typed_proposal_and_exports_deterministically() {
    let host = host();
    let descriptor = &host.contracts[0].descriptor;
    let input = descriptor.input.clone().compile().unwrap();
    assert_eq!(input.decode(br#"{"value":3}"#).unwrap(), json!({"value": 3}));
    for invalid in [
        r#"{}"#,
        r#"{"value":12}"#,
        r#"{"value":3,"value":4}"#,
        r#"{"value":"3"}"#,
        r#"{"value":3,"extra":null}"#,
        r#"{"value":1e999}"#,
    ] {
        assert!(input.decode(invalid.as_bytes()).is_err(), "{invalid}");
    }
    assert_eq!(input.typescript_type(), r#"{ "value": number }"#);
    // The feature returns a pure number. The Golden Parameter's 0–10 constraint
    // is enforced by the caller when it tries to commit the result.
    assert!(
        descriptor
            .output
            .clone()
            .compile()
            .unwrap()
            .validate(&json!({"value":12}))
            .is_ok()
    );

    let bytes = host.canonical_bytes().unwrap();
    let decoded: HostDescription = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(bytes, decoded.canonical_bytes().unwrap());
    // Both independent budgets participate in host identity.
    let mut tighter = decoded.clone();
    tighter.limits.max_values /= 2;
    assert_ne!(tighter.digest().unwrap(), host.digest().unwrap());
    tighter = decoded.clone();
    tighter.limits.max_authored_nodes /= 2;
    assert_ne!(tighter.digest().unwrap(), host.digest().unwrap());
    assert_eq!(
        host.digest().unwrap().to_string(),
        include_str!("fixtures/level-host.sha256").trim()
    );

    let mut invalid = decoded.clone();
    invalid.contracts.push(invalid.contracts[0].clone());
    assert!(invalid.canonical_bytes().is_err());
    let mut reordered = invalid;
    reordered.contracts[1].descriptor.key = "fixture.alternate.transform@1".parse().unwrap();
    let digest = reordered.digest().unwrap();
    reordered.contracts.reverse();
    assert_eq!(reordered.digest().unwrap(), digest);

    let mut requirement: ContractRequirement = serde_json::from_value(json!({
        "id":"fixture.level.transform","major":1
    }))
    .unwrap();
    assert!(descriptor.satisfies(&requirement));
    requirement.min_minor = 1;
    assert!(!descriptor.satisfies(&requirement));
    let mut wrong_owner = descriptor.clone();
    wrong_owner.owner = "studio.levels".parse().unwrap();
    let diagnostic = wrong_owner.check(SchemaLimits::default()).unwrap_err();
    assert_eq!(diagnostic.details.path, "/key");
    assert_eq!(diagnostic.declaration.as_deref(), Some("fixture.level.transform@1"));

    let mut unavailable = decoded;
    unavailable.classes.clear();
    assert!(unavailable.canonical_bytes().is_err());
    unavailable.contracts[0].availability = ContractAvailability::Unavailable {
        reason: "QuickJS is disabled for this host".into(),
    };
    assert!(unavailable.canonical_bytes().is_ok());
}

#[test]
fn canonical_bytes_sort_keys_preserve_arrays_and_normalize_numbers() {
    let input: Value = serde_json::from_str(r#"{"é":"λ","v":[2.0,-0.0,1.25,1e1],"a":{"z":2,"b":1}}"#).unwrap();
    assert_eq!(
        canonical_bytes(&input).unwrap(),
        r#"{"a":{"b":1,"z":2},"v":[2,0,1.25,10],"é":"λ"}"#.as_bytes()
    );
}

fn compile(schema: Value) -> ContractResult<CompiledSchema> {
    serde_json::from_value::<SchemaDocument>(schema).unwrap().compile()
}

#[test]
fn json_lists_can_fill_the_byte_budget_and_respect_opt_in_limits() {
    let document: SchemaDocument = serde_json::from_value(json!({"root":{
        "kind":"list","maxItems":131071,"item":{"kind":"integer","min":0,"max":100}
    }}))
    .unwrap();
    let compiled = document.clone().compile().unwrap();
    let mut dense = json!(vec![0; 131071]);
    dense[0] = json!(10);
    let bytes = serde_json::to_vec(&dense).unwrap();
    assert_eq!(bytes.len(), 256 * 1024);
    compiled.validate(&dense).unwrap();
    assert_eq!(compiled.decode(&bytes).unwrap(), dense);
    dense[0] = json!(100);
    assert!(compiled.validate(&dense).unwrap_err().message.contains("byte limit"));
    assert!(
        compiled
            .decode(&serde_json::to_vec(&dense).unwrap())
            .unwrap_err()
            .message
            .contains("byte limit")
    );

    let limited = SchemaLimits {
        max_values: 4,
        ..SchemaLimits::default()
    };
    assert!(document.compile_with_limits(limited).is_err());
    let row: SchemaDocument =
        serde_json::from_value(json!({"root":{"kind":"list","maxItems":4,"item":{"kind":"boolean"}}})).unwrap();
    let small = row.compile_with_limits(limited).unwrap();
    small.decode(b"[true,true,true]").unwrap();
    assert!(
        small
            .decode(b"[true,true,true,true]")
            .unwrap_err()
            .message
            .contains("value limit")
    );
    assert!(
        small
            .validate(&json!(vec![true; 4]))
            .unwrap_err()
            .message
            .contains("value limit")
    );
}

#[test]
fn schema_rejects_recursive_duplicate_and_over_budget_declarations() {
    let cycle = json!({"root":{"kind":"named","id":"a"},"definitions":[
        {"id":"a","schema":{"kind":"named","id":"b"}},
        {"id":"b","schema":{"kind":"named","id":"a"}}
    ]});
    assert_eq!(compile(cycle).unwrap_err().code, DiagnosticCode::InvalidContract);
    let duplicate = json!({"root":{"kind":"record","fields":[
        {"name":"foo","schema":{"kind":"boolean"}}, {"name":"foo","schema":{"kind":"boolean"}}
    ]}});
    assert!(compile(duplicate).is_err());
    let mut root = json!({"kind":"boolean"});
    for _ in 0..11 {
        root = json!({"kind":"list","maxItems":2,"item":root});
    }
    assert!(compile(json!({"root":root})).is_ok());
    assert!(compile(json!({"root":{"kind":"list","maxItems":2,"item":root}})).is_err());
    let definitions: Vec<_> = (0..5)
        .map(|layer| {
            let next = if layer == 4 {
                json!({"kind":"boolean"})
            } else {
                json!({"kind":"named","id":format!("layer{}", layer + 1)})
            };
            let fields: Vec<_> = (0..6)
                .map(|key| json!({"name":format!("v{key}"),"schema":next}))
                .collect();
            json!({"id":format!("layer{layer}"),"schema":{"kind":"record","fields":fields}})
        })
        .collect();
    let diagnostic = compile(json!({
        "root":{"kind":"named","id":"layer0"},
        "definitions":definitions
    }))
    .unwrap_err();
    assert!(
        diagnostic.message.contains("expanded declaration limit")
            || diagnostic.message.contains("too many record fields")
    );
    assert!(
        compile(json!({"root":{"kind":"taggedUnion","tag":"kind","variants":[
            {"id":"a","fields":[]}, {"id":"a","fields":[]}
        ]}}))
        .is_err()
    );
    assert!(compile(json!({"root":{"kind":"list","minItems":3,"maxItems":2,"item":{"kind":"boolean"}}})).is_err());
    assert!(compile(json!({"root":{"kind":"integer","min":-3,"max":9007199254740992_i64}})).is_err());
}

#[test]
fn nested_payloads_enforce_value_budgets_and_shape() {
    let compiled = compile(json!({"root":{"kind":"taggedUnion","tag":"kind","variants":[
        {"id":"samples","fields":[{"name":"values","schema":{"kind":"list","maxItems":2,"item":{
            "kind":"integer","min":-4,"max":4
        }}}]},
        {"id":"target","fields":[{"name":"ref","schema":{"kind":"reference","targetType":"studio.levels:meter"}},
            {"name":"note","required":false,"schema":{"kind":"string","maxBytes":4}}]}
    ]}}))
    .unwrap();
    for good in [
        json!({"kind":"samples","values":[-4,4]}),
        json!({"kind":"target","ref":"43baaaea-19a4-4d61-8126-96d7507d01ef","note":"éé"}),
    ] {
        compiled.validate(&good).unwrap();
    }
    for bad in [
        json!({"kind":"samples","values":[1,2,3]}),
        json!({"kind":"samples","values":[1.25]}),
        json!({"kind":"samples","values":[4],"ref":"anything"}),
        json!({"kind":"target","ref":"00000000-0000-0000-0000-000000000000"}),
        json!({"kind":"target","ref":"43baaaea-19a4-4d61-8126-96d7507d01ef","note":"ééé"}),
    ] {
        assert!(compiled.validate(&bad).is_err());
    }
    assert!(compiled.decode(&vec![b' '; 256 * 1024 + 1]).is_err());
    let reference = json!({"kind":"target","ref":"43baaaea-19a4-4d61-8126-96d7507d01ef"});
    let denied = compiled
        .validate_scoped(&reference, |checked| {
            assert_eq!(checked.path, "/ref");
            let ReferenceKind::Node {
                target_type: Some(target),
            } = checked.kind
            else {
                panic!()
            };
            assert_eq!(target.to_string(), "studio.levels:meter");
            Err("reference is outside the live project".into())
        })
        .unwrap_err();
    assert_eq!(denied.details.path, "/ref");
    let wire = serde_json::to_vec(&reference).unwrap();
    assert_eq!(
        compiled
            .decode_scoped(&wire, |checked| {
                assert_eq!(checked.path, "/ref");
                Err("reference is outside the live project".into())
            })
            .unwrap_err()
            .details
            .path,
        "/ref"
    );
    let resource = compile(json!({"root":{"kind":"resource","class":"video-frame"}})).unwrap();
    let lease = json!("43baaaea-19a4-4d61-8126-96d7507d01ef");
    resource
        .validate_scoped(&lease, |checked| {
            let ReferenceKind::Resource { class } = checked.kind else {
                panic!()
            };
            assert_eq!(class.as_str(), "video-frame");
            Ok(())
        })
        .unwrap();
}

#[test]
fn authored_schema_hashes_ordinary_golden_data_and_structure_only() {
    let mut schema: AuthoredType = serde_json::from_value(json!({
        "id":"studio.levels:meter", "schema":1, "label":"Meter", "help":"Shown in Inspector", "fields":[
            {"id":"levels", "label":"Levels", "definition":{"kind":"folder","fields":[
                {"id":"value", "label":"Level", "definition":{"kind":"parameter","default":{"Float":3.0},
                    "constraints":{"range":{"kind":"uniform","min":0,"max":10},"policy":"Reject"}}},
                {"id":"target", "label":"Target", "required":false,"definition":{"kind":"parameter",
                    "default":{"Reference":{"uuid":"00000000-0000-0000-0000-000000000000"}},
                    "constraints":{"reference":{"target_kind":"ParameterOnly"}}}}
            ]}}
        ]
    }))
    .unwrap();
    let digest = schema.fingerprint().unwrap();
    schema.label = "Renamed".into();
    schema.help = "Changed help".into();
    schema.fields[0].label = "Renamed folder".into();
    assert_eq!(schema.fingerprint().unwrap(), digest);
    let AuthoredDefinition::Folder { fields, .. } = &mut schema.fields[0].definition else {
        panic!()
    };
    let AuthoredDefinition::Parameter { default, .. } = &mut fields[0].definition else {
        panic!()
    };
    *default = golden_parameters::ParamValue::Float(4.0);
    assert_ne!(schema.fingerprint().unwrap(), digest);
    let AuthoredDefinition::Folder { fields, .. } = &mut schema.fields[0].definition else {
        panic!()
    };
    let AuthoredDefinition::Parameter { default, .. } = &mut fields[0].definition else {
        panic!()
    };
    *default = golden_parameters::ParamValue::Float(f64::NAN);
    assert!(schema.fingerprint().is_err());
}

#[test]
fn compatible_row_parameters_preserve_the_base_schema_fingerprint() {
    let mut schema: AuthoredType = serde_json::from_value(json!({
        "id":"studio.levels:meter", "schema":1, "label":"Meter", "fields":[
            {"id":"levels", "label":"Levels", "definition":{"kind":"collection", "maxRows":4, "fields":[
                {"id":"value", "label":"Level", "definition":{"kind":"parameter", "default":{"Float":3.0}}}
            ]}}
        ]
    }))
    .unwrap();
    let original = schema.fingerprint().unwrap();
    let mut addition = serde_json::from_value::<golden_extensions::AuthoredField>(json!({
        "id":"offset", "label":"Offset", "required":false, "compatibleAddition":true,
        "definition":{"kind":"parameter", "default":{"Float":0.0}}
    }))
    .unwrap();
    let AuthoredDefinition::Collection { fields, .. } = &mut schema.fields[0].definition else {
        panic!()
    };
    fields.push(addition.clone());
    assert_eq!(schema.fingerprint().unwrap(), original);

    let AuthoredDefinition::Collection { fields, .. } = &mut schema.fields[0].definition else {
        panic!()
    };
    addition.required = true;
    fields[1] = addition;
    assert!(schema.fingerprint().is_err());
}

#[test]
fn authored_curve_enablement_is_validated_and_part_of_the_schema() {
    let mut schema: AuthoredType = serde_json::from_value(json!({
        "id":"studio.levels:meter", "schema":1, "label":"Meter", "fields":[
            {"id":"profile","label":"Profile","definition":{"kind":"curve","enabled":false}}
        ]
    }))
    .unwrap();
    assert!(schema.identity().is_err());
    let profile = |enabled| AuthoredDefinition::Curve {
        can_be_disabled: true,
        enabled,
    };
    schema.fields[0].definition = profile(false);
    let digest = schema.fingerprint().unwrap();
    schema.fields[0].definition = profile(true);
    assert_ne!(schema.fingerprint().unwrap(), digest);
}

#[test]
fn collection_initial_count_is_checked_and_only_enablement_changes_the_shape() {
    let mut schema = json!({
        "id":"studio.levels:meters", "schema":1, "label":"Meters", "fields":[
            {"id":"banks", "label":"Banks","definition":{"kind":"collection","minRows":1,"maxRows":3,"fields":[]}}
        ]
    });
    let identity = |v: &serde_json::Value| serde_json::from_value::<AuthoredType>(v.clone()).unwrap().identity();
    let original = identity(&schema).unwrap();
    for count in [0, 4] {
        schema["fields"][0]["definition"]["initialRows"] = json!(count);
        assert!(identity(&schema).is_err());
    }
    schema["fields"][0]["definition"]["initialRows"] = json!(3);
    schema["fields"][0]["definition"]["rowCanBeDisabled"] = json!(false);
    assert_eq!(original, identity(&schema).unwrap());
    schema["fields"][0]["definition"]["rowCanBeDisabled"] = json!(true);
    assert_ne!(original, identity(&schema).unwrap());
}

#[test]
fn nested_authored_collections_reserve_space_for_the_declared_maxima() {
    let mut definition: AuthoredType = serde_json::from_value(json!({
        "id":"studio.levels:meters", "schema":1, "label":"Meters", "fields":[
            {"id":"banks", "label":"Banks","definition":{"kind":"collection","maxRows":64,"fields":[
                {"id":"levels", "label":"Levels","definition":{"kind":"collection","maxRows":64,"fields":[
                    {"id":"value", "label":"Level","definition":{"kind":"parameter","default":{"Float":3.0}}}
                ]}}
            ]}}
        ]
    }))
    .unwrap();
    // The full tree has 8322 nodes but only three field declarations.
    assert!(definition.identity().is_ok());
    let AuthoredDefinition::Collection { max_rows, .. } = &mut definition.fields[0].definition else {
        unreachable!()
    };
    *max_rows = u32::MAX;
    assert!(
        definition
            .identity()
            .unwrap_err()
            .message
            .contains("expanded authored tree")
    );
    let AuthoredDefinition::Collection { max_rows, .. } = &mut definition.fields[0].definition else {
        unreachable!()
    };
    *max_rows = 8;
    assert!(definition.identity().is_ok());
}

#[test]
fn diagnostics_are_sorted_by_stable_structural_fields() {
    let first = Diagnostic::new(
        DiagnosticPhase::Resolve,
        DiagnosticCode::Conflict,
        "ownership collision",
    );
    let second = Diagnostic::new(
        DiagnosticPhase::Inspect,
        DiagnosticCode::InvalidPackage,
        "archive failed",
    );
    let mut forward = vec![first.clone(), second.clone()];
    let mut backward = vec![second, first];
    sort_diagnostics(&mut forward);
    sort_diagnostics(&mut backward);
    assert_eq!(forward, backward);
    assert_eq!(serde_json::to_value(&forward[0]).unwrap()["code"], "invalid_package");
}

#[test]
fn folder_depth_is_structural_and_charges_the_worst_case_tree() {
    let mut schema = json!({
        "id":"studio.levels:meters", "schema":1,"label":"Meters","fields":[
            {"id":"banks","label":"Banks","definition":{"kind":"collection","maxRows":3,"fields":[]}}
        ]
    });
    let identity = |v: &serde_json::Value| serde_json::from_value::<AuthoredType>(v.clone()).unwrap().identity();
    let flat = identity(&schema).unwrap();
    for depth in [0, 12, 255] {
        schema["fields"][0]["definition"]["folderDepth"] = json!(depth);
        assert!(identity(&schema).is_err());
    }
    schema["fields"][0]["definition"]["folderDepth"] = json!(2);
    assert_ne!(flat, identity(&schema).unwrap());
    schema["fields"][0]["definition"]["minRows"] = json!(1);
    assert!(identity(&schema).is_err());
    schema["fields"][0]["definition"]["minRows"] = json!(0);
    schema["fields"][0]["definition"]["maxRows"] = json!(30000);
    assert!(identity(&schema).is_err());
}

#[test]
fn row_depth_selects_bounded_native_parenting() {
    let mut schema = json!({
        "id":"studio.levels:meters", "schema":1,"label":"Meters","fields":[
            {"id":"banks","label":"Banks","definition":{"kind":"collection","maxRows":128,"fields":[]}}
        ]
    });
    let identity = |v: &serde_json::Value| serde_json::from_value::<AuthoredType>(v.clone()).unwrap().identity();
    let flat = identity(&schema).unwrap();
    for depth in [0, MAX_AUTHORED_ROW_DEPTH + 1] {
        schema["fields"][0]["definition"]["rowDepth"] = json!(depth);
        assert!(identity(&schema).is_err());
    }
    schema["fields"][0]["definition"]["rowDepth"] = json!(16);
    assert_ne!(flat, identity(&schema).unwrap());
    schema["fields"][0]["definition"]["folderDepth"] = json!(2);
    assert!(identity(&schema).is_err());
}
