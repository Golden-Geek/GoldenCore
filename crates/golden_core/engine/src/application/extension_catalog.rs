use std::{collections::BTreeSet, sync::Arc};

use golden_protocol::{UiCreatableUserItemDto, UiExtensionCatalogChanged, UiExtensionCatalogPatch};
use serde_json::Value;

use crate::{
    app::{ProjectGeneration, ProjectLifecycle},
    blueprints::{BLUEPRINT_TYPE_PREFIX, BlueprintDecl, BlueprintId},
    engine::Engine,
    extensions::{AuthoredTypeIdentity, ContractResult, DiagnosticCode, PackageId, RegistrySnapshot},
    node::{Node, UserCreatableItem},
};

use super::{
    ProductionRuntime,
    extension_manager::{control_error, extension_error},
};

const CATALOG_ADMISSION_BATCH: usize = 64;

#[derive(Clone, Copy)]
pub(super) struct CatalogFence {
    pub project: ProjectGeneration,
    pub graph: u64,
}

/// Prepares the affected menu lists outside the commit turn. Admission uses the
/// same container rules that ordinary item creation will recheck.
pub(super) fn prepare<T: ProjectLifecycle>(
    runtime: &ProductionRuntime<T>,
    base: &RegistrySnapshot,
    fence: CatalogFence,
    next: &RegistrySnapshot,
    blueprints: &[BlueprintDecl<T>],
) -> ContractResult<Value> {
    let mut catalog = Vec::new();
    let limit = base.description().limits.max_payload_bytes as usize;
    let mut catalog_bytes = 0;
    if !base.blueprints.is_empty() || !blueprints.is_empty() {
        let protected: Arc<BTreeSet<_>> = Arc::new(
            base.authored
                .values()
                .map(|definition| &definition.identity)
                .filter(|identity| {
                    let owner = identity
                        .id
                        .owner()
                        .as_str()
                        .parse::<PackageId>()
                        .expect("validated authored owner");
                    next.leases.contains_key(&owner)
                        && next
                            .authored
                            .get(&identity.id)
                            .is_none_or(|updated| updated.identity != **identity)
                })
                .cloned()
                .collect(),
        );
        let removed: BTreeSet<_> = base.blueprints.iter().map(BlueprintId::to_type_id).collect();
        let items: Arc<[_]> = blueprints
            .iter()
            .map(|blueprint| {
                UiCreatableUserItemDto::from(UserCreatableItem::new(
                    blueprint.type_id(),
                    blueprint.item_kind.clone(),
                    blueprint.label.clone(),
                ))
            })
            .collect::<Vec<_>>()
            .into();
        let snapshot = runtime.read_model().current_snapshot();
        for nodes in snapshot.nodes.chunks(CATALOG_ADMISSION_BATCH) {
            let ids: Vec<_> = nodes.iter().map(|node| node.node_id).collect();
            let candidates = items.clone();
            let protected = protected.clone();
            let accepted = runtime
                .inner
                .control
                .call(move |state| {
                    if state.project_generation() != fence.project
                        || state.engine.catalog_graph_version() != fence.graph
                    {
                        return Err(extension_error(
                            DiagnosticCode::StaleProject,
                            "catalog targets changed during preparation",
                        ));
                    }
                    for id in &ids {
                        if let Some(identity) = state.engine.authored_extension_type(*id)
                            && protected.contains(identity)
                        {
                            return Err(live_schema_conflict(identity));
                        }
                    }
                    Ok(ids
                        .iter()
                        .map(|id| {
                            candidates
                                .iter()
                                .enumerate()
                                .filter_map(|(index, item)| {
                                    state
                                        .engine
                                        .parent_accepts_catalog_item_kind(*id, &item.item_kind)
                                        .then_some(index)
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>())
                })
                .map_err(control_error)?
                .output?;
            for (node, accepted) in nodes.iter().zip(accepted) {
                if accepted.is_empty()
                    && !node
                        .creatable_user_items
                        .iter()
                        .any(|item| removed.contains(&item.node_type))
                {
                    continue;
                }
                let mut next: Vec<_> = node
                    .creatable_user_items
                    .iter()
                    .filter(|item| !removed.contains(&item.node_type))
                    .cloned()
                    .collect();
                let blueprint_start = next
                    .iter()
                    .position(|item| item.node_type.starts_with(BLUEPRINT_TYPE_PREFIX))
                    .unwrap_or(next.len());
                next.extend(accepted.into_iter().map(|index| items[index].clone()));
                next[blueprint_start..].sort_by(|left, right| left.node_type.cmp(&right.node_type));
                if next != node.creatable_user_items {
                    let patch = UiExtensionCatalogPatch {
                        node: node.node_id,
                        items: next,
                    };
                    catalog_bytes += serde_json::to_vec(&patch)
                        .map_err(|error| extension_error(DiagnosticCode::Rejected, error.to_string()))?
                        .len()
                        + 1;
                    if catalog_bytes > limit {
                        return Err(catalog_limit());
                    }
                    catalog.push(patch);
                }
            }
        }
    }
    let change = UiExtensionCatalogChanged {
        epoch: next.epoch().to_string(),
        catalogs: catalog,
    };
    let bytes =
        serde_json::to_vec(&change).map_err(|error| extension_error(DiagnosticCode::Rejected, error.to_string()))?;
    if bytes.len() > limit {
        return Err(catalog_limit());
    }
    serde_json::to_value(change).map_err(|error| extension_error(DiagnosticCode::Rejected, error.to_string()))
}

fn live_schema_conflict(identity: &AuthoredTypeIdentity) -> Box<crate::extensions::Diagnostic> {
    let mut diagnostic = extension_error(
        DiagnosticCode::Deferred,
        "the current project still contains objects of the previous authored schema",
    );
    diagnostic.package = identity.id.owner().as_str().parse().ok();
    diagnostic.declaration = Some(identity.id.to_string());
    diagnostic
}

fn catalog_limit() -> Box<crate::extensions::Diagnostic> {
    extension_error(DiagnosticCode::Deferred, "catalog change exceeds the host event budget")
}

/// Transfers only host-owned extension definitions to a detached project.
pub(super) fn copy_to_project<T: Node>(current: &Engine<T>, candidate: &mut Engine<T>) -> Result<(), String> {
    let Some(registry) = &current.extension_registry else {
        return Ok(());
    };
    for id in &registry.blueprints {
        if candidate.blueprint_decl(id).is_some() {
            return Err(format!(
                "extension catalog entry {id} conflicts with the replacement project"
            ));
        }
        if let Some(declaration) = current.blueprint_decl(id) {
            candidate.register_blueprint(declaration.clone());
        }
    }
    candidate.extension_registry = Some(registry.clone());
    Ok(())
}
