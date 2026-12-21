use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine, load_sparse_project_file},
    application::{ProductionRuntime, ProjectReplacement, ProjectSaveRequest},
    blueprints::BlueprintDecl,
    edit::NodeTree,
    extensions::{
        ArchiveLimits, Cardinality, ContractDescriptor, ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase,
        ExecutionClass, ExtensionBuilder, ExtensionCatalogContext, ExtensionChange, FallbackPolicy, FeatureBudget,
        PackageArtifact, PackageStore, Participation, PreparationPolicy, ResolvedContribution, RetirementPolicy,
        Schema, SchemaDocument, SelectionScope, extension_blueprint_id,
    },
    node::{Node, NodeId, UserContainerRules},
    parameter::{ParamValue, ParameterEventBehaviour},
    ui_sync::{UiEditIntent, UiNodeDataDto, UiProjectFileSpec},
};
use golden_timeline::{
    extensions::{TIMELINE_FIELDS, TimelineDefinition},
    nodes::*,
};
use serde_json::json;

#[golden_core::node("score_root")]
struct Root {}
#[golden_core::node("score_root", from_struct)]
impl Node for Root {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&["golden.timeline.sequence"]))
    }
}

golden_core::define_node_enum!(
    enum App {
        Root(Root),
        Sequence(SequenceNode),
        CueManager(CueManagerNode),
        Cue(CueNode),
        Clips(ClipLayerNode),
        Clip(ClipNode),
        Timing(BlockNode),
    }
);

impl ProjectLifecycle for App {
    fn application_id() -> &'static str {
        "score"
    }

    fn create_project_root() -> Self {
        Root::new().into()
    }
    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        let doc = |root| SchemaDocument {
            root,
            definitions: Vec::new(),
        };
        builder.catalog(ContractDescriptor {
            owner: "score".parse().unwrap(),
            key: "score.sequence@1".parse().unwrap(),
            minor: 0,
            documentation: "Add a sequence with typed fields.".into(),
            input: doc(Schema::Record { fields: vec![] }),
            output: doc(Schema::Record { fields: vec![] }),
            contribution: Some(doc(TimelineDefinition::schema())),
            participation: [Participation::Contribute].into(),
            cardinality: Cardinality::Multiple,
            selection: SelectionScope::None,
            classes: [ExecutionClass::Rust].into(),
            budget: FeatureBudget {
                max_input_bytes: 1024,
                max_output_bytes: 1024,
                timeout_ms: 500,
            },
            permissions: Vec::new(),
            default_implementation: None,
            fallback: FallbackPolicy::RejectInvocation,
            preparation: PreparationPolicy::Prepare,
            retirement: RetirementPolicy::Cancel,
        })
    }

    fn prepare_extension_catalog_with_context(
        entry: &ResolvedContribution,
        context: &ExtensionCatalogContext<'_>,
    ) -> ContractResult<BlueprintDecl<Self>> {
        let declaration: TimelineDefinition = serde_json::from_value(entry.declaration.data.clone().unwrap()).unwrap();
        let binding = declaration.prepare(context).map_err(|message| {
            Box::new(Diagnostic::new(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidPayload,
                message,
            ))
        })?;
        let initial = binding.clone();
        Ok(BlueprintDecl::new(
            extension_blueprint_id(&entry.key.implementation),
            "Score",
            "golden.timeline.sequence",
            move || SequenceNode::with_binding(initial.clone()).into(),
        )
        .with_catalog_tree(move || NodeTree::new(SequenceNode::with_binding(binding.clone()))))
    }
}

type Runtime = ProductionRuntime<App>;

fn package(owner: &str, cue: &str, tracks: &str, default: ParamValue) -> Vec<u8> {
    let layer = format!("{owner}:layer");
    let clip = format!("{owner}:clip");
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":owner, "name":owner, "version":"1.0.0",
        "requires":[{"id":"score.sequence","major":1}],
        "contributes":[{"id":"score","kind":"contribute","contract":"score.sequence","major":1,
            "data":{"cue":cue,"layer":layer,"clip":clip,"tracks":tracks}}],
        "authoredTypes":[
            {"id":format!("{owner}:cue"), "schema":1,"label":"Direction","fields":[
                {"id":"instruction","label":"Instruction","definition":{"kind":"parameter","default":default}}
            ]},
            {"id":layer, "schema":1,"label":owner,"fields":[
                {"id":"level","label":"Level","definition":{"kind":"parameter","default":{"Float":0.5}}}
            ]},
            {"id":clip, "schema":1,"label":"Phrase","fields":[
                {"id":"paths","label":"Paths","definition":{"kind":"collection","maxRows":3,"fields":[
                    {"id":"path","label":"Path","definition":{"kind":"curve","enabled":true}}
                ]}}
            ]}
        ]
    }))
    .unwrap();
    PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default())
        .unwrap()
        .archive_bytes()
        .to_vec()
}

fn runtime(dir: &std::path::Path) -> Runtime {
    ProductionRuntime::with_extension_store(
        create_new_project_engine::<App>().unwrap(),
        UiProjectFileSpec::default(),
        Some(PackageStore::open(dir, ArchiveLimits::default()).unwrap()),
    )
    .unwrap()
}

fn create(parent: NodeId, kind: &str) -> UiEditIntent {
    UiEditIntent::CreateUserItem {
        parent,
        node_type: kind.into(),
        label: None,
        initial_params: vec![],
    }
}

