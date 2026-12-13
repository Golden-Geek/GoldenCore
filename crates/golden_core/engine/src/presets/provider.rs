use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    edit::Edit,
    engine::Engine,
    node::{Node, NodeId, NodeUuid},
    parameter::{ParamValue, ParameterConstraints},
};

use super::{PRESET_MANAGER_TYPE, PresetParameterState, PresetTarget, PresetValue};

/// Read-only access to the live graph during provider declaration, capture and preparation.
/// A provider should only inspect nodes in its own domain and explicitly addressed dependencies.
#[derive(Clone, Copy)]
pub struct PresetContext<'a> {
    graph: &'a dyn PresetGraph,
    source: NodeId,
    options: &'a HashMap<String, ParamValue>,
}

impl<'a> PresetContext<'a> {
    /// Member's source node.
    pub fn source(&self) -> &'a dyn Node {
        self.node(self.source)
            .expect("preset source is borrowed from the live graph")
    }

    /// Resolves an explicitly addressed live node.
    pub fn node(&self, id: NodeId) -> Option<&'a dyn Node> {
        self.graph.node(id)
    }

    /// Resolves a persistent identity in the current graph.
    pub fn resolve(&self, uuid: NodeUuid) -> Option<NodeId> {
        self.graph.resolve(uuid)
    }

    /// Reads an authored option, if supplied by this membership or its preset.
    pub fn option(&self, name: &str) -> Option<&'a ParamValue> {
        self.options.get(name)
    }

    /// Reuses the same read context for a member's exposed child or referenced parameter.
    pub fn for_source(&self, source: NodeId) -> Option<Self> {
        self.node(source)?;
        (!self.in_preset_tree(source)).then_some(Self { source, ..*self })
    }

    fn in_preset_tree(&self, source: NodeId) -> bool {
        let mut ancestor = Some(source);
        while let Some(node) = ancestor.and_then(|id| self.node(id)) {
            if node.get_type() == PRESET_MANAGER_TYPE {
                return true;
            }
            ancestor = node.node_data().parent;
        }
        false
    }

    /// Iterates a node's immediate children in authored order.
    pub fn children(&self, parent: NodeId) -> impl Iterator<Item = &'a dyn Node> {
        let mut next = self.node(parent).and_then(|node| node.node_data().first_child);
        std::iter::from_fn(move || {
            let child = self.node(next?)?;
            next = child.node_data().next_sibling;
            Some(child)
        })
    }
}

trait PresetGraph {
    fn node(&self, id: NodeId) -> Option<&dyn Node>;
    fn resolve(&self, uuid: NodeUuid) -> Option<NodeId>;
}

impl<T: Node> PresetGraph for Engine<T> {
    fn node(&self, id: NodeId) -> Option<&dyn Node> {
        self.nodes.get(id).map(|node| node as &dyn Node)
    }

    fn resolve(&self, uuid: NodeUuid) -> Option<NodeId> {
        self.node_id_by_uuid(uuid)
    }
}

/// One typed, editable option belonging to a membership.
#[derive(Clone, Debug)]
pub struct PresetOption {
    /// Stable parameter declaration identifier within the member's provider options.
    pub name: &'static str,
    /// Inspector label.
    pub label: &'static str,
    /// Declared default.
    pub default: ParamValue,
    /// Constraints for the authored Parameter.
    pub constraints: ParameterConstraints,
}

/// A state slot exposed by a provider in capture selection and queries.
#[derive(Clone, Debug)]
pub struct PresetTargetDeclaration {
    /// Address of the captured target.
    pub target: PresetTarget,
    /// Display name of the slot.
    pub label: String,
    /// Default used by changed-only capture when no ancestor supplies a value.
    pub default: Option<PresetValue>,
}

/// Provider-authored targets and member options.
#[derive(Clone, Debug, Default)]
pub struct PresetDeclaration {
    /// Whether this member is an explicit parameter for conflict resolution.
    pub explicit_parameter: bool,
    /// State slots available from this member.
    pub targets: Vec<PresetTargetDeclaration>,
    /// Additional typed member settings.
    pub options: Vec<PresetOption>,
}

/// A value with its own address, before or after a provider expands high-level state.
#[derive(Clone, Debug, PartialEq)]
pub struct PresetCapture {
    /// Stable target address.
    pub target: PresetTarget,
    /// Captured state.
    pub value: PresetValue,
}

/// Pure description of a resolved destination for a workbench preview.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresetPreview {
    /// A typed destination suitable for the target's shared parameter widget.
    pub value: Option<ParamValue>,
    /// Optional explanation for controlled values or higher-level actions.
    pub summary: Option<String>,
}

