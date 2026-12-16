use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    engine::Engine,
    extensions::{
        Cardinality, ChoiceRequest, ContractDescriptor, ContractKey, ContractResult, DecisionChoice, Diagnostic,
        DiagnosticCode, DiagnosticPhase, ExecutionClass, FallbackPolicy, FeatureBudget, Field, ModuleExtensions,
        Participation, PreparationPolicy, PreparedDecision, RetirementPolicy, Schema, SchemaDocument, SelectionScope,
    },
    graph::{
        GraphChangeSet, GraphDiagnostic, GraphDocument, GraphDomain, GraphNodeId, GraphPortId, PortDefinition,
        PortDirection, PortRef, PortSchema, stable_topological_order,
    },
    node::Node,
};

const MAX_NODES: usize = 1024;
const MAX_EDGES: usize = 2 * MAX_NODES;

/// A node in a directed graph of normalized scalar values.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScalarNode {
    /// Supplies a finite scalar in `0..=1`.
    Constant(f64),
    /// Combines the two connected inputs using the project's selected operator.
    Combine,
}

/// A normal Golden Graph document with typed scalar-node payloads.
pub type ScalarGraph = GraphDocument<(), ScalarNode, ()>;

/// Semantic adapter for authoring scalar graphs through Golden Graph transactions.
pub struct ScalarGraphDomain;

impl ScalarGraphDomain {
    /// First input of a Combine node.
    pub const LEFT: GraphPortId = GraphPortId::from_uuid(Uuid::from_u128(1));
    /// Second input of a Combine node.
    pub const RIGHT: GraphPortId = GraphPortId::from_uuid(Uuid::from_u128(2));
    /// Output of either kind of scalar node.
    pub const OUTPUT: GraphPortId = GraphPortId::from_uuid(Uuid::from_u128(3));
}

impl GraphDomain for ScalarGraphDomain {
    type GraphData = ();
    type NodeData = ScalarNode;
    type PortData = ();
    type EdgeData = ();

