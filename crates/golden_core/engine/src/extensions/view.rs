use super::*;

pub(crate) type PublishedViews = BTreeMap<QualifiedId, PreparedView>;

#[derive(Clone)]
pub(crate) struct PreparedView {
    pub(crate) package: PackageId,
    pub(crate) declaration: Arc<ExtensionViewDeclaration>,
    pub(crate) source: Arc<str>,
    pub(crate) source_map: Option<Arc<[u8]>>,
    icon: Option<Arc<str>>,
}

pub(crate) fn prepare_views(plan: &ResolutionPlan, artifacts: &[PackageArtifact]) -> ContractResult<PublishedViews> {
    let mut views = BTreeMap::new();
    for artifact in artifacts {
        let manifest = artifact.manifest();
        let package = &manifest.id;
        if !plan
            .active
            .get(package)
            .is_some_and(|active| active.selection.digest == artifact.digest())
        {
            continue;
        }
        let mut source_maps = BTreeMap::new();
        let icon = if manifest.views.is_empty() {
            None
        } else {
            artifact.presentation_icon_url().map(Arc::from)
        };
        for declaration in &manifest.views {
            if views.len() >= MAX_REGISTRATIONS {
                let mut diagnostic = Diagnostic::new(
                    DiagnosticPhase::Prepare,
                    DiagnosticCode::Deferred,
                    "the host view catalog is full",
                );
                diagnostic.package = Some(package.clone());
                return Err(Box::new(diagnostic));
            }
            let id = QualifiedId::new(package.clone().into(), declaration.id.clone());
            let source = artifact
                .file(declaration.module.as_str())
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .expect("checked archive has the declared UTF-8 module");
            let source_map = source_maps
                .entry(&declaration.module)
                .or_insert_with(|| artifact.bundle_source_map(&declaration.module).map(Arc::from))
                .clone();
            views.insert(
                id,
                PreparedView {
                    package: package.clone(),
                    declaration: Arc::new(declaration.clone()),
                    source: Arc::from(source),
                    source_map,
                    icon: icon.clone(),
                },
            );
        }
    }
    Ok(views)
}

impl RegistrySnapshot {
    /// Current view catalog, excluding editors whose projection grant is unavailable.
    pub fn extension_views(&self) -> impl Iterator<Item = ExtensionViewDescriptor> + '_ {
        self.published.views.keys().filter_map(|id| {
            let (view, lease) = self.extension_view(id)?;
            Some(ExtensionViewDescriptor {
                id: id.clone(),
                label: view.declaration.label.clone(),
                category: view.declaration.category.clone(),
                host_panel: view.declaration.host_panel.clone(),
                icon: view.icon.as_deref().map(str::to_owned),
                target: view.declaration.target.clone(),
                generation: lease.identity().generation,
                fields: view.declaration.fields.clone(),
                surface: view.declaration.surface,
                editable_tools: if self.viewport_write_granted(view) {
                    view.declaration.edits.iter().map(|edit| edit.tool.clone()).collect()
                } else {
                    Vec::new()
                },
                actions: view
                    .declaration
                    .actions
                    .iter()
                    .filter(|action| {
                        if matches!(action, ExtensionViewportAction::Pointer { .. }) {
                            self.viewport_permission(view, PermissionKind::Command)
                        } else {
                            self.viewport_write_granted(view)
                        }
                    })
                    .cloned()
                    .collect(),
            })
        })
    }

    pub(crate) fn extension_view(&self, id: &QualifiedId) -> Option<(&PreparedView, &ExtensionLease)> {
        let view = self.published.views.get(id)?;
        let lease = self.leases.get(&view.package).filter(|lease| lease.is_live())?;
        let active = self.plan()?.active.get(&view.package)?;
        (view.declaration.fields.is_empty()
            || active
                .grants
                .iter()
                .any(|grant| grant.kind == PermissionKind::ProjectRead && grant.scope == view.declaration.id))
        .then_some((view, lease))
    }

    pub(crate) fn viewport_edit(&self, id: &QualifiedId, tool: &LocalId) -> Option<&ExtensionViewportEdit> {
        let (view, _) = self.extension_view(id)?;
        if !self.viewport_write_granted(view) {
            return None;
        }
        view.declaration.edits.iter().find(|edit| &edit.tool == tool)
    }

    pub(crate) fn viewport_write_granted(&self, view: &PreparedView) -> bool {
        self.viewport_permission(view, PermissionKind::Command)
            && self.viewport_permission(view, PermissionKind::ProjectWrite)
    }

    pub(crate) fn viewport_permission(&self, view: &PreparedView, kind: PermissionKind) -> bool {
        self.plan()
            .and_then(|plan| plan.active.get(&view.package))
            .is_some_and(|active| {
                active
                    .grants
                    .iter()
                    .any(|grant| grant.kind == kind && grant.scope == view.declaration.id)
            })
    }
}
