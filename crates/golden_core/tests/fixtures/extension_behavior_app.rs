#[path = "extension_level.rs"]
#[allow(dead_code)]
pub mod level;

use golden_core::{
    app::{PROJECT_SETTINGS_DECL_ID, ProjectLifecycle},
    application::{
        ApplicationError, ExtensionAppOperation, ExtensionDecisionCommand, ExtensionDecisionReceipt,
        ExtensionObservationScope, ExtensionObservationTarget, ExtensionParameterWrite, ProductionRuntime,
    },
    edit::NodeTree,
    engine::Engine,
    extensions::{
        AUTHORED_ITEM_KIND, CommandPlacement, CommandShortcut, ContractResult, Diagnostic, DiagnosticCode,
        DiagnosticPhase, ExtensionBuilder, ExtensionItemCommand, LocalId, ModifierScope, ModifierSelection,
        ModifierStage, QualifiedId,
    },
    node::{DeclId, Folder, Node, NodeId, NodeUuid, UserContainerRules},
    parameter::{ParamValue, Parameter, ParameterChangeCheck},
    script::{ScriptNode, ScriptNodeConfig, ScriptSource},
    ui_sync::UiEditIntent,
};
use level::{Level, LevelInput, LevelOutput};

pub const DOUBLE: &str = "studio.levels:double";
pub const LEVEL_DRIVER: &str = "level_driver";
pub const LEVEL_REPLY: &str = "fixture-level-reply";
const MODIFIER_ROWS: [&str; 2] = ["plus-one", "times-two"];

#[golden_core::node("level_workbench_root")]
pub struct Root {}

#[golden_core::node("level_workbench_root", from_struct)]
impl Node for Root {
    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&["folder", AUTHORED_ITEM_KIND]))
    }
}

golden_core::define_node_enum!(
    pub enum BehaviorNode {
        Level,
        Root,
    }
);

impl ProjectLifecycle for BehaviorNode {
    fn application_id() -> &'static str {
        "fixture"
    }

    fn create_project_root() -> Self {
        let mut root = Root::new();
        root.node_data_mut().meta.label = "Root".into();
        root.into()
    }

    fn register_extensions(builder: &mut ExtensionBuilder<'_>) -> ContractResult<()> {
        level::register_composable_level_decision(builder)?;
        builder.item_decision_command(
            ExtensionItemCommand {
                id: "fixture.core:apply-level".parse().unwrap(),
                label: "Apply Level transform".into(),
                contract: level::key(),
                target_node_type: "level".into(),
                target_authored_type: None,
                placements: [
                    CommandPlacement::Menu,
                    CommandPlacement::Toolbar,
                    CommandPlacement::NodeContext,
                ]
                .into(),
                suggested_shortcut: Some(CommandShortcut {
                    key: "z".into(),
                    primary: true,
                    alt: false,
                    shift: false,
                }),
            },
            observe,
            propose,
        )
    }

    fn project_settings_tree() -> Option<NodeTree> {
        Some(
            level::settings_tree(false)
                .with_child(modifier_folder("Input modifiers", "input_modifiers", &MODIFIER_ROWS))
                .with_child(modifier_folder(
                    "Output modifiers",
                    "output_modifiers",
                    &["subtract-one"],
                )),
        )
    }

    fn extension_observation_scope(scope: &LocalId) -> Option<ExtensionObservationScope> {
        (scope.as_str() == "levels").then(|| ExtensionObservationScope {
            feature: level::key(),
            target_type: ExtensionObservationTarget::Native("level".into()),
            fields: [DeclId("value".into())].into(),
        })
    }

    fn extension_modifier_selections(engine: &Engine<Self>) -> ContractResult<Vec<ModifierSelection>> {
        let tree = engine.process_tree_snapshot();
        let Some(settings) = tree.find_child_by_decl_id(engine.root, PROJECT_SETTINGS_DECL_ID) else {
            return Ok(Vec::new());
        };
        let mut selections = Vec::new();
        for (stage, folder) in [
            (ModifierStage::Input, "input_modifiers"),
            (ModifierStage::Output, "output_modifiers"),
        ] {
            let Some(folder) = tree.find_child_by_decl_id(settings, folder) else {
                continue;
            };
            let mut selected = Vec::new();
            for &row in tree.child_ids_slice(folder) {
                let Some(enabled) = tree.find_child_by_decl_id(row, "selected") else {
                    continue;
                };
                if level::value(engine, enabled) == ParamValue::Bool(true) {
                    let implementation = tree
                        .find_child_by_decl_id(row, "implementation")
                        .map(|key| level::value(engine, key));
                    let Some(ParamValue::Enum(key)) = implementation else {
                        return Err(invalid_modifier_row());
                    };
                    selected.push(key.parse().map_err(|_| invalid_modifier_row())?);
                }
            }
            selections.push(ModifierSelection {
                contract: level::key(),
                stage,
                scope: ModifierScope::Project,
                enabled: selected.iter().cloned().collect(),
                user_order: selected,
            });
        }
        Ok(selections)
    }

    fn initialize_new_project(engine: &mut Engine<Self>) -> Result<(), String> {
        engine.add_node(Level::new().into(), Some(engine.root));
        let mut script = ScriptNode::new(
            "Level driver",
            ScriptNodeConfig {
                source: ScriptSource::Inline {
                    text: include_str!("level_driver.js").into(),
                },
            },
        );
        script.node_data_mut().meta.decl_id = DeclId(LEVEL_DRIVER.into());
        script.budgets.max_wall_time_us_per_load = 1_000_000;
        script.budgets.max_wall_time_us_per_callback = 1_000_000;
        engine.add_node(script.into(), Some(engine.root));
        engine.apply_edits().map_err(|error| error.to_string())
    }

    fn extension_app_operation(
        namespace: &str,
        operation: &str,
        payload: &serde_json::Value,
    ) -> Option<Result<ExtensionAppOperation<Self>, String>> {
        if (namespace, operation) != ("fixture", "apply-level") {
            return None;
        }
        Some(
            serde_json::from_value(payload["target"].clone())
                .map(|target| ExtensionAppOperation::decision(command(target), observe, propose))
                .map_err(|error| error.to_string()),
        )
    }

    fn validate_ui_intent(_engine: &Engine<Self>, intent: &UiEditIntent) -> Result<(), String> {
        if matches!(
            intent,
            UiEditIntent::SetParam {
                value: ParamValue::Float(8.0),
                ..
            }
        ) {
            return Err("fixture app policy rejects 8".into());
        }
        Ok(())
    }
}

