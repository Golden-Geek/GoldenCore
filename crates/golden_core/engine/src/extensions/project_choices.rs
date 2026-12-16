use crate::{
    app::{PROJECT_SETTINGS_DECL_ID, live_child_by_decl},
    node::NodeId,
    parameter::{ParamValue, ParameterControlMode, ParameterEnumDomainPolicy, ParameterSnapshot},
    ui_sync::UiEditIntent,
};

use super::*;

impl ExtensionBuilder<'_> {
    /// Binds a project decision to an app-owned open enum parameter below Project Settings.
    /// The parameter's declared default is a sentinel for following the contract default.
    pub fn bind_project_choice<I: 'static, O: 'static>(
        &mut self,
        decision: &DecisionKey<I, O>,
        path: &[&str],
    ) -> ContractResult<()> {
        self.bind_project_choice_path(&decision.key, path, |entry| {
            signature::<I, O>(entry, DiagnosticPhase::Prepare).map(|_| ())
        })
    }

    fn bind_project_choice_path(
        &mut self,
        key: &ContractKey,
        path: &[&str],
        validate: impl FnOnce(&ContractEntry) -> ContractResult<()>,
    ) -> ContractResult<()> {
        if path.is_empty() || path.len() > 32 {
            return Err(project_error(
                key,
                DiagnosticCode::InvalidContract,
                "invalid Project Settings parameter path",
            ));
        }
        let path: Vec<LocalId> = path
            .iter()
            .map(|segment| segment.parse())
            .collect::<Result<_, _>>()
            .map_err(|error| {
                project_error(
                    key,
                    DiagnosticCode::InvalidContract,
                    &format!("invalid Project Settings path. {error}"),
                )
            })?;
        if self
            .registry
            .contracts
            .values()
            .any(|entry| entry.project_choice_path.as_ref() == Some(&path))
        {
            return Err(project_error(
                key,
                DiagnosticCode::Conflict,
                "the Project Settings parameter already controls a decision",
            ));
        }
        let entry = self
            .registry
            .contracts
            .get_mut(key)
            .ok_or_else(|| project_error(key, DiagnosticCode::InvalidContract, "the decision is not registered"))?;
        if &entry.advertised.descriptor.owner != self.owner
            || entry.advertised.descriptor.selection != SelectionScope::Project
            || entry.project_choice_path.is_some()
        {
            return Err(project_error(
                key,
                DiagnosticCode::InvalidContract,
                "the owner must bind one parameter to a project-scoped decision",
            ));
        }
        validate(entry)?;
        entry.project_choice_path = Some(path);
        Ok(())
    }
}

impl ModuleExtensions<'_> {
    /// Binds a prepared module decision to an open enum below the host's Project Settings.
    pub fn bind_prepared_project_choice(&mut self, key: &ContractKey, path: &[&str]) -> ContractResult<()> {
        let invalid = || {
            project_error(
                key,
                DiagnosticCode::InvalidContract,
                "the prepared decision is not registered",
            )
        };
        let owner = self
            .registry
            .contracts
            .get(key)
            .filter(|entry| entry.is_prepared_decision())
            .ok_or_else(invalid)?
            .advertised
            .descriptor
            .owner
            .clone();
        self.register(&owner, |builder| {
            builder.bind_project_choice_path(key, path, |_| Ok(()))
        })
    }
}

struct ProjectChoiceParameter {
    node: NodeId,
    label: String,
    default: String,
    requested: Option<QualifiedId>,
    snapshot: ParameterSnapshot,
}

impl ProjectChoiceParameter {
    fn editable(&self) -> bool {
        !self.snapshot.read_only
            && self.snapshot.control.mode == ParameterControlMode::Manual
            && self.snapshot.constraints.enum_domain == Some(ParameterEnumDomainPolicy::Open)
    }
}

impl<T: Node> Engine<T> {
    /// Reads the stable requested provider of a bound project decision for its invocation path.
    pub fn requested_project_provider(&self, key: &ContractKey) -> ContractResult<Option<QualifiedId>> {
        let (entry, _) = self.project_choice_entry(key)?;
        Ok(self.project_choice_parameter(key, entry)?.requested)
    }