fn add(runtime: &Runtime, parent: NodeId, kind: &str) -> NodeId {
    let result = runtime
        .apply_ui_transaction(create(parent, kind), None)
        .unwrap()
        .acknowledgement;
    assert!(result.success, "{kind}: {result:?}");
    result.created_node.unwrap().node_id
}

fn child(runtime: &Runtime, parent: NodeId, key: &str) -> NodeId {
    let graph = runtime.read_model().current_snapshot();
    let children = &graph.nodes.iter().find(|n| n.node_id == parent).unwrap().children;
    graph
        .nodes
        .iter()
        .find(|n| children.contains(&n.node_id) && n.decl_id.0.as_str() == key)
        .unwrap_or_else(|| panic!("missing {key} under {parent:?}"))
        .node_id
}

fn value(runtime: &Runtime, id: NodeId) -> ParamValue {
    let graph = runtime.read_model().current_snapshot();
    let node = graph.nodes.iter().find(|n| n.node_id == id).unwrap();
    let UiNodeDataDto::Parameter { param } = &node.data else {
        panic!("expected parameter")
    };
    param.value.clone()
}

#[test]
fn two_schemas_create_typed_items_and_survive_offline_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(dir.path());
    let manager = runtime.extensions();
    let root = runtime.capture_app(|engine| engine.root).unwrap();
    for (owner, default) in [
        ("studio.notes", ParamValue::Int(7)),
        ("studio.lights", ParamValue::Bool(true)),
    ] {
        let selection = manager
            .stage(package(owner, &format!("{owner}:cue"), "paths", default.clone()))
            .unwrap();
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap();
        let sequence = add(&runtime, root, &format!("blueprint::extensions::{owner}:score"));
        let cues = child(&runtime, sequence, "cues");
        let cue = add(&runtime, cues, "golden.timeline.cue");
        let instruction = child(&runtime, child(&runtime, cue, TIMELINE_FIELDS), "instruction");
        assert_eq!(value(&runtime, instruction), default);
        let layer = add(&runtime, sequence, CLIP_LAYER.node_type);
        assert_eq!(
            value(
                &runtime,
                child(&runtime, child(&runtime, layer, TIMELINE_FIELDS), "level")
            ),
            ParamValue::Float(0.5)
        );
        let clip = add(&runtime, layer, CLIP);
        let tracks = child(&runtime, child(&runtime, clip, TIMELINE_FIELDS), "paths");
        let row = add(&runtime, tracks, "golden.extension.row");
        let path = child(&runtime, row, "path");
        let snapshot = runtime.read_model().current_snapshot();
        let curve = snapshot.nodes.iter().find(|n| n.node_id == path).unwrap();
        assert_eq!(curve.node_type, "animation_curve");
        let key = snapshot
            .nodes
            .iter()
            .find(|n| curve.children.contains(&n.node_id) && n.node_type == "animation_curve_key")
            .unwrap();
        let level = child(&runtime, key.node_id, "value");
        let write = UiEditIntent::SetParam {
            node: level,
            value: ParamValue::Float(0.625),
            behaviour: ParameterEventBehaviour::Append,
        };
        assert!(
            runtime
                .apply_ui_transaction(write, None)
                .unwrap()
                .acknowledgement
                .success
        );
        let ids = [sequence, level].map(|id| snapshot.nodes.iter().find(|n| n.node_id == id).unwrap().uuid);
        let file = dir.path().join("timeline.json");
        runtime
            .save_project(ProjectSaveRequest {
                path: file.to_string_lossy().into(),
                ui_state: None,
            })
            .unwrap();
        manager
            .apply(ExtensionChange::Disable {
                package: selection.package.clone(),
            })
            .unwrap();
        runtime
            .replace_project(ProjectReplacement {
                engine: load_sparse_project_file::<App, _>(&file).unwrap(),
                project_file: UiProjectFileSpec::default(),
                reason: "Reopen offline".into(),
                recover: false,
            })
            .unwrap();
        let snapshot = runtime.read_model().current_snapshot();
        let [sequence, level] = ids.map(|uuid| snapshot.nodes.iter().find(|n| n.uuid == uuid).unwrap().node_id);
        assert_eq!(value(&runtime, level), ParamValue::Float(0.625));
        let cues = child(&runtime, sequence, "cues");
        assert!(
            !runtime
                .apply_ui_transaction(create(cues, "golden.timeline.cue"), None)
                .unwrap()
                .acknowledgement
                .success
        );
        manager.apply(ExtensionChange::Enable { selection }).unwrap();
        let next = add(&runtime, cues, "golden.timeline.cue");
        assert_eq!(
            value(
                &runtime,
                child(&runtime, child(&runtime, next, TIMELINE_FIELDS), "instruction")
            ),
            default
        );
    }
}

#[test]
fn reject_cross_package_fields_and_missing_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = runtime(dir.path());
    let manager = runtime.extensions();
    for (owner, cue, tracks) in [
        ("studio.a", "studio.b:cue", "paths"),
        ("studio.b", "studio.b:cue", "unknown"),
    ] {
        let selection = manager
            .stage(package(owner, cue, tracks, ParamValue::Bool(false)))
            .unwrap();
        assert!(manager.apply(ExtensionChange::Enable { selection }).is_err());
    }
}
