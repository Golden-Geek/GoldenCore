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
    let mut parameter = setting(id, label, ParamValue::Int(value));
    parameter.constraints.range = RangeConstraint::uniform(Some(1.0), Some(max));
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
    let mut provider = setting("provider", "Default Provider", ParamValue::Enum("lm_studio".into()));
    provider.constraints.enum_options = choices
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
    folder.push_child(NodeTree::new(provider));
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
        }
        connection.push_child(NodeTree::new(setting("model", "Model", ParamValue::Str(String::new()))));
        folder.push_child(connection);
    }
    folder
}
