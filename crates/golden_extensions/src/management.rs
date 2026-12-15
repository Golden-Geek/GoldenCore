use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{ContentDigest, Diagnostic, PackageId, PackageOrigin, PackageSelection, WireCounter};

/// Authoritative identity for an active package generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ActiveExtension {
    pub selection: PackageSelection,
    pub origin: PackageOrigin,
    pub generation: WireCounter,
}

/// Explicit local enablement change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExtensionChange {
    /// Activate the selected installed revision.
    Enable { selection: PackageSelection },
    /// Stop this package and its required dependents.
    Disable { package: PackageId },
}

/// Preparation state of the most recently accepted candidate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionCandidatePhase {
    /// Resolving or preparing private declarations.
    Preparing,
    /// Ready for revalidation on the actor.
    Ready,
    /// Preparation or admission rejected the candidate.
    Failed,
}

/// One local candidate and its actionable failure, if any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionCandidateStatus {
    pub serial: WireCounter,
    pub change: Option<ExtensionChange>,
    pub phase: ExtensionCandidatePhase,
    pub diagnostic: Option<Diagnostic>,
}

/// Local host-management projection outside the authored project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionStatus {
    pub epoch: WireCounter,
    pub installed: BTreeMap<PackageId, BTreeSet<ContentDigest>>,
    pub desired_enabled: BTreeMap<PackageId, ContentDigest>,
    pub active: BTreeMap<PackageId, ActiveExtension>,
    pub candidate: Option<ExtensionCandidateStatus>,
    pub retiring: Vec<ActiveExtension>,
    pub diagnostics: Vec<Diagnostic>,
    pub active_but_unsaved: bool,
}
