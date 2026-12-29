use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{
    edit::{Edit, NodeTree},
    engine::{Engine, EngineEditError},
    node::{DeclId, Folder, Node, NodeId, NodeUuid},
    parameter::{
        NodeReference, ParamValue, Parameter, ParameterEnumOption, ParameterEnumOptions, ParameterEventBehaviour,
    },
};

use super::{
    PRESET_MEMBER_TYPE, PresetOption,
    model::parameter,
    tree::{PresetBranch, PresetRead, child_by_decl, children, member_group, member_provider, source_uuid},
};

pub(super) const OVERRIDES: &str = "member_overrides";
const OPTIONS: &str = "options";
const CAPTURE_FILTERS: &str = "capture_filters";
pub(super) const MEMBER: &str = "member";
const EXCLUDE_MEMBER: &str = "exclude_member";
pub(super) const RECALL_MODE: &str = "recall_mode";
pub(super) const RECALL_PERCENTAGE: &str = "recall_percentage";

pub(super) fn load_mode_options(inherit: bool) -> ParameterEnumOptions {
    [
        ("automatic", "Inherit"),
        ("interpolate", "Interpolate"),
        ("start", "Set at Start"),
        ("end", "Set at End"),
        ("percentage", "Set at %"),
        ("disabled", "Disabled"),
    ]
    .into_iter()
    .filter(|(id, _)| inherit || *id != "automatic")
    .map(|(id, label)| ParameterEnumOption {
        variant_id: id.into(),
        value: ParamValue::Str(id.into()),
        label: label.into(),
        tags: Vec::new(),
        ordering: None,
    })
    .collect::<Vec<_>>()
    .into()
}

pub(super) fn default_load_mode(value: Option<&ParamValue>) -> &'static str {
    if value.is_some_and(|value| !super::recall::can_interpolate(value, value)) {
        "start"
    } else {
        "interpolate"
    }
}

pub(super) fn member_load_default<T: Node>(engine: &Engine<T>, member: &T) -> &'static str {
    let source = source_uuid(engine, member).and_then(|uuid| engine.node_id_by_uuid(uuid));
    let parameter = source
        .and_then(|id| engine.nodes.get(id))
        .and_then(|node| node.as_any().downcast_ref::<Parameter>());
    default_load_mode(parameter.map(|parameter| &parameter.value))
}

pub(super) fn validate_load_mode(mode: &str, inherit: bool, default: &str) -> Result<(), String> {
    match mode {
        "automatic" if !inherit => Err("a preset group member cannot inherit its Load Mode".into()),
        "interpolate" if default == "start" => Err("this parameter cannot interpolate in a preset".into()),
        _ => Ok(()),
    }
}

/// One editable member setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetMemberOption<'a> {
    /// Standard timing mode.
    RecallMode,
    /// Standard elapsed percentage used by the percentage mode.
    RecallPercentage,
    /// A typed option declared by the member's provider.
    Provider(&'a str),
}

/// An effective typed option, with its authored origin when present.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPresetOption {
    /// Effective typed value.
    pub value: ParamValue,
    /// Member or preset defining this value. None identifies a provider default.
    pub origin: Option<NodeUuid>,
}

/// Independently resolved member settings for a selected preset or its group defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPresetMemberOptions {
    /// Standard recall mode.
    pub recall_mode: ResolvedPresetOption,
    /// Standard elapsed percentage, from 0 to 100.
    pub recall_percentage: ResolvedPresetOption,
    /// Provider settings by stable declaration name.
    pub provider: BTreeMap<String, ResolvedPresetOption>,
}

#[derive(Default)]
pub(super) struct BranchOverrides {
    by_member: HashMap<NodeUuid, Vec<(NodeUuid, NodeId)>>,
}

impl BranchOverrides {
    pub(super) fn read<T: Node>(engine: &Engine<T>, branch: &PresetBranch<'_>) -> Self {
        Self::read_from(PresetRead::untracked(engine), branch)
    }

