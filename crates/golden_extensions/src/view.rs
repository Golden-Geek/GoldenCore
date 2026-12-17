use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{LocalId, PackagePath, QualifiedId, WireCounter};

/// A browser entry bound to a package-owned authored type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewDeclaration {
    pub id: LocalId,
    pub label: String,
    /// Optional submenu in the workbench panel picker. Defaults to Extensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    pub target: QualifiedId,
    pub module: PackagePath,
    #[serde(default, skip_serializing_if = "ExtensionViewSurface::is_text")]
    #[ts(as = "Option<ExtensionViewSurface>", optional)]
    pub surface: ExtensionViewSurface,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<LocalId>>", optional)]
    pub fields: Vec<LocalId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ExtensionViewportEdit>>", optional)]
    pub edits: Vec<ExtensionViewportEdit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ExtensionViewportAction>>", optional)]
    pub actions: Vec<ExtensionViewportAction>,
}

/// Selects the host-owned surface for a renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionViewSurface {
    #[default]
    Text,
    Viewport,
}

impl ExtensionViewSurface {
    fn is_text(&self) -> bool {
        *self == Self::Text
    }
}

/// Geometry in normalized document coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewportBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionViewportTone {
    Accent,
    Muted,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewportOverlay {
    pub bounds: ExtensionViewportBounds,
    pub tone: ExtensionViewportTone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionViewportDelivery {
    Latest,
    Stroke,
}

/// Maps one captured tool to a direct numeric parameter on the declared item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewportEdit {
    pub tool: LocalId,
    pub field: LocalId,
    pub axis: ExtensionViewportAxis,
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionViewportAxis {
    X,
    Y,
}

/// Declares an action implemented by the application for this editor target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ExtensionViewportAction {
    Stroke { id: LocalId, max_samples: u32 },
    Command { id: LocalId, label: String },
    Pointer { id: LocalId },
}

impl ExtensionViewportAction {
    pub fn id(&self) -> &LocalId {
        match self {
            Self::Stroke { id, .. } | Self::Command { id, .. } | Self::Pointer { id } => id,
        }
    }
}

pub const MAX_VIEWPORT_STROKE_SAMPLES: u32 = 256;

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ExtensionViewportSample {
    pub x: f64,
    pub y: f64,
    pub pressure: f64,
}

impl ExtensionViewportSample {
    pub fn is_normalized(&self) -> bool {
        [self.x, self.y, self.pressure]
            .into_iter()
            .all(|value| (0.0..=1.0).contains(&value))
    }
}

/// Transient pointer input delivered to an application feature on the control actor.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "phase", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExtensionViewportPointer {
    Begin { sample: ExtensionViewportSample },
    Move { sample: ExtensionViewportSample },
    End,
    Cancel,
}

/// One complete edit, submitted by the workbench on the live attachment.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExtensionViewportActionInput {
    Stroke { samples: Vec<ExtensionViewportSample> },
    Command,
}

/// The workbench submits these on its ordinary, connection-owned edit path.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "phase", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExtensionViewportGestureRequest {
    Begin {
        gesture: uuid::Uuid,
        view: ExtensionViewRequest,
        tool: LocalId,
    },
    Update {
        gesture: uuid::Uuid,
        x: f64,
        y: f64,
    },
    End {
        gesture: uuid::Uuid,
    },
    Action {
        view: ExtensionViewRequest,
        action: LocalId,
        input: ExtensionViewportActionInput,
    },
    Pointer {
        view: ExtensionViewRequest,
        tool: LocalId,
        gesture: uuid::Uuid,
        input: ExtensionViewportPointer,
    },
}

/// A finite capture rule evaluated by the workbench on the displayed canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewportTool {
    pub id: LocalId,
    pub label: String,
    pub hit: ExtensionViewportBounds,
    pub delivery: ExtensionViewportDelivery,
}

/// The next complete presentation and set of hit rules prepared by the renderer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewportFrame {
    pub text: String,
    pub aspect: f64,
    pub overlays: Vec<ExtensionViewportOverlay>,
    pub tools: Vec<ExtensionViewportTool>,
    pub default_tool: Option<LocalId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionViewportPhase {
    Begin,
    Move,
    End,
    Cancel,
}

/// A workbench-owned pointer sample delivered only to the captured tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtensionViewportInput {
    pub gesture: u32,
    pub tool: LocalId,
    pub phase: ExtensionViewportPhase,
    pub x: f64,
    pub y: f64,
    /// Normalized pointer force from the workbench, when supplied by the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pressure: Option<f64>,
}

/// A published editor and the exact package generation that provides it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionViewDescriptor {
    pub id: QualifiedId,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    pub target: QualifiedId,
    pub generation: WireCounter,
    pub fields: Vec<LocalId>,
    pub surface: ExtensionViewSurface,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<LocalId>>", optional)]
    pub editable_tools: Vec<LocalId>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ExtensionViewportAction>>", optional)]
    pub actions: Vec<ExtensionViewportAction>,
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

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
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

/// One-based position in the isolated renderer's generated module.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ExtensionViewPosition {
    pub line: u32,
    pub column: u32,
}

/// Resolves a renderer fault for the exact attached view that reported it.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ExtensionViewFailureRequest {
    pub view: ExtensionViewRequest,
    pub position: ExtensionViewPosition,
}

pub const MAX_VIEW_SOURCE_BYTES: u32 = 256 * 1024;
pub const MAX_VIEW_FIELDS: usize = 16;
