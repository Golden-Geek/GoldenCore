use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{ImplementationKey, Namespace, PackageId, WireCounter};

mod source_map;
pub use source_map::{MAX_BUNDLE_SOURCE_MAP_BYTES, resolve_bundle_source};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticPhase {
    Inspect,
    Resolve,
    Prepare,
    Publish,
    Invoke,
    Retire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    InvalidPackage,
    InvalidContract,
    InvalidPayload,
    DependencyMissing,
    Cycle,
    Conflict,
    Unsupported,
    PermissionDenied,
    Unavailable,
    Busy,
    StaleProject,
    StaleGeneration,
    StaleRoute,
    StaleTarget,
    RevisionConflict,
    Rejected,
    Cancelled,
    Timeout,
    GuestFault,
    Deferred,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceLocation {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// Structured details contain authored identifiers and safe descriptions.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiagnosticDetails {
    /// JSON Pointer to the obstructed declaration or value. Empty denotes the root.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub dependency_chain: Vec<PackageId>,
    #[serde(default)]
    pub expected: Option<String>,
    #[serde(default)]
    pub actual: Option<String>,
    #[serde(default)]
    pub source: Option<SourceLocation>,
    #[serde(default)]
    pub recovery: Option<String>,
    #[serde(default)]
    pub affected_choices: Vec<ImplementationKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Diagnostic {
    pub phase: DiagnosticPhase,
    pub code: DiagnosticCode,
    #[serde(default)]
    pub owner: Option<Namespace>,
    #[serde(default)]
    pub package: Option<PackageId>,
    #[serde(default)]
    pub declaration: Option<String>,
    #[serde(default)]
    pub request_id: Option<WireCounter>,
    #[serde(default)]
    pub retryable: bool,
    pub message: String,
    #[serde(default)]
    pub details: DiagnosticDetails,
}

impl Diagnostic {
    pub fn new(phase: DiagnosticPhase, code: DiagnosticCode, message: impl Into<String>) -> Self {
        Self {
            phase,
            code,
            message: message.into(),
            owner: None,
            package: None,
            declaration: None,
            request_id: None,
            retryable: false,
            details: DiagnosticDetails::default(),
        }
    }

    pub(crate) fn at(mut self, path: &str) -> Self {
        self.details.path = path.into();
        self
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{:?}: {}", self.code, self.message)?;
        if !self.details.path.is_empty() {
            write!(out, " at {}", self.details.path)?;
        }
        Ok(())
    }
}

impl std::error::Error for Diagnostic {}

pub type ContractResult<T> = Result<T, Box<Diagnostic>>;

/// Keep dependency paths in traversal order and sort affected selections and diagnostics.
pub fn sort_diagnostics(diagnostics: &mut [Diagnostic]) {
    for diagnostic in diagnostics.iter_mut() {
        diagnostic.details.affected_choices.sort();
        diagnostic.details.affected_choices.dedup();
    }
    diagnostics.sort();
}

pub(crate) fn invalid_contract(path: &str, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Inspect, DiagnosticCode::InvalidContract, message).at(path))
}

pub(crate) fn invalid_payload(path: &str, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Invoke, DiagnosticCode::InvalidPayload, message).at(path))
}

pub(crate) fn child_path(parent: &str, name: &str) -> String {
    format!("{parent}/{}", name.replace('~', "~0").replace('/', "~1"))
}
