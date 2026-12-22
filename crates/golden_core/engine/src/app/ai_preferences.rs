use super::*;
use crate::parameter::{ParameterEnumOption, RangeConstraint};

fn setting(id: &str, label: &str, value: ParamValue) -> Parameter {
    let mut parameter = Parameter::new(label, value, ParameterChangeCheck::ValueChange);
    let meta = &mut parameter.node_data_mut().meta;
    meta.decl_id = DeclId(id.into());
    meta.tags.push(PREFERENCES_APP_DATA_TAG.into());
    parameter.control_modes_enabled = false;
    parameter
}

fn integer(id: &str, label: &str, value: i32, max: f64) -> NodeTree {
    scalar(id, label, ParamValue::Int(value), 1.0, max)
}

fn scalar(id: &str, label: &str, value: ParamValue, min: f64, max: f64) -> NodeTree {
    let mut parameter = setting(id, label, value);
    parameter.constraints.range = RangeConstraint::uniform(Some(min), Some(max));
    NodeTree::new(parameter)
}

fn choice(id: &str, label: &str, choices: &[(&str, &str)]) -> NodeTree {
    let mut parameter = setting(id, label, ParamValue::Enum(choices[0].0.into()));
    parameter.constraints.enum_options = choices
        .iter()
        .enumerate()
        .map(|(index, &(id, label))| ParameterEnumOption {
            variant_id: id.into(),
            value: ParamValue::Enum(id.into()),
            label: label.into(),
            tags: vec![],
            ordering: Some(index as i32),
        })
        .collect::<Vec<_>>()
        .into();
    NodeTree::new(parameter)
}

pub(super) fn tree() -> NodeTree {
    let mut folder = NodeTree::new(app_data_folder("AI Providers", PREFERENCES_AI_DECL_ID));
    let choices = [
        ("lm_studio", "LM Studio"),
        ("chatgpt", "ChatGPT"),
        ("anthropic", "Claude API"),
        ("openai", "OpenAI API"),
    ];
    folder.push_child(choice("provider", "Default Provider", &choices));
    folder.push_child(integer("max_output_tokens", "Max Output Tokens", 8192, 65536.0));
    for (id, label) in choices {
        let mut connection = NodeTree::new(app_data_folder(label, id));
        if id == "lm_studio" {
            connection.push_child(integer("port", "Server Port", 1234, 65535.0));
            connection.push_child(NodeTree::new(setting(
                "skip_reasoning",
                "Skip Reasoning",
                ParamValue::Bool(false),
            )));
            connection.push_child(integer("timeout_seconds", "Timeout (seconds)", 180, 1800.0));
            connection.push_child(NodeTree::new(setting(
                "retry_invalid",
                "Retry invalid text once",
                ParamValue::Bool(true),
            )));
            connection.push_child(NodeTree::new(setting(
                "custom_sampling",
                "Custom sampling",
                ParamValue::Bool(false),
            )));
            connection.push_child(scalar("temperature", "Temperature", ParamValue::Float(0.2), 0.0, 2.0));
            connection.push_child(scalar("top_p", "Top P", ParamValue::Float(0.95), 0.01, 1.0));
            connection.push_child(integer("top_k", "Top K", 40, 1000.0));
            connection.push_child(scalar(
                "seed",
                "Seed (−1 for random)",
                ParamValue::Int(-1),
                -1.0,
                i32::MAX as f64,
            ));
        }
        connection.push_child(NodeTree::new(setting("model", "Model", ParamValue::Str(String::new()))));
        if id == "chatgpt" {
            connection.push_child(choice(
                "reasoning_effort",
                "Reasoning Effort",
                &[
                    ("default", "Model default"),
                    ("low", "Low"),
                    ("medium", "Medium"),
                    ("high", "High"),
                ],
            ));
        }
        folder.push_child(connection);
    }
    folder
}
