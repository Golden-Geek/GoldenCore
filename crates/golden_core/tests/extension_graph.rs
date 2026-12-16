#![cfg(feature = "graph-extensions")]

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine, default_project_settings_tree, prepare_engine_for_runtime},
    application::ProductionRuntime,
    edit::NodeTree,
    extensions::{
        ArchiveLimits, ChoiceStatus, ContractResult, DiagnosticCode, ExecutionClass, ExtensionChange, ModuleExtensions,
        PackageArtifact, PackageSelection, PackageStore, describe_host, graph_combine_contract,
        prepare_graph_evaluator, register_graph_extensions,
    },
    graph::{
        GraphDocumentData, GraphDomain, GraphEdge, GraphEnvelope, GraphNode, GraphNodeId, GraphPortId,
        GraphTransaction, PortRef, ScalarGraph, ScalarGraphDomain, ScalarNode,
    },
    node::{DeclId, Folder, Node},
    parameter::{ParamValue, Parameter, ParameterChangeCheck, ParameterEnumDomainPolicy, ParameterEnumOption},
    ui_sync::UiProjectFileSpec,
};
use serde_json::json;

const CHOICE_PATH: &[&str] = &["graph", "scalar_combine"];
const BUILTIN: &str = "golden.graph:mean";
const ALTERNATIVE: &str = "studio.signals:combine";

golden_core::define_node_enum!(
    enum GraphApp {}
);
impl ProjectLifecycle for GraphApp {
    fn register_extension_modules(modules: &mut ModuleExtensions<'_>) -> ContractResult<()> {
        register_graph_extensions(modules, CHOICE_PATH)
    }

    fn project_settings_tree() -> Option<NodeTree> {
        let mut folder = Folder::new_schema_owned("Graph");
        folder.node_data_mut().meta.decl_id = DeclId(CHOICE_PATH[0].into());
        let default = ParamValue::Enum("default".into());
        let mut choice = Parameter::new("Scalar Combine", default.clone(), ParameterChangeCheck::ValueChange);
        choice.node_data_mut().meta.decl_id = DeclId(CHOICE_PATH[1].into());
        choice.constraints.enum_domain = Some(ParameterEnumDomainPolicy::Open);
        choice.constraints.enum_options = vec![ParameterEnumOption {
            variant_id: "default".into(),
            value: default,
            label: "Default".into(),
            tags: Vec::new(),
            ordering: None,
        }]
        .into();
        choice.control_modes_enabled = false;
        Some(default_project_settings_tree().with_child(NodeTree::new(folder).with_child(NodeTree::new(choice))))
    }
}

golden_core::define_node_enum!(
    enum CoreOnly {}
);
impl ProjectLifecycle for CoreOnly {}

fn stage(runtime: &ProductionRuntime<GraphApp>, version: &str, operator: &str) -> PackageSelection {
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":"studio.signals", "name":"Signal Operators", "version":version,
        "requires":[{"id":"golden.graph.scalar-combine","major":1}],
        "contributes":[{
            "id":"combine", "contract":"golden.graph.scalar-combine", "major":1, "kind":"provide", "execution":"graph",
            "data":{"operator":operator}
        }]
    }))
    .unwrap();
    let artifact = PackageArtifact::pack(manifest, Default::default(), ArchiveLimits::default()).unwrap();
    runtime.extensions().stage(artifact.archive_bytes().to_vec()).unwrap()
}

#[test]
fn omitted_graph_module_exposes_no_scalar_extension_contract() {
    let host = describe_host::<CoreOnly>().unwrap();
    assert!(!host.classes.contains(&ExecutionClass::Graph));
    assert!(
        host.contracts
            .iter()
            .all(|row| row.descriptor.key != graph_combine_contract())
    );
    let mut engine = create_new_project_engine::<CoreOnly>().unwrap();
    engine.prepare_extension_registry().unwrap();
    assert!(matches!(prepare_graph_evaluator(&engine), Err(error) if error.code == DiagnosticCode::Unavailable));
}

