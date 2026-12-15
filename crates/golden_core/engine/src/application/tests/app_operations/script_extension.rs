use std::sync::{Mutex, mpsc};

use super::*;
use crate::{
    application::{ExtensionAppOperation, ExtensionDecisionCommand, ExtensionParameterWrite},
    extensions::{
        Cardinality, ContractDescriptor, ContractResult, ExecutionClass, ExtensionBuilder, FallbackPolicy,
        FeatureBudget, NativeSchema, Participation, PreparationPolicy, RetirementPolicy, SelectionScope,
    },
    node::NodeUuid,
    parameter::{Parameter, ParameterChangeCheck},
    script::{ScriptNode, ScriptNodeConfig, ScriptSource, app_operations::ScriptAppOperationState},
};

type ReplyGate = (mpsc::Sender<()>, mpsc::Receiver<()>);
static REPLY_GATE: Mutex<Option<ReplyGate>> = Mutex::new(None);

crate::define_node_enum!(
    enum ExtensionScriptNode {}
);

impl ProjectLifecycle for ExtensionScriptNode {
    fn application_id() -> &'static str {
        "script-fixture"
    }

    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        let schema = NativeSchema::number(Some(0.0), Some(10.0));
        let handle = builder.decision(
            ContractDescriptor {
                owner: "script-fixture".parse().unwrap(),
                key: "script-fixture.level.scale@1".parse().unwrap(),
                minor: 0,
                documentation: "Scale the fixture value".into(),
                input: schema.document().clone(),
                output: schema.document().clone(),
                contribution: None,
                participation: [Participation::Provide].into(),
                cardinality: Cardinality::Single,
                selection: SelectionScope::Project,
                classes: [ExecutionClass::Rust].into(),
                budget: FeatureBudget {
                    max_input_bytes: 64,
                    max_output_bytes: 64,
                    timeout_ms: 1_000,
                },
                permissions: Vec::new(),
                default_implementation: Some("script-fixture:double".parse().unwrap()),
                fallback: FallbackPolicy::UseBuiltIn,
                preparation: PreparationPolicy::Prepare,
                retirement: RetirementPolicy::Cancel,
            },
            schema,
            NativeSchema::number(Some(0.0), Some(10.0)),
        )?;
        builder.builtin(&handle, "script-fixture:double".parse().unwrap(), |input| {
            let gate = REPLY_GATE.lock().unwrap().take();
            if let Some((entered, release)) = gate {
                entered.send(()).map_err(|error| error.to_string())?;
                release
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(|error| error.to_string())?;
            }
            Ok(input * 2.0)
        })
    }

    fn extension_app_operation(
        namespace: &str,
        operation: &str,
        payload: &Value,
    ) -> Option<Result<ExtensionAppOperation<Self>, String>> {
        if (namespace, operation) != ("fixture", "scale") {
            return None;
        }
        Some(
            serde_json::from_value::<NodeUuid>(payload.clone())
                .map(|target| {
                    ExtensionAppOperation::decision(
                        ExtensionDecisionCommand {
                            label: "Scale Level".into(),
                            key: "script-fixture.level.scale@1".parse().unwrap(),
                            target,
                            cancellation: Default::default(),
                        },
                        |engine: &Engine<Self>, node| {
                            let Some(ParamValue::Float(value)) = engine
                                .nodes
                                .get(node)
                                .and_then(Node::engine_param_snapshot)
                                .map(|param| param.value)
                            else {
                                return Err("target must be a Float".into());
                            };
                            Ok((None, value))
                        },
                        move |_, _, output: &f64| {
                            Ok(vec![ExtensionParameterWrite {
                                target,
                                value: ParamValue::Float(*output),
                            }])
                        },
                    )
                })
                .map_err(|error| error.to_string()),
        )
    }
}

#[test]
fn removing_the_requesting_script_fences_a_completed_extension_decision() {
    let (entered, parked) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    *REPLY_GATE.lock().unwrap() = Some((entered, release));
    let mut engine = crate::app::create_new_project_engine::<ExtensionScriptNode>().unwrap();
    let value = Parameter::new("Level", ParamValue::Float(3.0), ParameterChangeCheck::ValueChange);
    let target = value.node_data().meta.uuid;
    engine.add_node(value.into(), Some(engine.root));
    let mut script = ScriptNode::new(
        "Caller",
        ScriptNodeConfig {
            source: ScriptSource::Inline {
                text: format!(
                    "function init() {{ gc.invokeAppOperation('scale-once','fixture','scale',{}); }}",
                    serde_json::to_string(&target).unwrap()
                ),
            },
        },
    );
    script.budgets.max_wall_time_us_per_load = 1_000_000;
    script.budgets.max_wall_time_us_per_callback = 1_000_000;
    let source = script.node_data().meta.uuid;
    engine.add_node(script.into(), Some(engine.root));
    engine.apply_edits().unwrap();
    let runtime = ProductionRuntime::new(engine, UiProjectFileSpec::default()).unwrap();
    runtime.run_tick(Duration::from_millis(10)).unwrap();
    parked.recv_timeout(Duration::from_secs(5)).unwrap();
    // Keep the worker receipt to observe the rejection after the requesting runtime is gone.
    let (source, reply) = runtime
        .call_engine(move |engine| {
            let pending = engine.pending_script_app_operations.pop_front().unwrap();
            let ScriptAppOperationState::Running(reply) = pending.state else {
                panic!("decision was not started")
            };
            (engine.node_id_by_uuid(source).unwrap(), reply)
        })
        .unwrap();
    assert!(
        runtime
            .apply_ui_transaction(UiEditIntent::RemoveNode { node: source }, None)
            .unwrap()
            .acknowledgement
            .success
    );
    let before = runtime.read_model().current_cursor();
    let history = runtime.history_state().unwrap();
    resume.send(()).unwrap();
    let rejected = reply.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(
        rejected.arc()["args"][0],
        json!({
            "request_id": "scale-once", "status": "rejected",
            "message": "Cancelled: requesting script is no longer active"
        })
    );
    assert_eq!(runtime.read_model().current_cursor(), before);
    assert_eq!(runtime.history_state().unwrap(), history);
    assert_eq!(
        runtime
            .capture_app(move |engine| {
                engine
                    .nodes
                    .get(engine.node_id_by_uuid(target).unwrap())
                    .unwrap()
                    .engine_param_snapshot()
                    .unwrap()
                    .value
            })
            .unwrap(),
        ParamValue::Float(3.0)
    );
}
