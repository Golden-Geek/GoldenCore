use std::{cell::RefCell, sync::mpsc, time::Duration};

use golden_core::{
    app::{PROJECT_SETTINGS_DECL_ID, ProjectLifecycle, default_project_settings_tree},
    edit::{Edit, NodeTree},
    engine::Engine,
    extensions::{
        Cardinality, ContractDescriptor, ContractKey, ContractResult, ExecutionClass, ExtensionBuilder, FallbackPolicy,
        FeatureBudget, NativeSchema, Participation, PreparationPolicy, RetirementPolicy, SelectionScope,
    },
    node::{DeclId, Node, NodeId},
    parameter::{
        ParamValue, Parameter, ParameterChangeCheck, ParameterEnumDomainPolicy, ParameterEnumOption,
        ParameterEventBehaviour,
    },
    ui_sync::UiEditIntent,
};
use serde_json::{Value, json};

pub const IDENTITY: &str = "fixture.core:identity";
pub const DOUBLE: &str = "fixture.core:double";
const CHOICE: &str = "level_transform";
const DEFAULT: &str = "default";

#[golden_core::node("level")]
#[children(value: f64 = 3.0 [0.0..10.0] (constraint_policy = "reject");)]
pub struct Level {}

#[golden_core::node("level", from_struct)]
impl Node for Level {}

impl Level {
    pub fn value_id(&self) -> NodeId {
        self.value.id()
    }
}

golden_core::define_node_enum!(
    pub enum FixtureNode {
        Level,
    }
);

#[derive(Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct LevelInput {
    pub value: f64,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct LevelOutput {
    #[serde(deserialize_with = "decode_level_reply")]
    pub value: f64,
}

type ReplyPause = (mpsc::Sender<()>, mpsc::Receiver<()>);

thread_local! {
    static REPLY_PAUSE: RefCell<Option<ReplyPause>> = const { RefCell::new(None) };
}

pub fn pause_next_level_reply(entered: mpsc::Sender<()>, release: mpsc::Receiver<()>) {
    REPLY_PAUSE.with(|pause| *pause.borrow_mut() = Some((entered, release)));
}

fn decode_level_reply<'de, D: serde::Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    let value = <f64 as serde::Deserialize>::deserialize(input)?;
    if let Some((entered, release)) = REPLY_PAUSE.with(|pause| pause.borrow_mut().take()) {
        entered.send(()).map_err(serde::de::Error::custom)?;
        release
            .recv_timeout(Duration::from_secs(8))
            .map_err(serde::de::Error::custom)?;
    }
    if let Some(directory) = std::env::var_os("GOLDEN_EXTENSION_FIXTURE_GATE") {
        let directory = std::path::PathBuf::from(directory);
        match std::fs::rename(directory.join("reply.arm"), directory.join("reply.ready")) {
            Ok(()) => {
                let until = std::time::Instant::now() + Duration::from_secs(8);
                while !directory.join("reply.resume").exists() {
                    if std::time::Instant::now() >= until {
                        return Err(serde::de::Error::custom("Level fixture reply was not released"));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(serde::de::Error::custom(error)),
        }
    }
    Ok(value)
}

pub fn key() -> ContractKey {
    "fixture.level.transform@1".parse().unwrap()
}

pub fn register(builder: &mut ExtensionBuilder<'_>, class: ExecutionClass, duplicate: bool) -> ContractResult<()> {
    register_level_decision(builder, class, duplicate, true)
}

pub fn register_level_decision(
    builder: &mut ExtensionBuilder<'_>,
    class: ExecutionClass,
    duplicate: bool,
    native_double: bool,
) -> ContractResult<()> {
    register_decision(builder, class, duplicate, native_double, false)
}

pub fn register_composable_level_decision(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
    register_decision(builder, ExecutionClass::Rust, false, false, true)
}

fn register_decision(
    builder: &mut ExtensionBuilder<'_>,
    class: ExecutionClass,
    duplicate: bool,
    native_double: bool,
    composable: bool,
) -> ContractResult<()> {
    let input = NativeSchema::record_field(
        "value",
        |input: &LevelInput| &input.value,
        NativeSchema::number(Some(0.0), Some(10.0)),
    );
    let output = NativeSchema::record_field(
        "value",
        |output: &LevelOutput| &output.value,
        NativeSchema::number(None, None),
    );
    let mut descriptor = ContractDescriptor {
        owner: "fixture".parse().unwrap(),
        key: key(),
        minor: 0,
        documentation: "Derive an authored Level proposal.".into(),
        input: input.document().clone(),
        output: output.document().clone(),
        contribution: None,
        participation: [Participation::Provide].into(),
        cardinality: Cardinality::Single,
        selection: SelectionScope::Project,
        classes: if class == ExecutionClass::Rust {
            [
                ExecutionClass::Rust,
                ExecutionClass::QuickJs,
                #[cfg(feature = "wasm-extensions")]
                ExecutionClass::Wasm,
            ]
            .into()
        } else {
            [class].into()
        },
        budget: FeatureBudget {
            max_input_bytes: 1024,
            max_output_bytes: 1024,
            timeout_ms: 2_000,
        },
        permissions: Vec::new(),
        default_implementation: Some(IDENTITY.parse().unwrap()),
        fallback: FallbackPolicy::UseBuiltIn,
        preparation: PreparationPolicy::Prepare,
        retirement: RetirementPolicy::Cancel,
    };
    let handle = if composable {
        descriptor.participation.insert(Participation::Modify);
        builder.composable_decision(descriptor, input, output)?
    } else {
        builder.decision(descriptor, input, output)?
    };
    builder.builtin(&handle, IDENTITY.parse().unwrap(), |input| {
        Ok(LevelOutput { value: input.value })
    })?;
    if native_double {
        builder.builtin(&handle, DOUBLE.parse().unwrap(), |input| {
            Ok(LevelOutput {
                value: input.value * 2.0,
            })
        })?;
    }
    if duplicate {
        builder.builtin(&handle, IDENTITY.parse().unwrap(), |_| unreachable!())?;
    }
    builder.bind_project_choice(&handle, &[CHOICE])?;
    Ok(())
}

impl ProjectLifecycle for FixtureNode {
    fn application_id() -> &'static str {
        "fixture"
    }

    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        register(builder, ExecutionClass::Rust, false)
    }

    fn project_settings_tree() -> Option<NodeTree> {
        Some(settings_tree(true))
    }

    fn initialize_new_project(engine: &mut Engine<Self>) -> Result<(), String> {
        engine.add_node(Level::new().into(), Some(engine.root));
        engine.apply_edits().map_err(|error| error.to_string())
    }

    fn apply_app_operation(
        engine: &mut Engine<Self>,
        namespace: &str,
        operation: &str,
        payload: Value,
    ) -> Result<Value, String> {
        if namespace != "fixture" || operation != "apply" {
            return Err("unsupported Level operation".into());
        }
        let target: NodeId = serde_json::from_value(payload).map_err(|error| error.to_string())?;
        let Some(Self::Level(level)) = engine.nodes.get(target) else {
            return Err("Apply requires a Level item".into());
        };
        let value = level.value_id();
        let snapshot = parameter(engine, value);
        let ParamValue::Float(current) = snapshot.value else {
            return Err("Level must be a Float".into());
        };
        let ParamValue::Enum(choice) = parameter(engine, choice_id(engine)).value else {
            return Err("Level transform must be a choice".into());
        };
        let choice = (choice != DEFAULT)
            .then(|| choice.parse())
            .transpose()
            .map_err(|_| "invalid Level transform identity")?;
        let registry = engine.extension_registry().ok_or("extensions are unavailable")?;
        let decision = registry
            .decision::<LevelInput, LevelOutput>(&key())
            .map_err(|error| error.to_string())?;
        let result = decision
            .invoke(choice.as_ref(), LevelInput { value: current })
            .map_err(|error| error.to_string())?;
        let proposed = ParamValue::Float(result.output.value);
        // An Apply proposal must satisfy the live parameter exactly. Ordinary
        // parameter edits may adapt incoming numbers to the authored bounds.
        if snapshot.constraints.normalize_ref(&proposed)?.as_ref() != &proposed {
            return Err("Level proposal requires normalization".into());
        }
        if result.output.value != current {
            engine.edits.push(Edit::SetParam {
                node: value,
                value: proposed,
                behaviour: ParameterEventBehaviour::Append,
            });
        }
        Ok(json!({"value":result.output.value, "implementation":result.implementation}))
    }
}