    pub(super) fn read_from<T: Node>(read: PresetRead<'_, T>, branch: &PresetBranch<'_>) -> Self {
        let mut result = Self::default();
        for level in &branch.levels {
            for (member, row) in read_override_rows(read, level.id) {
                result.by_member.entry(member).or_default().push((level.preset, row));
            }
        }
        result
    }

    fn for_member(&self, member: NodeUuid) -> &[(NodeUuid, NodeId)] {
        self.by_member.get(&member).map(Vec::as_slice).unwrap_or_default()
    }

    pub(super) fn exclusion<T: Node>(&self, read: PresetRead<'_, T>, member: NodeUuid) -> Option<NodeUuid> {
        self.for_member(member).iter().rev().find_map(|&(preset, row)| {
            let option = read.child_by_decl(row, EXCLUDE_MEMBER)?;
            let parameter = read.node(option.id())?.as_any().downcast_ref::<Parameter>()?;
            (parameter.value == ParamValue::Bool(true)).then_some(preset)
        })
    }

    pub(super) fn standard_option<T: Node>(
        &self,
        engine: &Engine<T>,
        member: &T,
        name: &str,
    ) -> Result<ResolvedPresetOption, String> {
        let uuid = member.node_data().meta.uuid;
        std::iter::once((uuid, member.id()))
            .chain(self.for_member(uuid).iter().copied())
            .rev()
            .find_map(|(origin, node)| {
                let parameter = leaf(engine, node, name)?;
                let value = match (name, &parameter.value) {
                    (RECALL_MODE, ParamValue::Enum(mode)) if mode == "automatic" && origin != uuid => return None,
                    (RECALL_MODE, ParamValue::Enum(mode)) if mode == "automatic" || mode == "interpolate" => {
                        ParamValue::Enum(member_load_default(engine, member).into())
                    }
                    (_, value) => value.clone(),
                };
                Some(ResolvedPresetOption {
                    value,
                    origin: Some(origin),
                })
            })
            .ok_or_else(|| format!("preset member setting '{name}' is missing"))
    }
}

pub(super) fn provider_values<T: Node>(
    engine: &Engine<T>,
    member: &T,
    overrides: &BranchOverrides,
) -> HashMap<String, ParamValue> {
    read_provider_values(PresetRead::untracked(engine), member, overrides)
}

pub(super) fn read_provider_values<T: Node>(
    read: PresetRead<'_, T>,
    member: &T,
    overrides: &BranchOverrides,
) -> HashMap<String, ParamValue> {
    let rows = overrides.for_member(member.node_data().meta.uuid);
    std::iter::once(member.id())
        .chain(rows.iter().map(|(_, node)| *node))
        .flat_map(|owner| read_provider_leaves(read, owner))
        .chain(option_leaves(read, member.id(), CAPTURE_FILTERS))
        .map(|parameter| (parameter.node_data().meta.decl_id.0.clone(), parameter.value.clone()))
        .collect()
}

fn provider_leaves<T: Node>(engine: &Engine<T>, owner: NodeId) -> impl Iterator<Item = &Parameter> {
    read_provider_leaves(PresetRead::untracked(engine), owner)
}

fn read_provider_leaves<T: Node>(read: PresetRead<'_, T>, owner: NodeId) -> impl Iterator<Item = &Parameter> {
    option_leaves(read, owner, OPTIONS)
}

fn option_leaves<'a, T: Node>(
    read: PresetRead<'a, T>,
    owner: NodeId,
    declaration: &str,
) -> impl Iterator<Item = &'a Parameter> + use<'a, T> {
    read.folder_by_decl(owner, declaration)
        .into_iter()
        .flat_map(move |parent| read.children(parent))
        .filter_map(move |node| read.node(node.id()))
        .filter_map(|node| node.as_any().downcast_ref::<Parameter>())
}

