use std::any::TypeId;

use serde::Deserialize;

use crate::{
    application::{ExtensionAppOperation, ExtensionDecisionCommand, ExtensionParameterWrite},
    node::{NodeId, NodeUuid},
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
    /// Lists the app-owned item decisions that can be placed in the workbench.
    pub fn item_commands(&self) -> impl Iterator<Item = &ExtensionItemCommand> {
        self.item_commands.values().map(|command| &command.descriptor)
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
        let operation = self
            .item_commands
            .get(&invocation.id)
            .and_then(|command| command.operation.downcast_ref::<ItemOperation<T>>())
            .ok_or_else(|| format!("Extension command {} is unavailable.", invocation.id))?;
        Ok(operation(invocation.target))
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
