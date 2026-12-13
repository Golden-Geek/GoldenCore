use std::sync::Arc;

use golden_protocol::{
    PRESET_OPERATION_NAMESPACE, UiPresetCaptureMode, UiPresetEdit, UiPresetQuery, UiPresetRecallMode,
    UiPresetRecallScope,
};

use crate::{
    engine::NodeExecutionRule,
    events::{CustomEvent, EventFrame},
    node::{
        Node, NodeCreationContext, NodeId, NodeScriptDescriptor, NodeUserPermissions, NodeUuid, UserContainerRules,
    },
    parameter::{Enum, NodeReference, ParamValue, ParameterEnumOption, ReferenceTargetKind},
    process_ctx::ProcessCtx,
    script::{ScriptAppOperationRequest, app_operations::APP_OPERATION_RESULT_TOPIC},
};

use super::{PRESET_MEMBER_TYPE, PRESET_TYPE};

/// Runtime node type for an authored preset automation command.
pub const PRESET_COMMAND_TYPE: &str = "preset_command";
/// Transient committed result of a command, with the shared app operation reply envelope.
pub const PRESET_COMMAND_RESULT_TOPIC: &str = "golden.presets.commandResult";

fn operations() -> Vec<ParameterEnumOption> {
    [
        ("recallNow", "Recall Now"),
        ("timedRecall", "Timed Recall"),
        ("includeAll", "Include All"),
        ("changedOnly", "Changed Only"),
        ("captureMember", "Capture Member"),
        ("update", "Update"),
        ("inspect", "Inspect"),
    ]
    .into_iter()
    .map(|(id, label)| ParameterEnumOption {
        variant_id: id.into(),
        label: label.into(),
        value: ParamValue::Str(id.into()),
        tags: Vec::new(),
        ordering: None,
    })
    .collect()
}

/// A typed command that uses the shared preset operation service when triggered.
#[crate::node("preset_command", label = "Preset Command", can_be_disabled = true, user_permissions = NodeUserPermissions {
    can_edit_name: true, can_remove_and_duplicate: true, ..Default::default()
})]
#[children(
    operation: Enum = "recallNow" (label = "Operation", enum_options = operations(), constraint_policy = "reject");
    preset: NodeReference = NodeReference::empty() (
        label = "Preset", reference_target_kind = ReferenceTargetKind::AnyNode,
        reference_allowed_node_types = vec![PRESET_TYPE.into()]
    );
    member: NodeReference = NodeReference::empty() (
        label = "Member", reference_target_kind = ReferenceTargetKind::AnyNode,
        reference_allowed_node_types = vec![PRESET_MEMBER_TYPE.into()],
        description = "Optional for recall and Update. Required for Capture Member."
    );
    trigger: ParamValue = ParamValue::Trigger() (label = "Execute");
)]
pub struct PresetCommandNode {
    #[state(default = Arc::new(()))]
    owner: Arc<()>,
    #[state(default = false)]
    ready: bool,
    #[state(default = 0)]
    sequence: u64,
}

