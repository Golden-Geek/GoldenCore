use std::collections::{BTreeMap, BTreeSet};

use golden_parameters::{ParamValue, ParameterConstraints};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

pub const MANIFEST_VERSION: u32 = 1;
pub const MANIFEST_FILE: &str = "extension.json";

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionManifest {
    pub manifest_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    /// Host API identifiers and the major version required of each.
    pub requires: BTreeMap<String, u32>,
    #[serde(default)]
    pub nodes: Vec<NodeContribution>,
    #[serde(default)]
    pub operations: Vec<OperationContribution>,
    #[serde(default)]
    pub panels: Vec<PanelContribution>,
    #[serde(default)]
    pub contributions: Vec<AppContribution>,
}

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NodeContribution {
    pub id: String,
    pub label: String,
    pub schema_version: u32,
    #[serde(default)]
    pub fields: Vec<NodeField>,
}

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum NodeField {
    Folder {
        id: String,
        label: String,
        #[serde(default)]
        fields: Vec<NodeField>,
    },
    /// Ordered, repeatable records with one schema for each row.
    Collection {
        id: String,
        label: String,
        #[serde(rename = "rowLabel")]
        row_label: String,
        #[serde(rename = "maxRows")]
        max_rows: u16,
        fields: Vec<NodeField>,
    },
    Parameter {
        id: String,
        label: String,
        default: ParamValue,
        #[serde(default)]
        constraints: Box<ParameterConstraints>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OperationContribution {
    pub id: String,
    /// Relative path to a WebAssembly module implementing this operation.
    pub module: String,
    pub entry: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PanelContribution {
    pub id: String,
    pub label: String,
    /// Packaged HTML entry point.
    pub entry: String,
    /// Package-local node types and operations the panel may request through the host.
    #[serde(default)]
    pub nodes: Vec<String>,
    #[serde(default)]
    pub operations: Vec<String>,
}

/// A contribution interpreted by the app that publishes the named extension point.
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppContribution {
    pub id: String,
    pub point: String,
    pub definition: serde_json::Value,
}

/// Stable persisted identity independent of package release and display names.
pub fn qualified_id(package: &str, contribution: &str) -> String {
    format!("{package}:{contribution}")
}

/// Splits a qualified identifier and checks both components against the manifest rules.
pub fn split_qualified_id(id: &str) -> Option<(&str, &str)> {
    let (package, contribution) = id.split_once(':')?;
    (valid_namespace(package) && valid_id(contribution)).then_some((package, contribution))
}

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("manifest version {0} is unsupported (expected {MANIFEST_VERSION})")]
    Version(u32),
    #[error("invalid {field} `{value}`")]
    Invalid { field: &'static str, value: String },
    #[error("duplicate {kind} ID `{id}`")]
    Duplicate { kind: &'static str, id: String },
    #[error("panel `{panel}` refers to an undeclared {kind} `{id}`")]
    UnknownPanelTarget {
        panel: String,
        kind: &'static str,
        id: String,
    },
    #[error("node definition exceeds the field limit or folder depth")]
    TooManyFields,
    #[error("invalid default for parameter `{id}`: {reason}")]
    InvalidDefault { id: String, reason: String },
}

pub(crate) fn valid_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 64
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn valid_namespace(id: &str) -> bool {
    id.len() <= 120 && id.contains('.') && id.split('.').all(valid_id)
}

fn require(valid: bool, field: &'static str, value: &str) -> Result<(), ManifestError> {
    if valid {
        Ok(())
    } else {
        Err(ManifestError::Invalid {
            field,
            value: value.to_owned(),
        })
    }
}

fn label(value: &str) -> Result<(), ManifestError> {
    require(
        !value.trim().is_empty() && value.len() <= 160 && !value.chars().any(char::is_control),
        "label",
        value,
    )
}

fn unique<'a>(ids: impl IntoIterator<Item = &'a str>, kind: &'static str) -> Result<BTreeSet<&'a str>, ManifestError> {
    let mut found = BTreeSet::new();
    for id in ids {
        require(valid_id(id), kind, id)?;
        if !found.insert(id) {
            return Err(ManifestError::Duplicate { kind, id: id.into() });
        }
    }
    Ok(found)
}

impl ExtensionManifest {
    pub(crate) fn validate(&self) -> Result<(), ManifestError> {
        if self.manifest_version != MANIFEST_VERSION {
            return Err(ManifestError::Version(self.manifest_version));
        }
        require(valid_namespace(&self.id), "package ID", &self.id)?;
        label(&self.name)?;
        require(
            semver::Version::parse(&self.version).is_ok(),
            "package version",
            &self.version,
        )?;
        require(!self.requires.is_empty(), "host API requirements", &self.id)?;
        for (api, major) in &self.requires {
            require(valid_namespace(api) && *major > 0, "required host API", api)?;
        }

        let nodes = unique(self.nodes.iter().map(|node| node.id.as_str()), "node")?;
        let operations = unique(
            self.operations.iter().map(|operation| operation.id.as_str()),
            "operation",
        )?;
        unique(self.panels.iter().map(|panel| panel.id.as_str()), "panel")?;
        unique(
            self.contributions.iter().map(|contribution| contribution.id.as_str()),
            "app contribution",
        )?;

        let mut fields = 0;
        for node in &self.nodes {
            label(&node.label)?;
            require(node.schema_version > 0, "node schema version", &node.id)?;
            validate_fields(&node.fields, 0, &mut fields)?;
        }
        for operation in &self.operations {
            require(valid_id(&operation.entry), "operation entry", &operation.entry)?;
        }
        for panel in &self.panels {
            label(&panel.label)?;
            for (known, ids, kind) in [
                (&nodes, &panel.nodes, "node"),
                (&operations, &panel.operations, "operation"),
            ] {
                for id in unique(ids.iter().map(String::as_str), kind)? {
                    if !known.contains(id) {
                        return Err(ManifestError::UnknownPanelTarget {
                            panel: panel.id.clone(),
                            kind,
                            id: id.into(),
                        });
                    }
                }
            }
        }
        for contribution in &self.contributions {
            require(
                valid_namespace(&contribution.point),
                "extension point",
                &contribution.point,
            )?;
        }
        Ok(())
    }
}

fn validate_fields(fields: &[NodeField], depth: usize, total: &mut usize) -> Result<(), ManifestError> {
    *total += fields.len();
    if *total > 4096 || depth > 12 {
        return Err(ManifestError::TooManyFields);
    }
    unique(
        fields.iter().map(|field| match field {
            NodeField::Folder { id, .. } | NodeField::Collection { id, .. } | NodeField::Parameter { id, .. } => {
                id.as_str()
            }
        }),
        "field",
    )?;
    for field in fields {
        match field {
            NodeField::Folder {
                label: field_label,
                fields,
                ..
            } => {
                label(field_label)?;
                validate_fields(fields, depth + 1, total)?;
            }
            NodeField::Collection {
                id,
                label: field_label,
                row_label,
                max_rows,
                fields,
            } => {
                label(field_label)?;
                label(row_label)?;
                require(
                    (1..=4096).contains(max_rows),
                    "collection row limit",
                    &max_rows.to_string(),
                )?;
                require(!fields.is_empty(), "collection row schema", id)?;
                validate_fields(fields, depth + 1, total)?;
            }
            NodeField::Parameter {
                id,
                label: field_label,
                default,
                constraints,
            } => {
                label(field_label)?;
                let normalized = constraints
                    .normalize_ref(default)
                    .map_err(|reason| ManifestError::InvalidDefault { id: id.clone(), reason })?;
                if normalized.as_ref() != default {
                    return Err(ManifestError::InvalidDefault {
                        id: id.clone(),
                        reason: format!("use the canonical default {normalized:?}"),
                    });
                }
            }
        }
    }
    Ok(())
}