fn modifier_folder(name: &str, id: &str, rows: &[&str]) -> NodeTree {
    let mut folder = Folder::new(name);
    folder.node_data_mut().meta.decl_id = DeclId(id.into());
    let mut folder = NodeTree::new(folder);
    for &id in rows {
        let mut row = Folder::new(id);
        row.node_data_mut().meta.decl_id = DeclId(id.into());
        let mut selected = Parameter::new(
            "Include modifier",
            ParamValue::Bool(false),
            ParameterChangeCheck::ValueChange,
        );
        selected.node_data_mut().meta.decl_id = DeclId("selected".into());
        selected.control_modes_enabled = false;
        let mut implementation = Parameter::new(
            "Implementation",
            ParamValue::Enum(format!("studio.arithmetic:{id}")),
            ParameterChangeCheck::ValueChange,
        );
        implementation.node_data_mut().meta.decl_id = DeclId("implementation".into());
        implementation.control_modes_enabled = false;
        folder = folder.with_child(
            NodeTree::new(row)
                .with_child(NodeTree::new(implementation))
                .with_child(NodeTree::new(selected)),
        );
    }
    folder
}

fn invalid_modifier_row() -> Box<Diagnostic> {
    Box::new(Diagnostic::new(
        DiagnosticPhase::Resolve,
        DiagnosticCode::InvalidPayload,
        "modifier row has an invalid implementation key",
    ))
}

pub fn level_param(engine: &Engine<BehaviorNode>, id: NodeId) -> Result<NodeId, String> {
    match engine.nodes.get(id) {
        Some(BehaviorNode::Level(level)) => Ok(level.value_id()),
        _ => Err("Apply requires a Level item".into()),
    }
}

pub fn observe(engine: &Engine<BehaviorNode>, id: NodeId) -> Result<(Option<QualifiedId>, LevelInput), String> {
    let node = level_param(engine, id)?;
    let ParamValue::Float(value) = level::value(engine, node) else {
        return Err("Level must be a Float".into());
    };
    let selection = engine
        .requested_project_provider(&level::key())
        .map_err(|error| error.to_string())?;
    Ok((selection, LevelInput { value }))
}

pub fn uuid(engine: &Engine<BehaviorNode>, node: NodeId) -> NodeUuid {
    engine.nodes.get(node).unwrap().node_data().meta.uuid
}

pub fn command(target: NodeUuid) -> ExtensionDecisionCommand {
    ExtensionDecisionCommand {
        label: "Apply Level transform".into(),
        key: level::key(),
        target,
        cancellation: Default::default(),
    }
}

pub fn apply(
    runtime: &ProductionRuntime<BehaviorNode>,
    target: NodeUuid,
) -> Result<ExtensionDecisionReceipt<LevelOutput>, ApplicationError> {
    runtime.apply_extension_decision(command(target), observe, propose)
}

fn propose(
    engine: &Engine<BehaviorNode>,
    node: NodeId,
    output: &LevelOutput,
) -> Result<Vec<ExtensionParameterWrite>, String> {
    Ok(vec![ExtensionParameterWrite {
        target: uuid(engine, level_param(engine, node)?),
        value: ParamValue::Float(output.value),
    }])
}