#[test]
fn selected_operator_evaluates_an_authored_graph_and_falls_back_after_removal() {
    let profile = tempfile::tempdir().unwrap();
    let mut engine = create_new_project_engine::<GraphApp>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    let runtime = ProductionRuntime::with_extension_store(
        engine,
        UiProjectFileSpec::default(),
        Some(PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap()),
    )
    .unwrap();
    let evaluator = || runtime.capture_app(prepare_graph_evaluator).unwrap().unwrap();
    let (authored, first, last) = chain();
    let envelope = GraphEnvelope::from_document(
        ScalarGraphDomain.domain_id(),
        ScalarGraphDomain.schema_version(),
        &authored,
    );
    let document = serde_json::to_string(&envelope).unwrap();
    let graph: ScalarGraph = serde_json::from_str::<GraphEnvelope<(), ScalarNode, ()>>(&document)
        .unwrap()
        .into_document(ScalarGraphDomain.domain_id(), ScalarGraphDomain.schema_version())
        .unwrap();

    let native = evaluator();
    assert_eq!(native.choice().status, ChoiceStatus::Default);
    assert_eq!(native.choice().effective.as_ref().unwrap().to_string(), BUILTIN);
    let baseline = native.evaluate(&graph).unwrap();
    assert_eq!(baseline[&first], 0.5);
    assert_eq!(baseline[&last], 0.375);

    let manager = runtime.extensions();
    let package = stage(&runtime, "1.0.0", "product");
    manager
        .apply(ExtensionChange::Enable {
            selection: package.clone(),
        })
        .unwrap();
    let report = manager.registry_report().unwrap();
    let selected_id = ALTERNATIVE.parse().unwrap();
    assert!(report.project_choices[0].candidates.contains(&selected_id));
    let intent = serde_json::from_value(json!({
        "kind":"setExtensionProjectChoice",
        "contract":graph_combine_contract(),
        "project_generation":report.project_generation,
        "registry_epoch":report.status.epoch,
        "expected":null,
        "requested":selected_id
    }))
    .unwrap();
    assert!(
        runtime
            .apply_ui_transaction(intent, None)
            .unwrap()
            .acknowledgement
            .success
    );
    let selected = evaluator();
    assert_eq!(selected.choice().status, ChoiceStatus::Selected);
    assert_eq!(selected.choice().effective.as_ref(), Some(&selected_id));
    let changed = selected.evaluate(&graph).unwrap();
    assert_eq!(changed[&first], 0.1875);
    assert_eq!(changed[&last], 0.046875);
    assert_eq!(graph.revision(), authored.revision());

    let epoch = runtime.extension_registry().epoch();
    let invalid = stage(&runtime, "1.0.1", "unbounded");
    let error = manager
        .apply(ExtensionChange::Update { selection: invalid })
        .unwrap_err();
    assert_eq!(error.code, DiagnosticCode::InvalidPayload, "{error:?}");
    assert_eq!(runtime.extension_registry().epoch(), epoch);
    assert_eq!(evaluator().evaluate(&graph).unwrap(), changed);

    let history = runtime.history_state().unwrap();
    manager
        .apply(ExtensionChange::Disable {
            package: package.package,
        })
        .unwrap();
    assert_eq!(selected.evaluate(&graph).unwrap(), baseline);
    let fallback = evaluator();
    assert_eq!(fallback.choice().status, ChoiceStatus::Fallback);
    assert_eq!(fallback.choice().requested.as_ref(), Some(&selected_id));
    assert_eq!(fallback.choice().effective.as_ref().unwrap().to_string(), BUILTIN);
    assert_eq!(fallback.evaluate(&graph).unwrap(), baseline);
    assert_eq!(
        manager.registry_report().unwrap().project_choices[0].choice,
        *fallback.choice()
    );
    assert_eq!(runtime.history_state().unwrap(), history);
}

#[test]
fn evaluator_rejects_invalid_topology_and_oversized_graphs() {
    let mut engine = create_new_project_engine::<GraphApp>().unwrap();
    prepare_engine_for_runtime(&mut engine).unwrap();
    engine.prepare_extension_registry().unwrap();
    let evaluator = prepare_graph_evaluator(&engine).unwrap();

    let mut graph = ScalarGraph::new(());
    let left = GraphNode::new(ScalarNode::Combine);
    let right = GraphNode::new(ScalarNode::Combine);
    let (left_id, right_id) = (left.id, right.id);
    let mut edit = GraphTransaction::for_document(&graph);
    edit.insert_node(left, None);
    edit.insert_node(right, None);
    edit.commit(&mut graph, &ScalarGraphDomain).unwrap();
    assert_eq!(
        evaluator.evaluate(&graph).unwrap_err().code,
        DiagnosticCode::InvalidPayload
    );

    let mut edit = GraphTransaction::for_document(&graph);
    edit.connect(edge(left_id, right_id, ScalarGraphDomain::LEFT));
    edit.connect(edge(right_id, left_id, ScalarGraphDomain::LEFT));
    edit.commit(&mut graph, &ScalarGraphDomain).unwrap();
    assert_eq!(evaluator.evaluate(&graph).unwrap_err().code, DiagnosticCode::Cycle);

    let (valid, _, last) = chain();
    let mut invalid = GraphDocumentData::from_document(&valid);
    let edge = invalid.edges.values_mut().find(|edge| edge.to.node == last).unwrap();
    edge.from.port = ScalarGraphDomain::LEFT;
    let reopened = invalid.into_document().unwrap();
    assert_eq!(
        evaluator.evaluate(&reopened).unwrap_err().code,
        DiagnosticCode::InvalidPayload
    );

    let mut oversized = ScalarGraph::new(());
    let mut edit = GraphTransaction::for_document(&oversized);
    for _ in 0..1025 {
        edit.insert_node(GraphNode::new(ScalarNode::Constant(0.0)), None);
    }
    edit.commit(&mut oversized, &ScalarGraphDomain).unwrap();
    assert_eq!(
        evaluator.evaluate(&oversized).unwrap_err().code,
        DiagnosticCode::InvalidPayload
    );
}

fn edge(from: GraphNodeId, to: GraphNodeId, input: GraphPortId) -> GraphEdge<()> {
    GraphEdge::new(
        PortRef::new(from, ScalarGraphDomain::OUTPUT),
        PortRef::new(to, input),
        (),
    )
}

fn chain() -> (ScalarGraph, GraphNodeId, GraphNodeId) {
    let mut graph = ScalarGraph::new(());
    let low = GraphNode::new(ScalarNode::Constant(0.25));
    let high = GraphNode::new(ScalarNode::Constant(0.75));
    let first = GraphNode::new(ScalarNode::Combine);
    let last = GraphNode::new(ScalarNode::Combine);
    let (low_id, high_id, first_id, last_id) = (low.id, high.id, first.id, last.id);
    let mut edit = GraphTransaction::for_document(&graph);
    for node in [last, first, low, high] {
        edit.insert_node(node, None);
    }
    edit.connect(edge(low_id, first_id, ScalarGraphDomain::LEFT));
    edit.connect(edge(high_id, first_id, ScalarGraphDomain::RIGHT));
    edit.connect(edge(first_id, last_id, ScalarGraphDomain::LEFT));
    edit.connect(edge(low_id, last_id, ScalarGraphDomain::RIGHT));
    edit.commit(&mut graph, &ScalarGraphDomain).unwrap();
    (graph, first_id, last_id)
}