pub(super) fn override_rows<T: Node>(engine: &Engine<T>, preset: NodeId) -> impl Iterator<Item = (NodeUuid, NodeId)> {
    read_override_rows(PresetRead::untracked(engine), preset)
}

fn read_override_rows<T: Node>(read: PresetRead<'_, T>, preset: NodeId) -> impl Iterator<Item = (NodeUuid, NodeId)> {
    read.folder_by_decl(preset, OVERRIDES)
        .into_iter()
        .flat_map(move |parent| read.children(parent))
        .filter_map(move |row| {
            if row.get_type() != "folder" {
                return None;
            }
            let member = read.child_by_decl(row.id(), MEMBER)?.id();
            let member = read.node(member)?.as_any().downcast_ref::<Parameter>()?;
            match &member.value {
                ParamValue::Reference(member) => Some((member.uuid(), row.id())),
                _ => None,
            }
        })
}

pub(super) fn override_removal_roots<T: Node>(
    engine: &Engine<T>,
    preset: NodeId,
    members: &HashSet<NodeUuid>,
) -> Vec<NodeId> {
    override_rows(engine, preset)
        .filter_map(|(member, row)| members.contains(&member).then_some(row))
        .collect()
}

impl<T: Node> Engine<T> {
    /// Inspects the member's settings and their origins. Pass a preset to
    /// apply its sparse overrides from root to leaf.
    pub fn preset_member_options(
        &self,
        member: NodeId,
        preset: Option<NodeId>,
    ) -> Result<ResolvedPresetMemberOptions, String> {
        let (member, branch) = self.option_branch(member, preset)?;
        let member_uuid = member.node_data().meta.uuid;
        let overrides = branch
            .map(|branch| BranchOverrides::read(self, &branch))
            .unwrap_or_default();
        let owners =
            || std::iter::once((member_uuid, member.id())).chain(overrides.for_member(member_uuid).iter().copied());
        let mut provider = BTreeMap::new();
        for (origin, node) in owners() {
            for parameter in provider_leaves(self, node) {
                provider.insert(
                    parameter.node_data().meta.decl_id.0.clone(),
                    ResolvedPresetOption {
                        value: parameter.value.clone(),
                        origin: Some(origin),
                    },
                );
            }
        }
        for parameter in option_leaves(PresetRead::untracked(self), member.id(), CAPTURE_FILTERS) {
            provider.insert(
                parameter.node_data().meta.decl_id.0.clone(),
                ResolvedPresetOption {
                    value: parameter.value.clone(),
                    origin: Some(member_uuid),
                },
            );
        }
        let supplied = provider
            .iter()
            .map(|(name, option)| (name.clone(), option.value.clone()))
            .collect();
        if let Ok((native, context)) = member_provider(self, member, &supplied) {
            for option in native
                .declare(context)?
                .options
                .into_iter()
                .chain(native.group_options(context))
            {
                provider.entry(option.name.into()).or_insert(ResolvedPresetOption {
                    value: option.default,
                    origin: None,
                });
            }
        }
        Ok(ResolvedPresetMemberOptions {
            recall_mode: overrides.standard_option(self, member, RECALL_MODE)?,
            recall_percentage: overrides.standard_option(self, member, RECALL_PERCENTAGE)?,
            provider,
        })
    }

