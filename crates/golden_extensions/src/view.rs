use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{LocalId, PackagePath, QualifiedId, WireCounter};

/// A browser entry bound to a package-owned authored type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewDeclaration {
    pub id: LocalId,
    pub label: String,
    pub target: QualifiedId,
    pub module: PackagePath,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<LocalId>>", optional)]
    pub fields: Vec<LocalId>,
}

/// A published editor and the exact package generation that provides it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionViewDescriptor {
    pub id: QualifiedId,
    pub label: String,
    pub target: QualifiedId,
    pub generation: WireCounter,
    pub fields: Vec<LocalId>,
}

/// The isolated renderer receives only the explicitly projected typed values.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionViewContent {
    pub title: String,
    pub fields: BTreeMap<String, golden_parameters::ParamValue>,
    pub attachment: WireCounter,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<String>,
}

#[derive(Clone, Debug, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewRequest {
    pub id: QualifiedId,
    pub target: uuid::Uuid,
    pub target_node: WireCounter,
    #[serde(default)]
    #[ts(optional)]
    pub attachment: Option<WireCounter>,
    pub generation: WireCounter,
    pub project_generation: WireCounter,
    pub include_source: bool,
}

pub const MAX_VIEW_SOURCE_BYTES: u32 = 256 * 1024;
pub const MAX_VIEW_FIELDS: usize = 16;
