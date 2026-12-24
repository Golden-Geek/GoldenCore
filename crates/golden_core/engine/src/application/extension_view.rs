use std::collections::BTreeMap;

use super::{ApplicationError, ProductionRuntime, ProductionState, ProjectLifecycle};
use crate::{
    engine::{Engine, NodeAttachment},
    extensions::{
        Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionLease, ExtensionViewContent, ExtensionViewFailureRequest,
        ExtensionViewRequest, PermissionKind, PreparedView, WireCounter, resolve_bundle_source,
    },
    node::{NodeId, NodeUuid},
};

const MAX_PROJECTED_BYTES: usize = 64 * 1024;

impl<T: ProjectLifecycle> ProductionRuntime<T> {
    /// Captures data for an application command initiated on an attached extension view.
    /// The host owns the command and must constrain the returned data to its declared scope.
    /// The callback has the same control-thread constraints as [Self::capture_app].
    pub fn capture_extension_view_command<R: Send + 'static>(
        &self,
        request: ExtensionViewRequest,
        capture: impl FnOnce(&Engine<T>, NodeId) -> R + Send + 'static,
    ) -> Result<R, ApplicationError> {
        self.call_state(move |state| {
            if request.include_source || request.attachment.is_none() {
                return Err(reject(
                    DiagnosticCode::InvalidPayload,
                    "the command requires an attached view",
                ));
            }
            let (view, _, attachment) = authorize_view(state, &request)?;
            let engine = &state.engine;
            if !engine.extension_registry().is_some_and(|registry| {
                registry.viewport_write_granted(view) && registry.viewport_permission(view, PermissionKind::ProjectRead)
            }) {
                return Err(reject(
                    DiagnosticCode::PermissionDenied,
                    "the view command is not approved",
                ));
            }
            Ok(capture(engine, attachment.node))
        })?
    }

    /// Maps a renderer position through the debug data of its authorized package revision.
    pub fn resolve_extension_view_failure(
        &self,
        request: ExtensionViewFailureRequest,
    ) -> Result<Diagnostic, ApplicationError> {
        let ExtensionViewFailureRequest { view, position } = request;
        if view.include_source || view.attachment.is_none() || position.line == 0 || position.column == 0 {
            return Err(reject(
                DiagnosticCode::InvalidPayload,
                "the renderer fault requires an attached view and position",
            ));
        }
        let (package, map) = self.call_state(move |state| {
            let (current, _, _) = authorize_view(state, &view)?;
            Ok::<_, ApplicationError>((current.package.clone(), current.source_map.clone()))
        })??;
        let mut diagnostic = Diagnostic::new(
            DiagnosticPhase::Invoke,
            DiagnosticCode::GuestFault,
            "The extension renderer stopped.",
        );
        diagnostic.package = Some(package);
        diagnostic.details.source = map
            .as_deref()
            .and_then(|map| resolve_bundle_source(map, position.line, position.column));
        if diagnostic.details.source.is_some() {
            diagnostic.details.recovery = Some("Correct the renderer source and reload the extension.".into());
        }
        Ok(diagnostic)
    }

    /// Resolves one view entry and projects only its granted fields from the actual live item.
    pub fn read_extension_view(&self, request: ExtensionViewRequest) -> Result<ExtensionViewContent, ApplicationError> {
        self.call_state(move |state| {
            let (view, _, attachment) = authorize_view(state, &request)?;
            let engine = &state.engine;
            let target = attachment.node;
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
                attachment: WireCounter::new(attachment.serial()),
                source: request.include_source.then(|| view.source.to_string()),
            })
        })?
    }
}

pub(super) fn authorize_view<'a, T: ProjectLifecycle>(
    state: &'a ProductionState<T>,
    request: &ExtensionViewRequest,
) -> Result<(&'a PreparedView, &'a ExtensionLease, NodeAttachment), ApplicationError> {
    if state.project_generation().get() != request.project_generation.get() || state.project_pause_error().is_some() {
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
        .filter(|owner| engine.is_descendant_of(owner.node, engine.root) && engine.is_effectively_enabled(owner.node))
        .ok_or_else(|| reject(DiagnosticCode::StaleTarget, "the editor target is absent or inactive"))?;
    let target = attachment.node;
    if target.0 != request.target_node.get()
        || request.attachment.map_or(!request.include_source, |previous| {
            previous.get() != attachment.serial()
        })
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
    Ok((view, lease, attachment))
}

fn reject(code: DiagnosticCode, message: &str) -> ApplicationError {
    ApplicationError::Extension(Box::new(Diagnostic::new(DiagnosticPhase::Invoke, code, message)))
}
