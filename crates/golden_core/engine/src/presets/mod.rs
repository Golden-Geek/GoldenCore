//! Shared preset model backed by Golden's typed parameter values.

mod model;
mod parameter;
mod provider;
mod storage;
mod value;

pub use model::{PRESET_GROUP_TYPE, PRESET_MANAGER_TYPE, PRESET_MEMBER_TYPE, PRESET_TYPE, PresetNode, edit_states};
pub(crate) use model::{PresetCollection, attach_states, capture_states, remap_states, states};
pub use parameter::ParameterPresetProvider;
pub(crate) use parameter::for_parameter;
pub use provider::{
    PresetAction, PresetActionHandler, PresetActionKey, PresetActionSample, PresetActionTime, PresetCapture,
    PresetContext, PresetDeclaration, PresetOption, PresetPreparation, PresetPreview, PresetProvider,
    PresetTargetDeclaration,
};
pub use storage::{PresetEntry, PresetStateKey, PresetStates, PresetTarget};
pub use value::{PresetAnimationNode, PresetParameterControl, PresetParameterState, PresetValue};

#[cfg(test)]
mod tests;