    fn domain_id(&self) -> &'static str {
        "golden.graph.scalar"
    }

    fn schema_version(&self) -> u32 {
        1
    }

    fn node_ports(&self, node: &ScalarNode, _: &ScalarGraph) -> PortSchema<()> {
        let output = PortDefinition {
            id: Self::OUTPUT,
            direction: PortDirection::Output,
            data: (),
        };
        let ports = if matches!(node, ScalarNode::Combine) {
            let input = |id| PortDefinition {
                id,
                direction: PortDirection::Input,
                data: (),
            };
            vec![input(Self::LEFT), input(Self::RIGHT), output]
        } else {
            vec![output]
        };
        PortSchema { ports }
    }

    fn validate_connection(&self, _: &ScalarGraph, from: PortRef, to: PortRef) -> Result<(), GraphDiagnostic> {
        if from.node == to.node {
            return Err(
                GraphDiagnostic::error("self_connection", "Scalar graph nodes cannot feed themselves.")
                    .at_node(from.node),
            );
        }
        Ok(())
    }

    fn validate_graph(&self, graph: &ScalarGraph, changes: &GraphChangeSet) -> Vec<GraphDiagnostic> {
        changes
            .inserted_nodes
            .union(&changes.updated_nodes)
            .filter_map(|&id| {
                let ScalarNode::Constant(value) = graph.node(id)?.data else {
                    return None;
                };
                (!(0.0..=1.0).contains(&value)).then(|| {
                    GraphDiagnostic::error("scalar_bounds", "A scalar constant must be in 0 through 1.").at_node(id)
                })
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Combine {
    Mean,
    Product,
}

/// Prepared selection of an operator for a bounded scalar graph evaluation.
pub struct PreparedGraphEvaluator(PreparedDecision<Combine>);

impl PreparedGraphEvaluator {
    /// Requested and effective operator at preparation time.
    pub fn choice(&self) -> &DecisionChoice {
        &self.0.choice
    }

    /// Evaluates a complete graph in public topological order, returning the value of every node.
    /// A retired operator uses the native mean at the next evaluation. An operator retired
    /// during evaluation cannot publish partial or stale output.
    pub fn evaluate(&self, graph: &ScalarGraph) -> ContractResult<BTreeMap<GraphNodeId, f64>> {
        let operator = self.0.live_value().copied();
        let values = evaluate_scalar_graph(graph, operator.unwrap_or(Combine::Mean))?;
        if operator.is_some() {
            self.0.value()?;
        }
        Ok(values)
    }
}

fn evaluate_scalar_graph(graph: &ScalarGraph, operator: Combine) -> ContractResult<BTreeMap<GraphNodeId, f64>> {
    let invalid = |message| {
        Box::new(Diagnostic::new(
            DiagnosticPhase::Invoke,
            DiagnosticCode::InvalidPayload,
            message,
        ))
    };
    if graph.nodes().len() > MAX_NODES || graph.edges().len() > MAX_EDGES {
        return Err(invalid(format!(
            "Scalar graphs admit up to {MAX_NODES} nodes and {MAX_EDGES} edges."
        )));
    }
    let order = stable_topological_order(graph).map_err(|_| {
        Box::new(Diagnostic::new(
            DiagnosticPhase::Invoke,
            DiagnosticCode::Cycle,
            "Scalar graph has a cycle.",
        ))
    })?;
    let mut values = BTreeMap::new();
    for node in order {
        let value = match graph.node(node).expect("topology contains graph nodes").data {
            ScalarNode::Constant(value) => {
                if !(0.0..=1.0).contains(&value) || graph.incoming_edges(node).next().is_some() {
                    return Err(invalid(format!(
                        "Node {node} needs a normalized constant with no incoming edges."
                    )));
                }
                value
            }
            ScalarNode::Combine => {
                let input = |port| {
                    graph
                        .incoming_edges_for_port(PortRef::new(node, port))
                        .next()
                        .and_then(|edge| graph.edge(edge))
                        .filter(|edge| edge.from.port == ScalarGraphDomain::OUTPUT)
                        .and_then(|edge| values.get(&edge.from.node).copied())
                };
                let (Some(left), Some(right)) = (input(ScalarGraphDomain::LEFT), input(ScalarGraphDomain::RIGHT))
                else {
                    return Err(invalid(format!("Node {node} needs a scalar source for each input.")));
                };
                if graph.incoming_edges(node).count() != 2 {
                    return Err(invalid(format!("Node {node} needs exactly two incoming edges.")));
                }
                match operator {
                    Combine::Mean => (left + right) * 0.5,
                    Combine::Product => left * right,
                }
            }
        };
        values.insert(node, value);
    }
    Ok(values)
}

/// The project-scoped contract for combining two normalized graph values.
pub fn graph_combine_contract() -> ContractKey {
    "golden.graph.scalar-combine@1".parse().expect("Graph combine contract")
}

/// Registers the native mean and portable scalar operators. The host supplies
/// the path of its writable open enum below Project Settings.
pub fn register_graph_extensions(modules: &mut ModuleExtensions<'_>, provider_path: &[&str]) -> ContractResult<()> {
    let record = |fields| SchemaDocument {
        root: Schema::Record { fields },
        definitions: Vec::new(),
    };
    let normalized = |name: &str| Field {
        name: name.into(),
        required: true,
        schema: Schema::Number {
            min: Some(0.0),
            max: Some(1.0),
        },
    };
    let key = graph_combine_contract();
    let descriptor = ContractDescriptor {
        owner: "golden.graph".parse().expect("Graph namespace"),
        key: key.clone(),
        minor: 0,
        documentation: "Combine two normalized scalar inputs during a Golden Graph evaluation.".into(),
        input: record(vec![normalized("left"), normalized("right")]),
        output: record(vec![normalized("value")]),
        contribution: Some(record(vec![Field {
            name: "operator".into(),
            required: true,
            schema: Schema::Enum {
                keys: ["mean", "product"]
                    .map(|name| name.parse().expect("Graph operator name"))
                    .into(),
            },
        }])),
        participation: [Participation::Provide].into(),
        cardinality: Cardinality::Single,
        selection: SelectionScope::Project,
        classes: [ExecutionClass::Graph].into(),
        budget: FeatureBudget {
            max_input_bytes: 128,
            max_output_bytes: 128,
            timeout_ms: 100,
        },
        permissions: Vec::new(),
        default_implementation: Some("golden.graph:mean".parse().expect("Graph default")),
        fallback: FallbackPolicy::UseBuiltIn,
        preparation: PreparationPolicy::Prepare,
        retirement: RetirementPolicy::Cancel,
    };
    modules.prepared_decision(descriptor, Combine::Mean, |input| {
        match input
            .binding
            .declaration
            .data
            .as_ref()
            .and_then(|data| data["operator"].as_str())
        {
            Some("mean") => Ok(Combine::Mean),
            Some("product") => Ok(Combine::Product),
            _ => Err(Box::new(Diagnostic::new(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidPayload,
                "unknown Graph scalar operator",
            ))),
        }
    })?;
    modules.bind_prepared_project_choice(&key, provider_path)
}

/// Resolves the Project Settings choice before evaluating a scalar graph.
pub fn prepare_graph_evaluator<T: Node>(engine: &Engine<T>) -> ContractResult<PreparedGraphEvaluator> {
    let key = graph_combine_contract();
    let requested = engine.requested_project_provider(&key)?;
    let registry = engine.extension_registry().expect("a bound choice has a registry");
    registry
        .select_prepared_decision(&key, ChoiceRequest::Selected(requested.as_ref()))
        .map(PreparedGraphEvaluator)
}
