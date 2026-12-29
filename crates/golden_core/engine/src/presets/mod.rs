//! Shared preset model backed by Golden's typed parameter values.

mod actions;
mod aggregate;
pub(crate) mod authoring;
mod cache;
mod capture;
mod command;
mod controllers;
mod enablement;
mod execution;
mod index;
mod matrix;
mod model;
mod navigation;
mod options;
mod parameter;
pub(crate) mod preview;
mod provider;
mod query;
mod recall;
mod removal;
mod resolution;
mod runtime;
mod storage;
mod stored_parameters;
mod transition;
mod tree;
mod upgrade;
mod value;

pub use aggregate::{AuthoredSettingsPreset, PresetSubtreeSelection};
pub(crate) use cache::{PresetDependency, PresetResolutionCache};
pub use capture::{PresetCaptureMode, PresetCaptureReport, SkippedPresetMember};
pub use command::{PRESET_COMMAND_RESULT_TOPIC, PRESET_COMMAND_TYPE, PresetCommandNode};
pub use enablement::NodeEnablementPreset;
pub use execution::{PresetActionFailure, PresetRecallReport};
pub(crate) use index::PresetStateIndex;
pub use model::{PRESET_GROUP_TYPE, PRESET_MANAGER_TYPE, PRESET_MEMBER_TYPE, PRESET_TYPE, PresetNode, edit_states};
pub(crate) use model::{
    PresetCollection, attach_states, capture_states, ensure_project_preset_manager, remap_states, states,
};
pub use options::{PresetMemberOption, ResolvedPresetMemberOptions, ResolvedPresetOption};
pub use parameter::ParameterPresetProvider;
pub(crate) use parameter::for_parameter;
pub use provider::{
    PresetAction, PresetActionHandler, PresetActionKey, PresetActionSample, PresetActionTime, PresetCapture,
    PresetContext, PresetDeclaration, PresetOption, PresetPreparation, PresetPreview, PresetProvider,
    PresetRecallTransition, PresetTargetDeclaration,
};
pub use query::{PresetColumnSummary, PresetMemberSummary};
pub use recall::{
    PreparedPresetParameter, PreparedPresetRecall, PresetRecallMode, PresetRecallScope, PresetRecallTiming,
    PresetRecallWarning, PresetRecallWarningKind,
};
pub(crate) use removal::PresetMembershipRemoval;
pub use resolution::{
    PresetOrigin, PresetResolution, PresetUnresolvedReason, ResolvedPresetTarget, UnresolvedPresetSlot,
};
pub(crate) use runtime::{ActivePresetRecall, PresetOutput, PresetRuntime, interpolate};
pub use storage::{PresetEntry, PresetStateKey, PresetStates, PresetTarget};
pub use transition::ResolvedPresetTransition;
pub use value::{PresetAnimationNode, PresetParameterControl, PresetParameterState, PresetValue};

#[cfg(test)]
mod tests;

pub(crate) use tree::member_group;

pub(crate) use upgrade::upgrade_loaded_presets;
