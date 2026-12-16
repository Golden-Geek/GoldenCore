use std::collections::BTreeMap;

use super::{ApplicationError, ProductionRuntime, ProjectLifecycle};
use crate::{
    extensions::{
        Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionViewContent, ExtensionViewRequest, WireCounter,
    },
    node::NodeUuid,
};

const MAX_PROJECTED_BYTES: usize = 64 * 1024;

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Resolves one view entry and projects only its granted fields from the actual live item.
    pub fn read_extension_view(&self, request: ExtensionViewRequest) -> Result<ExtensionViewContent, ApplicationError> {
        self.call_state(move |state| {
            if state.project_generation().get() != request.project_generation.get()
                || state.project_pause_error().is_some()
            {
                return Err(reject(
                    DiagnosticCode::StaleTarget,
                    "the workbench project has changed or is unavailable",
                ));
            }
            let engine = &state.engine;
            let (view, lease) = engine
                .extension_registry()
                .and_then(|registry| registry.extension_view(&request.id))
                .ok_or_else(|| {
                    reject(
                        DiagnosticCode::Unavailable,
                        "the editor or its read grant is unavailable",
                    )
                })?;
            if lease.identity().generation != request.generation {
                return Err(reject(
                    DiagnosticCode::StaleGeneration,
                    "the editor package has changed",
                ));
            }
            let attachment = engine
                .node_attachment(NodeUuid(request.target))
                .filter(|owner| {
                    engine.is_descendant_of(owner.node, engine.root) && engine.is_effectively_enabled(owner.node)
                })
                .ok_or_else(|| reject(DiagnosticCode::StaleTarget, "the editor target is absent or inactive"))?;
            let target = attachment.node;
            let attachment = WireCounter::new(attachment.serial());
            if target.0 != request.target_node.get()
                || request
                    .attachment
                    .map_or(!request.include_source, |previous| previous != attachment)
            {
                return Err(reject(DiagnosticCode::StaleTarget, "the editor target was reattached"));
            }
            if !engine
                .authored_extension_type(target)
                .is_some_and(|identity| identity.id == view.declaration.target)
            {
                return Err(reject(
                    DiagnosticCode::PermissionDenied,
                    "the editor does not support this item type",
                ));
            }
            let owner = engine
                .authored_extension_lease(target)
                .map_err(ApplicationError::Extension)?;
            if !owner.same(lease) {
                return Err(reject(
                    DiagnosticCode::StaleGeneration,
                    "the item and editor have different owners",
                ));
            }
            let node = engine.nodes.get(target).expect("resolved editor target");
            let mut fields = BTreeMap::new();
            let mut remaining = MAX_PROJECTED_BYTES;
            let children = std::iter::successors(node.node_data().first_child, |id| {
                engine.nodes.get(*id)?.node_data().next_sibling
            })
            .filter_map(|id| engine.nodes.get(id));
            for child in children {
                let id = child.node_data().meta.decl_id.0.as_str();
                if !view.declaration.fields.iter().any(|field| field.as_str() == id) {
                    continue;
                }
                let value = child
                    .engine_param_snapshot()
                    .map(|snapshot| snapshot.value)
                    .ok_or_else(|| reject(DiagnosticCode::StaleTarget, "an editor field moved or is unavailable"))?;
                remaining = remaining.checked_sub(value.retained_bytes()).ok_or_else(|| {
                    reject(
                        DiagnosticCode::InvalidPayload,
                        "editor field projection exceeds its byte limit",
                    )
                })?;
                fields.insert(id.to_owned(), value);
            }
            if fields.len() != view.declaration.fields.len() {
                return Err(reject(
                    DiagnosticCode::StaleTarget,
                    "an editor field moved or is unavailable",
                ));
            }
            Ok(ExtensionViewContent {
                title: node.node_data().meta.label.clone(),
                fields,
                attachment,
                source: request.include_source.then(|| view.source.to_string()),
            })
        })?
    }
}

fn reject(code: DiagnosticCode, message: &str) -> ApplicationError {
    ApplicationError::Extension(Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message)))
}