impl PresetCommandNode {
    fn enqueue(&self, ctx: &mut ProcessCtx, id: &str) -> Result<(), String> {
        if !self.ready || !self.node_data().effective_enabled {
            return Err("The preset command is disabled or inactive".into());
        }
        let preset = assigned(self.preset.get_ref()).ok_or("Assign a preset before executing the command")?;
        let member = assigned(self.member.get_ref());
        let operation = self.operation.get_ref().as_str();
        let (endpoint, payload) = if operation == "inspect" {
            (
                "inspect",
                serde_json::to_value(UiPresetQuery::Preset {
                    preset,
                    after: None,
                    limit: 16,
                }),
            )
        } else {
            let edit = match operation {
                "recallNow" | "timedRecall" => UiPresetEdit::Recall {
                    preset,
                    mode: if operation == "timedRecall" {
                        UiPresetRecallMode::Timed
                    } else {
                        UiPresetRecallMode::Immediate
                    },
                    scope: member.map_or(UiPresetRecallScope::All, |member| UiPresetRecallScope::Member {
                        member,
                    }),
                },
                "includeAll" => UiPresetEdit::Capture {
                    preset,
                    mode: UiPresetCaptureMode::IncludeAll,
                },
                "changedOnly" => UiPresetEdit::Capture {
                    preset,
                    mode: UiPresetCaptureMode::ChangedOnly,
                },
                "captureMember" => UiPresetEdit::Capture {
                    preset,
                    mode: UiPresetCaptureMode::ManualSelection {
                        members: vec![member.ok_or("Assign a member before capturing it")?],
                        slots: vec![],
                    },
                },
                "update" => UiPresetEdit::Capture {
                    preset,
                    mode: member.map_or(UiPresetCaptureMode::Update, |member| {
                        UiPresetCaptureMode::UpdateMember { member }
                    }),
                },
                _ => return Err(format!("Unknown preset operation '{operation}'")),
            };
            ("edit", serde_json::to_value(edit))
        };
        let reservation = ScriptAppOperationRequest::reserve(id, PRESET_OPERATION_NAMESPACE, endpoint)?;
        let request = reservation
            .finish(payload.map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        ctx.enqueue_app_operation(self.id(), Arc::downgrade(&self.owner), request);
        Ok(())
    }
}

fn assigned(reference: &NodeReference) -> Option<NodeUuid> {
    let uuid = reference.uuid();
    (!uuid.is_nil()).then_some(uuid)
}

#[crate::node("preset_command", from_struct)]
impl Node for PresetCommandNode {
    fn is_declared_user_item(&self) -> bool {
        true
    }

    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[]))
    }

    fn needs_update(&self) -> bool {
        false
    }

    fn execution_rule(&self) -> NodeExecutionRule {
        NodeExecutionRule::passive()
    }

    fn inbox_requires_tree_snapshot(&self, _: &EventFrame) -> bool {
        false
    }

    fn on_node_ready(&mut self, _: &mut ProcessCtx, _: NodeCreationContext) {
        self.ready = true;
    }

    fn on_effective_enabled_changed(&mut self, _: &mut ProcessCtx, enabled: bool) {
        if !enabled {
            self.owner = Arc::new(());
        }
    }

    fn destroy(&mut self, _: &mut ProcessCtx) {
        self.owner = Arc::new(());
        self.ready = false;
    }

    fn on_param_change(&mut self, ctx: &mut ProcessCtx, parameter: NodeId, _: ParamValue) {
        if parameter != self.trigger.id() || !self.ready || !self.node_data().effective_enabled {
            return;
        }
        self.sequence = self.sequence.wrapping_add(1);
        let id = format!("preset-{}-{}", self.node_data().meta.uuid.0, self.sequence);
        if let Err(error) = self.enqueue(ctx, &id) {
            ctx.set_node_warning_with(self.id(), Some("preset_command"), error, None);
        }
    }

    fn engine_script_descriptor(&self) -> NodeScriptDescriptor {
        let mut descriptor = NodeScriptDescriptor::default();
        descriptor.add_method("execute");
        descriptor
    }

    fn engine_call_custom_script_method(
        &mut self,
        ctx: &mut ProcessCtx,
        method: &str,
        args: &[ParamValue],
    ) -> Result<bool, String> {
        if method != "execute" {
            return Ok(false);
        }
        let [ParamValue::Str(id)] = args else {
            return Err("execute expects a request id string".into());
        };
        self.enqueue(ctx, id)?;
        Ok(true)
    }

    fn on_custom_event(&mut self, ctx: &mut ProcessCtx, mut event: CustomEvent) {
        if event.topic != APP_OPERATION_RESULT_TOPIC || event.origin != Some(self.id()) {
            return;
        }
        let reply = &event.payload["args"][0];
        if reply["status"] == "rejected" {
            let message = reply["message"].as_str().unwrap_or("Preset command rejected");
            ctx.set_node_warning_with(self.id(), Some("preset_command"), message, None);
        } else {
            ctx.clear_node_warning(self.id(), Some("preset_command"));
        }
        event.topic = PRESET_COMMAND_RESULT_TOPIC.into();
        ctx.emit_custom_event(event);
    }
}