    /// Edits a setting through Golden history. A preset ID writes a sparse
    /// override, and a None value restores inheritance or the member default.
    pub fn set_preset_member_option(
        &mut self,
        member: NodeId,
        preset: Option<NodeId>,
        option: PresetMemberOption<'_>,
        value: Option<ParamValue>,
    ) -> Result<(), String> {
        self.apply_edits().map_err(|error| error.to_string())?;
        let (member_node, branch) = self.option_branch(member, preset)?;
        let member_uuid = member_node.node_data().meta.uuid;
        let row = preset
            .and_then(|preset| override_rows(self, preset).find_map(|(id, row)| (id == member_uuid).then_some(row)));
        let is_provider = matches!(option, PresetMemberOption::Provider(_));
        let name = match option {
            PresetMemberOption::RecallMode => RECALL_MODE,
            PresetMemberOption::RecallPercentage => RECALL_PERCENTAGE,
            PresetMemberOption::Provider(name) => name,
        };
        let owner = if preset.is_some() { row } else { Some(member) };
        let definition = value
            .as_ref()
            .map(|_| self.option_parameter(member_node, branch.as_ref(), option))
            .transpose()?;
        let group_folder = folder(self, member, CAPTURE_FILTERS);
        let group_only = definition.as_ref().is_some_and(|(_, group_only)| *group_only)
            || (preset.is_none() && is_provider && group_folder.and_then(|id| leaf(self, id, name)).is_some());
        let target_folder = if group_only {
            group_folder
        } else if is_provider {
            owner.and_then(|node| folder(self, node, OPTIONS))
        } else {
            owner
        };
        let existing = target_folder.and_then(|node| leaf(self, node, name));
        let edit = if let Some((value, (mut parameter, _))) = value.zip(definition) {
            let value = if option == PresetMemberOption::RecallMode {
                let value = parameter.engine_prepare_param_value(value)?;
                if let ParamValue::Enum(mode) = &value {
                    validate_load_mode(mode, preset.is_some(), member_load_default(self, member_node))?;
                }
                value
            } else {
                value
            };
            // Existing Golden Parameter constraints remain authoritative on a known leaf.
            if let Some(existing) = existing {
                Some(set_param(existing.id(), value))
            } else {
                parameter.value = parameter.engine_prepare_param_value(value)?;
                Some(insert_option(
                    self,
                    preset.map(|id| (id, member_uuid)),
                    owner,
                    if group_only {
                        Some(CAPTURE_FILTERS)
                    } else {
                        is_provider.then_some(OPTIONS)
                    },
                    parameter,
                ))
            }
        } else if let Some(existing) = existing {
            if group_only || (preset.is_none() && !is_provider) {
                let default = if option == PresetMemberOption::RecallMode {
                    ParamValue::Enum(member_load_default(self, member_node).into())
                } else {
                    existing.default_value.clone()
                };
                Some(set_param(existing.id(), default))
            } else {
                let mut removed = existing.id();
                if is_provider
                    && let Some(parent) = target_folder
                    && children(self, parent).count() == 1
                {
                    removed = parent;
                }
                if let Some(row) = row
                    && children(self, row).all(|node| node.id() == removed || node.node_data().meta.decl_id.0 == MEMBER)
                {
                    removed = row;
                }
                Some(Edit::RemoveNode { node: removed })
            }
        } else {
            None
        };
        if let Some(edit) = edit {
            self.apply_atomic_edit_operation(|engine| -> Result<(), EngineEditError> {
                engine.edits.push(edit);
                engine.apply_edits()
            })
            .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(super) fn exclude_preset_member(
        &mut self,
        preset: NodeId,
        member: NodeId,
        excluded: bool,
    ) -> Result<(), String> {
        let (member, _) = self.option_branch(member, Some(preset))?;
        let uuid = member.node_data().meta.uuid;
        let row = override_rows(self, preset).find_map(|(id, row)| (id == uuid).then_some(row));
        if excluded {
            let keys = self
                .preset_local_states(preset)?
                .member_entries(uuid)
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            if !keys.is_empty() {
                let mut updated = self.preset_local_states(preset)?.clone();
                for key in keys {
                    updated.remove(&key);
                }
                let editors = super::stored_parameters::edits(self, preset, &updated);
                self.edits.push(super::edit_states(preset, move |states| {
                    *states = updated;
                    Ok(())
                }));
                for edit in editors {
                    self.edits.push(edit);
                }
            }
        }
        let existing = row.and_then(|row| leaf(self, row, EXCLUDE_MEMBER)).map(Node::id);
        if excluded {
            if let Some(node) = existing {
                self.edits.push(set_param(node, ParamValue::Bool(true)));
            } else {
                let marker = parameter("Exclude Member", EXCLUDE_MEMBER, ParamValue::Bool(true));
                let edit = insert_option(self, Some((preset, uuid)), row, None, marker);
                self.edits.push(edit);
            }
        }
        if !excluded && let Some(node) = existing {
            let removed = override_removal_roots(self, preset, &HashSet::from([uuid]));
            let owner = row.expect("the exclusion marker belongs to an override row");
            let has_other_options =
                children(self, owner).any(|child| child.id() != node && child.node_data().meta.decl_id.0 != MEMBER);
            if has_other_options {
                self.edits.push(Edit::RemoveNode { node });
            } else {
                for node in removed {
                    self.edits.push(Edit::RemoveNode { node });
                }
            }
        }
        self.apply_edits().map_err(|error| error.to_string())
    }

    pub(super) fn option_branch(
        &self,
        id: NodeId,
        preset: Option<NodeId>,
    ) -> Result<(&T, Option<PresetBranch<'_>>), String> {
        let member = self
            .nodes
            .get(id)
            .filter(|node| node.get_type() == PRESET_MEMBER_TYPE)
            .ok_or("invalid preset member")?;
        let members = member.node_data().parent.ok_or("preset member has no group")?;
        let group = member_group(self, members).ok_or("preset member is outside its group's Members folder")?;
        let branch = preset.map(|preset| PresetBranch::read(self, preset)).transpose()?;
        if branch.as_ref().is_some_and(|branch| branch.group != group) {
            return Err("preset and member belong to different groups".into());
        }
        Ok((member, branch))
    }

    fn option_parameter(
        &self,
        member: &T,
        branch: Option<&PresetBranch<'_>>,
        option: PresetMemberOption<'_>,
    ) -> Result<(Parameter, bool), String> {
        let definition = match option {
            PresetMemberOption::RecallMode => {
                let inherit = branch.is_some();
                let mut mode = parameter(
                    "Load Mode",
                    RECALL_MODE,
                    ParamValue::Enum(
                        if inherit {
                            "automatic"
                        } else {
                            member_load_default(self, member)
                        }
                        .into(),
                    ),
                );
                mode.constraints.enum_options = load_mode_options(inherit);
                return Ok((mode, false));
            }
            PresetMemberOption::RecallPercentage => leaf(self, member.id(), RECALL_PERCENTAGE),
            PresetMemberOption::Provider(name) => {
                let overrides = branch
                    .map(|branch| BranchOverrides::read(self, branch))
                    .unwrap_or_default();
                let values = provider_values(self, member, &overrides);
                let (provider, context) =
                    member_provider(self, member, &values).map_err(|_| "preset member provider is unavailable")?;
                if let Some(option) = provider
                    .group_options(context)
                    .into_iter()
                    .find(|option| option.name == name)
                {
                    if branch.is_some() {
                        return Err(format!("preset option '{name}' belongs to the group"));
                    }
                    return Ok((provider_parameter(option), true));
                }
                let option = provider
                    .declare(context)?
                    .options
                    .into_iter()
                    .find(|option| option.name == name)
                    .ok_or_else(|| format!("the provider does not declare option '{name}'"))?;
                return Ok((provider_parameter(option), false));
            }
        }
        .ok_or("standard preset member setting is missing")?;
        let meta = &definition.node_data().meta;
        let mut parameter = parameter(&meta.label, &meta.decl_id.0, definition.default_value.clone());
        parameter.constraints = definition.constraints.clone();
        Ok((parameter, false))
    }
}

fn provider_parameter(option: PresetOption) -> Parameter {
    let mut parameter = parameter(option.label, option.name, option.default);
    parameter.constraints = option.constraints;
    parameter
}

pub(super) fn missing_group_option_edits<T: Node>(engine: &Engine<T>, member: &T) -> Vec<Edit> {
    let supplied = provider_values(engine, member, &BranchOverrides::default());
    let Ok((provider, context)) = member_provider(engine, member, &supplied) else {
        return Vec::new();
    };
    let options = provider.group_options(context);
    let owner = member.id();
    if let Some(parent) = folder(engine, owner, CAPTURE_FILTERS) {
        return options
            .into_iter()
            .filter(|option| leaf(engine, parent, option.name).is_none())
            .map(|option| add_tree(engine, parent, NodeTree::new(provider_parameter(option))))
            .collect();
    }
    if options.is_empty() {
        return Vec::new();
    }
    let mut tree = settings_folder("Capture Filters", CAPTURE_FILTERS);
    tree.children.extend(
        options
            .into_iter()
            .map(|option| NodeTree::new(provider_parameter(option))),
    );
    vec![add_tree(engine, owner, tree)]
}

fn insert_option<T: Node>(
    engine: &Engine<T>,
    preset: Option<(NodeId, NodeUuid)>,
    owner: Option<NodeId>,
    option_folder: Option<&str>,
    option_parameter: Parameter,
) -> Edit {
    let mut tree = NodeTree::new(option_parameter);
    if let Some(declaration) = option_folder {
        if let Some(destination) = owner.and_then(|owner| folder(engine, owner, declaration)) {
            return add_tree(engine, destination, tree);
        }
        let label = if declaration == CAPTURE_FILTERS {
            "Capture Filters"
        } else {
            "Options"
        };
        tree = settings_folder(label, declaration).with_child(tree);
    }
    if let Some(destination) = owner {
        return add_tree(engine, destination, tree);
    }
    let (preset, member_uuid) = preset.expect("only sparse overrides lack an existing option owner");
    let mut reference = parameter(
        "Membership",
        MEMBER,
        ParamValue::Reference(NodeReference::new(member_uuid)),
    );
    reference.read_only = true;
    reference.persist_read_only_value = true;
    let label = engine
        .node_id_by_uuid(member_uuid)
        .and_then(|id| engine.nodes.get(id))
        .map_or("Member", |node| node.node_data().meta.label.as_str());
    tree = settings_folder(label, &format!("member_{}", member_uuid.0.simple()))
        .with_child(NodeTree::new(reference))
        .with_child(tree);
    if let Some(parent) = folder(engine, preset, OVERRIDES) {
        add_tree(engine, parent, tree)
    } else {
        add_tree(engine, preset, settings_folder("Members", OVERRIDES).with_child(tree))
    }
}

pub(super) fn settings_folder(label: &str, declaration: &str) -> NodeTree {
    let mut folder = Folder::new_schema_owned(label);
    folder.node_data_mut().meta.decl_id = DeclId(declaration.to_string());
    NodeTree::new(folder)
}

pub(super) fn add_tree<T: Node>(engine: &Engine<T>, parent: NodeId, tree: NodeTree) -> Edit {
    let prev_sibling = engine.nodes.get(parent).and_then(|node| node.node_data().last_child);
    Edit::AddNodeTree {
        tree,
        parent,
        prev_sibling,
    }
}

pub(super) fn set_param(node: NodeId, value: ParamValue) -> Edit {
    Edit::SetParam {
        node,
        value,
        behaviour: ParameterEventBehaviour::Coalesce,
    }
}

pub(super) fn folder<T: Node>(engine: &Engine<T>, parent: NodeId, declaration: &str) -> Option<NodeId> {
    PresetRead::untracked(engine).folder_by_decl(parent, declaration)
}

pub(super) fn leaf<'a, T: Node>(engine: &'a Engine<T>, parent: NodeId, declaration: &str) -> Option<&'a Parameter> {
    child_by_decl(engine, parent, declaration)?
        .as_any()
        .downcast_ref::<Parameter>()
}
