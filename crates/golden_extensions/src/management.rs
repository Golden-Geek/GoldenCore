use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ContentDigest, ContractKey, DecisionChoice, Diagnostic, HostContract, ImplementationKey, PackageId,
    PackageInspection, PackageOrigin, PackagePresentation, PackageSelection, PackageVersion, PermissionScope,
    QualifiedId, ResolutionPlan, WireCounter,
};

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
    /// Replace the selected revision of an enabled package.
    Update { selection: PackageSelection },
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
    /// The new registry is live and its profile confirmation is in progress.
    Confirming,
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
    pub confirmed_enabled: BTreeMap<PackageId, ContentDigest>,
    pub active: BTreeMap<PackageId, ActiveExtension>,
    pub candidate: Option<ExtensionCandidateStatus>,
    pub retiring: Vec<ActiveExtension>,
    pub diagnostics: Vec<Diagnostic>,
    pub active_but_unsaved: bool,
}

/// Local review of an exact staged revision before approval or activation.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionActivationReview {
    pub epoch: WireCounter,
    pub proposed: PackageInspection,
    pub current_digest: Option<ContentDigest>,
    pub current: Option<PackageInspection>,
    pub approved: BTreeSet<PermissionScope>,
    pub affected_dependents: Vec<PackageId>,
}

/// Display metadata for a locally installed revision. Catalog listings are ordered by version precedence.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionListing {
    pub selection: PackageSelection,
    pub name: String,
    pub version: PackageVersion,
    pub description: Option<String>,
    pub presentation: Option<PackagePresentation>,
    pub icon: Option<String>,
}

/// An archive screenshot safe to display as an image.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionScreenshot {
    pub image: String,
    pub caption: String,
}

/// Read-only registry report captured by the local desktop or launch adapter.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionRegistryReport {
    pub status: ExtensionStatus,
    pub project_generation: WireCounter,
    pub project_choices: Vec<ExtensionProjectChoice>,
    pub contracts: Vec<HostContract>,
    pub builtins: Vec<ImplementationKey>,
    pub plan: Option<ResolutionPlan>,
}

/// Live choice of an authored Project Settings provider parameter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionProjectChoice {
    pub contract: ContractKey,
    pub label: String,
    pub candidates: Vec<QualifiedId>,
    pub choice: DecisionChoice,
    pub editable: bool,
}

/// Workbench surfaces in which an item command may appear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum CommandPlacement {
    Menu,
    Toolbar,
    NodeContext,
}

/// A shortcut suggestion. The editor must obtain a local assignment before using it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CommandShortcut {
    pub key: String,
    pub primary: bool,
    pub alt: bool,
    pub shift: bool,
}

/// A registered project command that applies one typed decision to a target item UUID.
/// The contract supplies the decision input and output schemas.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionItemCommand {
    pub id: QualifiedId,
    pub label: String,
    pub contract: ContractKey,
    pub target_node_type: String,
    pub placements: BTreeSet<CommandPlacement>,
    pub suggested_shortcut: Option<CommandShortcut>,
}

/// Requests from the trusted local desktop manager. File choices belong to the desktop host.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExtensionManagerRequest {
    Status,
    Catalog,
    Registry,
    Install,
    Review {
        selection: PackageSelection,
    },
    OpenWebsite {
        selection: PackageSelection,
    },
    Approve {
        selection: PackageSelection,
        epoch: WireCounter,
        permissions: BTreeSet<PermissionScope>,
    },
    Apply {
        selection: PackageSelection,
        epoch: WireCounter,
    },
    Revoke {
        selection: PackageSelection,
        permission: PermissionScope,
    },
    Disable {
        package: PackageId,
    },
    Remove {
        package: PackageId,
    },
    RetryConfirmation,
    ExportHostSdk,
    StartDevelopment {
        package: PackageId,
        permissions: BTreeSet<PermissionScope>,
    },
    StopDevelopment,
}

/// Progress of the opted-in desktop author connection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionDevelopmentPhase {
    #[default]
    Waiting,
    Connected,
    Building,
    Preparing,
    Applied,
    Failed,
}

/// Local-only development address and the most recent source revision's outcome.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionDevelopmentStatus {
    pub package: PackageId,
    pub address: String,
    pub phase: ExtensionDevelopmentPhase,
    pub revision: Option<u32>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Reply from a local extension management operation.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ExtensionManagerReply {
    Status {
        status: Box<ExtensionStatus>,
        development: Option<Box<ExtensionDevelopmentStatus>>,
    },
    Installed {
        selection: PackageSelection,
        status: Box<ExtensionStatus>,
    },
    Catalog {
        listings: Vec<ExtensionListing>,
    },
    Review {
        review: Box<ExtensionActivationReview>,
        screenshots: Vec<ExtensionScreenshot>,
    },
    WebsiteOpened,
    Registry {
        report: Box<ExtensionRegistryReport>,
    },
    Exported {
        directory: String,
    },
    Cancelled,
}