/// Stable address of an action within a prepared recall.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PresetActionKey {
    /// Target that owns this action.
    pub target: PresetTarget,
    /// Provider-defined action name unique within this target.
    pub name: Arc<str>,
}

/// Scheduling point for a prepared provider action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PresetActionTime {
    /// At the start of recall.
    Start,
    /// At each transition tick.
    During,
    /// Once when normalized elapsed time crosses the given value in the range [0, 1].
    At(f64),
    /// When the transition completes.
    Complete,
    /// When the transition is interrupted or superseded.
    Interrupted,
}

/// Clock sample supplied during native execution.
#[derive(Clone, Copy, Debug)]
pub struct PresetActionSample {
    /// Normalized elapsed time in the range [0, 1], before easing.
    pub elapsed: f64,
    /// Progress after applying the transition curve.
    pub eased: f64,
}

/// Prepared native behavior, invoked only when the recall scheduler reaches this action.
pub type PresetActionHandler = Box<dyn FnMut(PresetActionSample, &mut Vec<Edit>) + Send>;

/// One provider action with explicit ordering.
pub struct PresetAction {
    /// Unique action address in the recall.
    pub key: PresetActionKey,
    /// Other actions that must precede this action.
    pub after: Vec<PresetActionKey>,
    /// Clock scheduling point.
    pub time: PresetActionTime,
    /// Prepared work, which may include edits or provider-owned runtime actions.
    pub execute: PresetActionHandler,
}

/// Destination ready for the engine's authored transaction and transition scheduler.
pub enum PresetPreparation {
    /// Apply a parameter through Golden's standard authoring and interpolation paths.
    Parameter {
        /// Live parameter selected during preflight.
        node: NodeId,
        /// Validated authored destination.
        state: PresetParameterState,
    },
    /// Provider-owned authored changes and ordered runtime actions.
    Actions {
        /// Edits committed in the shared recall transaction.
        authored: Vec<Edit>,
        /// Prepared actions run separately at their scheduled points.
        timed: Vec<PresetAction>,
    },
}

/// Native provider for preset state. All methods here are read-only and side-effect-free.
/// Runtime work is returned as prepared actions for execution by Golden.
pub trait PresetProvider: Send + Sync {
    /// Lists available state and typed options for the current member.
    fn declare(&self, context: PresetContext<'_>) -> Result<PresetDeclaration, String>;

    /// Captures the current authored state.
    fn capture(&self, context: PresetContext<'_>) -> Result<Vec<PresetCapture>, String>;

    /// Compares the operational meaning of two states for the same target.
    fn equivalent(&self, _target: &PresetTarget, left: &PresetValue, right: &PresetValue) -> bool {
        left == right
    }

    /// Maps captured state to individually addressable recall targets.
    /// Providers that capture addressable state directly may borrow the original slice.
    fn resolve<'a>(
        &self,
        _context: PresetContext<'_>,
        captured: &'a [PresetCapture],
    ) -> Result<Cow<'a, [PresetCapture]>, String> {
        Ok(Cow::Borrowed(captured))
    }

    /// Preflights one resolved destination. Returns None for a missing target.
    fn prepare(
        &self,
        context: PresetContext<'_>,
        resolved: &PresetCapture,
    ) -> Result<Option<PresetPreparation>, String>;

    /// Describes a resolved destination without evaluating controllers or executing actions.
    fn preview(&self, _context: PresetContext<'_>, resolved: &PresetCapture) -> PresetPreview {
        PresetPreview {
            value: Some(resolved.value.value().clone()),
            summary: None,
        }
    }
}

impl<T: Node> Engine<T> {
    /// Registers a native provider for one node type during application engine configuration.
    /// A provider supplied by the node itself takes precedence.
    pub fn register_preset_provider(
        &mut self,
        node_type: impl Into<String>,
        provider: Arc<dyn PresetProvider>,
    ) -> Option<Arc<dyn PresetProvider>> {
        self.preset_providers.insert(node_type.into(), provider)
    }

    /// Resolves the native provider and read-only input for a live member source.
    pub fn preset_provider<'a>(
        &'a self,
        source: NodeId,
        options: &'a HashMap<String, ParamValue>,
    ) -> Option<(&'a dyn PresetProvider, PresetContext<'a>)> {
        let node = self.nodes.get(source)?;
        let context = PresetContext {
            graph: self,
            source,
            options,
        };
        if context.in_preset_tree(source) {
            return None;
        }
        let provider = node
            .preset_provider()
            .or_else(|| self.preset_providers.get(node.get_type()).map(Arc::as_ref))?;
        Some((provider, context))
    }
}
