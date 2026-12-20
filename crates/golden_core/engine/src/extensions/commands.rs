use std::any::TypeId;

use serde::Deserialize;

use crate::{
    application::{ExtensionAppOperation, ExtensionDecisionCommand, ExtensionParameterWrite},
    node::{Node, NodeId, NodeUuid},
    parameter::ParamValue,
};

use super::*;

type ItemOperation<T> = Box<dyn Fn(NodeUuid) -> ExtensionAppOperation<T> + Send + Sync>;

pub(super) struct RegisteredItemCommand {
    descriptor: ExtensionItemCommand,
    app: TypeId,
    operation: Opaque,
}

impl RegisteredItemCommand {
    pub(super) fn check_app<T: ProjectLifecycle>(&self) -> ContractResult<()> {
        if self.app != TypeId::of::<T>() {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                &self.descriptor.contract,
                "command observes a different application node type",
            ));
        }
        Ok(())
    }
}

impl ExtensionBuilder<'_> {
    /// Registers one app-owned project edit backed by a typed extension decision. UI and script
    /// callers supply only the stable command identity and the persistent UUID of its target.
    pub fn item_decision_command<T, I, O>(
        &mut self,
        descriptor: ExtensionItemCommand,
        observe: fn(&Engine<T>, NodeId) -> Result<(Option<QualifiedId>, I), String>,
        propose: fn(&Engine<T>, NodeId, &O) -> Result<Vec<ExtensionParameterWrite>, String>,
    ) -> ContractResult<()>
    where
        T: ProjectLifecycle,
        I: Clone + PartialEq + Serialize + Send + 'static,
        O: DeserializeOwned + Serialize + Send + 'static,
    {
        let invalid = |message| {
            diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidContract,
                &descriptor.contract,
                message,
            )
        };
        require_registration_capacity(self.registry.registrations, &descriptor.contract)?;
        let entry = self
            .registry
            .contracts
            .get(&descriptor.contract)
            .ok_or_else(|| invalid("command requires a registered typed decision"))?;
        if &entry.advertised.descriptor.owner != self.owner || !self.owner.contains(descriptor.id.owner()) {
            return Err(invalid(
                "command and decision must belong to the registration owner's namespace",
            ));
        }
        signature::<I, O>(entry, DiagnosticPhase::Prepare)?;
        if descriptor.label.trim().is_empty()
            || descriptor.label.len() > 128
            || descriptor.target_node_type.trim().is_empty()
            || descriptor.target_node_type.len() > 160
            || descriptor.placements.is_empty()
            || descriptor
                .suggested_shortcut
                .as_ref()
                .is_some_and(|shortcut| !valid_shortcut_key(&shortcut.key))
        {
            return Err(invalid(
                "invalid item command label, target type, placement or shortcut",
            ));
        }
        if self.registry.item_commands.contains_key(&descriptor.id) {
            return Err(diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::Conflict,
                &descriptor.contract,
                format!("duplicate command {}", descriptor.id),
            ));
        }
        let key = descriptor.contract.clone();
        let label = descriptor.label.clone();
        let target_type = descriptor.target_node_type.clone();
        let operation: ItemOperation<T> = Box::new(move |target| {
            let target_type = target_type.clone();
            let command = ExtensionDecisionCommand {
                label: label.clone(),
                key: key.clone(),
                target,
                cancellation: Default::default(),
            };
            ExtensionAppOperation::decision(
                command,
                move |engine: &Engine<T>, node| {
                    if !engine
                        .nodes
                        .get(node)
                        .is_some_and(|target| target.get_type() == target_type)
                    {
                        return Err(format!("This command requires a {target_type} item."));
                    }
                    observe(engine, node)
                },
                propose,
            )
        });
        self.registry.item_commands.insert(
            descriptor.id.clone(),
            RegisteredItemCommand {
                descriptor,
                app: TypeId::of::<T>(),
                operation: Box::new(operation),
            },
        );
        self.registry.registrations += 1;
        Ok(())
    }
}

impl RegistrySnapshot {
    /// Lists item decisions that can be placed in the workbench.
    pub fn item_commands(&self) -> impl Iterator<Item = &ExtensionItemCommand> {
        self.item_commands.values().map(|command| &command.descriptor).chain(
            self.published
                .commands
                .values()
                .filter(|command| self.guests.get(&command.package).is_some_and(|worker| worker.is_live()))
                .map(|command| &command.descriptor),
        )
    }

    pub(crate) fn item_command_operation<T: ProjectLifecycle>(
        &self,
        payload: &serde_json::Value,
    ) -> Result<ExtensionAppOperation<T>, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Invocation {
            id: QualifiedId,
            target: NodeUuid,
        }
        let invocation: Invocation = Invocation::deserialize(payload).map_err(|error| error.to_string())?;
        if let Some(command) = self.published.commands.get(&invocation.id)
            && let Some(owner) = self.lease(&command.package)
        {
            return Ok(command.operation(owner, invocation.target));
        }
        let operation = self
            .item_commands
            .get(&invocation.id)
            .and_then(|command| command.operation.downcast_ref::<ItemOperation<T>>())
            .ok_or_else(|| format!("Extension command {} is unavailable.", invocation.id))?;
        Ok(operation(invocation.target))
    }
}

