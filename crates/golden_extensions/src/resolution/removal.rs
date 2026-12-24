use super::graph::{self, Graph};
use crate::{
    ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, InstallationSnapshot, PackageId, RemovalEntry,
    RemovalImpact,
};
use std::collections::{BTreeMap, BTreeSet};

impl InstallationSnapshot {
    /// Use the saved graph even for disabled roots. Older, unclassified
    /// installations are treated as direct and never selected for cleanup.
    pub fn review_removal(
        &self,
        package: &PackageId,
        disable_only: bool,
        cascade: bool,
        remove_orphans: bool,
        project: &BTreeSet<PackageId>,
    ) -> ContractResult<RemovalImpact> {
        let profile = self.profile();
        let lock = &profile.installation_lock.packages;
        let error = |message: &str| {
            let mut issue = Diagnostic::new(DiagnosticPhase::Resolve, DiagnosticCode::Conflict, message);
            issue.package = Some(package.clone());
            Box::new(issue)
        };
        if !profile.installed.contains_key(package) && !lock.contains_key(package) {
            return Err(error("The selected package is no longer installed."));
        }
        if disable_only && (remove_orphans || !profile.enabled.contains_key(package)) {
            return Err(error("Choose an enabled package to disable without deleting archives."));
        }
        let mut edges: Graph<PackageId> = BTreeMap::new();
        let mut required: Graph<PackageId> = BTreeMap::new();
        let mut versions = BTreeMap::new();
        let mut retained = project.clone();
        let installed: BTreeSet<_> = profile.installed.keys().chain(lock.keys()).cloned().collect();
        let mut readable = BTreeMap::new();
        for artifact in self.artifacts() {
            let manifest = artifact.manifest();
            let id = &manifest.id;
            let selected = profile
                .enabled
                .get(id)
                .copied()
                .or_else(|| lock.get(id).map(|p| p.digest));
            if selected.is_none_or(|digest| digest == artifact.digest()) {
                readable.entry(id).or_insert_with(Vec::new).push(manifest);
            }
        }
        for id in &installed {
            let mut all = BTreeSet::new();
            let mut hard = BTreeSet::new();
            let mut add = |dependency: &crate::PackageDependency| {
                if installed.contains(&dependency.id) {
                    all.insert(dependency.id.clone());
                    if !dependency.optional {
                        hard.insert(dependency.id.clone());
                    }
                }
            };
            if let Some(record) = lock.get(id) {
                versions.insert(id, record.version.clone());
                if record.root.is_some() || record.pinned {
                    retained.insert(id.clone());
                }
                record.dependencies.iter().for_each(&mut add);
            } else {
                retained.insert(id.clone());
            }
            // Also cover enabled selections made outside the graph installer.
            if let Some(manifests) = readable.get(id) {
                for manifest in manifests {
                    versions.insert(id, manifest.version.clone());
                    manifest.dependencies.iter().filter(|d| !d.optional).for_each(&mut add);
                }
            }
            edges.insert(id.clone(), all);
            required.insert(id.clone(), hard);
        }

        let parents = graph::reverse(&required);
        let mut affected: BTreeSet<_> = graph::affected(&required, &[package.clone()].into())
            .into_keys()
            .collect();
        if disable_only {
            affected.retain(|id| profile.enabled.contains_key(id));
        }
        let mut changes = affected.clone();
        if !disable_only {
            // Limit cleanup to newly detached descendants. Even an unrelated
            // pre-existing orphan can still be a consumer of a shared dependency.
            let consumers = graph::reverse(&edges);
            let subtree = graph::affected(&consumers, &affected);
            retained.extend(installed.iter().filter(|id| !subtree.contains_key(*id)).cloned());
            retained.retain(|id| !affected.contains(id));
            let mut remaining = edges.clone();
            remaining.retain(|id, _| !affected.contains(id));
            for deps in remaining.values_mut() {
                deps.retain(|id| !affected.contains(id));
            }
            let needed = graph::affected(&graph::reverse(&remaining), &retained);
            changes.extend(subtree.into_keys().filter(|id| !needed.contains_key(id)));
        }
        let subgraph = |mut graph: Graph<PackageId>| {
            graph.retain(|id, _| changes.contains(id));
            for deps in graph.values_mut() {
                deps.retain(|id| changes.contains(id));
            }
            graph
        };
        let order = graph::order(&subgraph(edges), |_| 0)
            .or_else(|| graph::order(&subgraph(required), |_| 0))
            .ok_or_else(|| error("Cannot order a cascade with cyclic required dependencies."))?;
        let entries = order
            .into_iter()
            .rev()
            .map(|id| {
                let record = lock.get(&id);
                RemovalEntry {
                    version: versions.get(&id).cloned(),
                    enabled: profile.enabled.contains_key(&id),
                    required_by: parents[&id].clone(),
                    direct: record.is_none_or(|p| p.root.is_some()),
                    pinned: record.is_some_and(|p| p.pinned),
                    project: project.contains(&id),
                    orphan: !affected.contains(&id),
                    package: id,
                }
            })
            .collect();
        Ok(RemovalImpact {
            package: package.clone(),
            disable_only,
            cascade,
            remove_orphans,
            entries,
        })
    }
}
