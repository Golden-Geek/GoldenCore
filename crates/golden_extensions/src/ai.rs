//! Desktop workbench requests for user-initiated package generation.
use crate::{ContractKey, PackageSelection, WireCounter};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One explicitly selected project, package generation and service.
#[derive(Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiGenerationRequest {
    pub id: String,
    pub selection: PackageSelection,
    pub generation: WireCounter,
    pub project: WireCounter,
    pub service: ContractKey,
    #[ts(type = "unknown")]
    pub input: serde_json::Value,
    /// Host-rendered, user-approved JPEG bytes, base64 encoded. Never accepts URLs or paths.
    pub images: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AiUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Serialize, TS)]
pub struct AiGenerationReply {
    #[ts(type = "unknown")]
    pub output: serde_json::Value,
    pub usage: AiUsage,
}

#[derive(Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LocalAiModel {
    pub key: String,
    pub name: String,
    pub vision: bool,
    pub loaded: bool,
    pub can_skip_reasoning: bool,
}

/// Opaque registration handles and display labels. No tokens or provider identifiers cross IPC.
#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChatGptAccount {
    pub id: String,
    pub label: String,
    pub connected: bool,
}

#[derive(Serialize, TS)]
pub struct ChatGptModel {
    pub slug: String,
    pub name: String,
}

#[derive(Serialize, TS)]
pub struct ChatGptStatus {
    pub accounts: Vec<ChatGptAccount>,
    pub active: Option<String>,
    pub models: Vec<ChatGptModel>,
    pub welcome: bool,
    pub warning: Option<String>,
}

#[derive(Deserialize, TS)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum ChatGptAction {
    Status,
    SignIn { account: Option<String> },
    Cancel,
    Select { account: String },
    SignOut { account: String },
    Models,
    Usage,
}