pub fn settings_tree(native_double: bool) -> NodeTree {
    let mut choice = Parameter::new(
        "Level transform",
        ParamValue::Enum(DEFAULT.into()),
        ParameterChangeCheck::ValueChange,
    );
    choice.node_data_mut().meta.decl_id = DeclId(CHOICE.into());
    choice.constraints.enum_domain = Some(ParameterEnumDomainPolicy::Open);
    choice.constraints.enum_options = [(DEFAULT, "Default"), (IDENTITY, "Identity"), (DOUBLE, "Double")]
        .into_iter()
        .filter(|(id, _)| native_double || *id != DOUBLE)
        .map(|(id, label)| ParameterEnumOption {
            variant_id: id.into(),
            value: ParamValue::Enum(id.into()),
            label: label.into(),
            tags: Vec::new(),
            ordering: None,
        })
        .collect::<Vec<_>>()
        .into();
    choice.control_modes_enabled = false;
    default_project_settings_tree().with_child(NodeTree::new(choice))
}

pub fn level_ids(engine: &Engine<FixtureNode>) -> (NodeId, NodeId) {
    engine
        .nodes
        .iter()
        .find_map(|(id, node)| match node {
            FixtureNode::Level(level) => Some((id, level.value_id())),
            _ => None,
        })
        .unwrap()
}

pub fn choice_id<T: Node>(engine: &Engine<T>) -> NodeId {
    let tree = engine.process_tree_snapshot();
    let settings = tree
        .find_child_by_decl_id(engine.root, PROJECT_SETTINGS_DECL_ID)
        .unwrap();
    tree.find_child_by_decl_id(settings, CHOICE).unwrap()
}

pub fn parameter<T: Node>(engine: &Engine<T>, id: NodeId) -> golden_core::parameter::ParameterSnapshot {
    engine.nodes.get(id).unwrap().engine_param_snapshot().unwrap()
}

pub fn value<T: Node>(engine: &Engine<T>, id: NodeId) -> ParamValue {
    parameter(engine, id).value
}

pub fn apply(level: NodeId) -> UiEditIntent {
    UiEditIntent::InvokeAppOperation {
        namespace: "fixture".into(),
        operation: "apply".into(),
        payload: json!(level),
    }
}