    pub(crate) fn extension_project_choices(&self, registry: &RegistrySnapshot) -> Vec<ExtensionProjectChoice> {
        registry
            .contracts
            .iter()
            .filter(|(_, entry)| entry.project_choice_path.is_some())
            .filter_map(|(key, entry)| {
                let slot = self.project_choice_parameter(key, entry).ok()?;
                let mut candidates: BTreeSet<_> = entry.implementations.keys().cloned().collect();
                if let Some(plan) = registry.plan() {
                    candidates.extend(plan.contributions.iter().filter_map(|contribution| {
                        let implementation = &contribution.key.implementation;
                        (&contribution.key.contract == key
                            && registry
                                .choose(entry, ChoiceRequest::Keyed(implementation))
                                .effective
                                .is_some())
                        .then(|| implementation.clone())
                    }));
                }
                Some(ExtensionProjectChoice {
                    contract: key.clone(),
                    choice: registry.choose(entry, ChoiceRequest::Selected(slot.requested.as_ref())),
                    candidates: candidates.into_iter().collect(),
                    editable: slot.editable(),
                    label: slot.label,
                })
            })
            .collect()
    }

    pub(crate) fn project_provider_edit(
        &self,
        key: &ContractKey,
        epoch: WireCounter,
        expected: Option<&QualifiedId>,
        requested: Option<&QualifiedId>,
    ) -> ContractResult<UiEditIntent> {
        let (entry, registry) = self.project_choice_entry(key)?;
        if registry.epoch() != epoch {
            return Err(project_error(
                key,
                DiagnosticCode::StaleGeneration,
                "The extension registry changed. Review the provider again.",
            ));
        }
        let slot = self.project_choice_parameter(key, entry)?;
        if slot.requested.as_ref() != expected {
            return Err(project_error(
                key,
                DiagnosticCode::RevisionConflict,
                "The requested provider changed. Review the provider again.",
            ));
        }
        if !slot.editable() {
            return Err(project_error(
                key,
                DiagnosticCode::Rejected,
                "The provider parameter must be a writable, manual open enum.",
            ));
        }
        if let Some(implementation) = requested
            && registry
                .choose(entry, ChoiceRequest::Keyed(implementation))
                .effective
                .is_none()
        {
            return Err(project_error(
                key,
                DiagnosticCode::Unavailable,
                "The requested provider is unavailable.",
            ));
        }
        Ok(UiEditIntent::SetParam {
            node: slot.node,
            value: ParamValue::Enum(requested.map_or(slot.default, ToString::to_string)),
            behaviour: slot.snapshot.event_behaviour,
        })
    }

    fn project_choice_entry(&self, key: &ContractKey) -> ContractResult<(&ContractEntry, &RegistrySnapshot)> {
        let registry = self.extension_registry().ok_or_else(|| {
            project_error(
                key,
                DiagnosticCode::Unavailable,
                "The extension registry is unavailable.",
            )
        })?;
        let entry = registry
            .contracts
            .get(key)
            .filter(|entry| entry.project_choice_path.is_some())
            .ok_or_else(|| {
                project_error(
                    key,
                    DiagnosticCode::Unavailable,
                    "This decision has no Project Settings provider parameter.",
                )
            })?;
        Ok((entry, registry))
    }

    fn project_choice_parameter(
        &self,
        key: &ContractKey,
        entry: &ContractEntry,
    ) -> ContractResult<ProjectChoiceParameter> {
        let find_slot = || {
            let settings = live_child_by_decl(self, self.root, PROJECT_SETTINGS_DECL_ID)?;
            let node = entry
                .project_choice_path
                .as_ref()?
                .iter()
                .try_fold(settings, |parent, segment| {
                    live_child_by_decl(self, parent, segment.as_str())
                })?;
            let parameter = self.nodes.get(node)?;
            let snapshot = parameter.engine_param_snapshot()?;
            Some((node, parameter.node_data().meta.label.clone(), snapshot))
        };
        let invalid = || {
            project_error(
                key,
                DiagnosticCode::InvalidContract,
                "The bound Project Settings parameter must be an enum with an unqualified default.",
            )
        };
        let (node, label, snapshot) = find_slot().ok_or_else(invalid)?;
        let (ParamValue::Enum(value), ParamValue::Enum(default)) = (&snapshot.value, &snapshot.default_value) else {
            return Err(invalid());
        };
        if default.parse::<QualifiedId>().is_ok() {
            return Err(invalid());
        }
        let requested = (value != default).then(|| value.parse()).transpose().map_err(|_| {
            project_error(
                key,
                DiagnosticCode::InvalidPayload,
                "The saved provider identity is invalid.",
            )
        })?;
        Ok(ProjectChoiceParameter {
            node,
            label,
            default: default.clone(),
            requested,
            snapshot,
        })
    }
}

fn project_error(key: &ContractKey, code: DiagnosticCode, message: &str) -> Box<Diagnostic> {
    diagnostic(DiagnosticPhase::Resolve, code, key, message)
}