pub(crate) type PreparedPackageCommands = BTreeMap<QualifiedId, Arc<PreparedPackageCommand>>;

pub(crate) struct PreparedPackageCommand {
    pub(super) package: PackageId,
    descriptor: ExtensionItemCommand,
    declaration: PackageItemCommand,
}

pub(crate) fn prepare_package_commands(
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
    artifacts: &[PackageArtifact],
) -> ContractResult<PreparedPackageCommands> {
    let mut commands = BTreeMap::new();
    for artifact in artifacts {
        let Some(active) = plan
            .active
            .get(&artifact.manifest().id)
            .filter(|active| active.selection.digest == artifact.digest())
        else {
            continue;
        };
        let package = &active.selection.package;
        for declaration in &artifact.manifest().commands {
            if [PermissionKind::Command, PermissionKind::ProjectWrite]
                .into_iter()
                .chain((!declaration.read.is_empty()).then_some(PermissionKind::ProjectRead))
                .any(|kind| {
                    !active
                        .grants
                        .iter()
                        .any(|grant| grant.kind == kind && grant.scope == declaration.id)
                })
            {
                continue;
            }
            require_registration_capacity(base.item_commands.len() + commands.len(), &declaration.contract)?;
            let id = QualifiedId::new(package.clone().into(), declaration.id.clone());
            if base.item_commands.contains_key(&id) || commands.contains_key(&id) {
                return Err(diagnostic(
                    DiagnosticPhase::Prepare,
                    DiagnosticCode::Conflict,
                    &declaration.contract,
                    format!("duplicate command {id}"),
                ));
            }
            commands.insert(
                id.clone(),
                Arc::new(PreparedPackageCommand {
                    package: package.clone(),
                    descriptor: ExtensionItemCommand {
                        id,
                        label: declaration.label.clone(),
                        contract: declaration.contract.clone(),
                        target_node_type: "folder".into(),
                        target_authored_type: Some(declaration.target.clone()),
                        placements: declaration.placements.clone(),
                        suggested_shortcut: None,
                    },
                    declaration: declaration.clone(),
                }),
            );
        }
    }
    Ok(commands)
}

impl PreparedPackageCommand {
    fn operation<T: ProjectLifecycle>(
        self: &Arc<Self>,
        owner: ExtensionLease,
        target: NodeUuid,
    ) -> ExtensionAppOperation<T> {
        let command = ExtensionDecisionCommand {
            label: self.descriptor.label.clone(),
            key: self.descriptor.contract.clone(),
            target,
            cancellation: Default::default(),
        };
        let read = self.clone();
        let write = self.clone();
        let expected = owner.clone();
        ExtensionAppOperation::package_decision(
            owner,
            command,
            move |engine: &Engine<T>, node| {
                let identity = engine.authored_extension_type(node);
                if !identity.is_some_and(|ty| ty.id == read.declaration.target)
                    || !engine
                        .authored_extension_lease(node)
                        .is_ok_and(|lease| lease.same(&expected))
                {
                    return Err("command target must be an item of the declared package type".into());
                }
                let fields = crate::application::command_fields(engine, target, &read.declaration.read)?;
                let values = fields
                    .into_iter()
                    .map(|(id, (node, _))| {
                        let value = engine
                            .nodes
                            .get(node)
                            .and_then(Node::engine_param_snapshot)
                            .ok_or_else(|| format!("{id} must be a typed parameter"))?
                            .value;
                        Ok((id, value))
                    })
                    .collect::<Result<BTreeMap<LocalId, ParamValue>, String>>()?;
                Ok((None, values))
            },
            move |engine: &Engine<T>, _, values: &BTreeMap<LocalId, ParamValue>| {
                if values.keys().any(|id| !write.declaration.write.contains(id)) {
                    return Err("command proposed a field outside its write declaration".into());
                }
                let fields = crate::application::command_fields(engine, target, &values.keys().cloned().collect())?;
                fields
                    .into_iter()
                    .map(|(id, (node, uuid))| {
                        let value = values[&id].clone();
                        let current = engine
                            .nodes
                            .get(node)
                            .and_then(Node::engine_param_snapshot)
                            .ok_or_else(|| format!("{id} must be a typed parameter"))?
                            .value;
                        if std::mem::discriminant(&current) != std::mem::discriminant(&value) {
                            return Err(format!("command value differs from the declared type of {id}"));
                        }
                        Ok(ExtensionParameterWrite { target: uuid, value })
                    })
                    .collect()
            },
        )
    }
}

fn valid_shortcut_key(key: &str) -> bool {
    (key.len() == 1 && key.as_bytes()[0].is_ascii_graphic() && !key.as_bytes()[0].is_ascii_uppercase())
        || matches!(
            key,
            "backspace" | "delete" | "enter" | "arrowup" | "arrowdown" | "arrowleft" | "arrowright"
        )
        || key
            .strip_prefix('f')
            .and_then(|suffix| suffix.parse::<u8>().ok())
            .is_some_and(|number| (1..=12).contains(&number) && key == format!("f{number}"))
}
