use super::*;

pub(super) struct Constraints {
    pub incoming: BTreeMap<PackageId, Vec<InstallRequirement>>,
    pub sources: BTreeMap<PackageId, Option<PackageProvenance>>,
    paths: BTreeMap<PackageId, Vec<PackageId>>,
}

impl Constraints {
    pub fn collect(problem: &Problem<'_>, selected: &Selected, catalog: &impl InstallCatalog) -> ContractResult<Self> {
        let limits = problem.input.limits;
        let mut paths: BTreeMap<_, _> = problem.roots.iter().map(|id| (id.clone(), vec![id.clone()])).collect();
        let mut queue: VecDeque<_> = problem.roots.iter().cloned().collect();
        let mut graph = graph::Graph::new();
        let mut incoming = BTreeMap::<_, Vec<_>>::new();
        if paths.len() > limits.packages {
            return Err(bound("package count", limits.packages));
        }
        while let Some(id) = queue.pop_front() {
            let neighbors = graph.entry(id.clone()).or_default();
            let Some(chosen) = selected.get(&id) else { continue };
            for edge in problem.edges(chosen) {
                neighbors.insert(edge.id.clone());
                let mut path = paths[&id].clone();
                path.push(edge.id.clone());
                if !paths.contains_key(&edge.id) {
                    if paths.len() >= limits.packages {
                        return Err(bound("package count", limits.packages));
                    }
                    paths.insert(edge.id.clone(), path.clone());
                    queue.push_back(edge.id.clone());
                }
                incoming.entry(edge.id.clone()).or_default().push(InstallRequirement {
                    path,
                    dependency: edge.clone(),
                });
            }
        }
        // Depth is the longest required chain, even for a shared node first
        // reached via a shorter route or already enabled in the profile.
        let Some(order) = graph::order(&graph, |_| 0) else {
            let cycles = graph::cycles(&graph);
            let start = cycles[0].first().unwrap();
            let path = graph::cycle_path(&graph, &cycles[0], start);
            let mut issue = error(
                DiagnosticCode::Cycle,
                format!("Required dependency cycle through {}", path_text(&path)),
            );
            issue.package = Some(start.clone());
            issue.details.dependency_chain = path;
            return Err(issue);
        };
        let mut depth = BTreeMap::new();
        for id in order {
            let n = 1 + graph[&id].iter().map(|child| depth[child]).max().unwrap_or(0);
            if n > limits.depth {
                return Err(bound("dependency depth", limits.depth));
            }
            depth.insert(id, n);
        }
        let mut result = Self {
            incoming,
            sources: BTreeMap::new(),
            paths,
        };
        for id in graph.keys() {
            let source = result.source(problem, id, catalog)?;
            if let Some(choice) = selected.get(id) {
                let manifest = choice.artifact.manifest();
                if !result.accepts(problem, id, &manifest.version) {
                    return Err(result.conflict(
                        problem,
                        id,
                        &format!("{} cannot satisfy every range", manifest.version),
                    ));
                }
                if source
                    .as_ref()
                    .is_some_and(|origin| origin.repository() != choice.source.repository())
                {
                    return Err(result.conflict(problem, id, "incompatible selected source"));
                }
            }
            result.sources.insert(id.clone(), source);
        }
        Ok(result)
    }

    pub fn next(&self, problem: &Problem<'_>, selected: &Selected) -> Option<PackageId> {
        self.paths
            .keys()
            .filter(|id| !selected.contains_key(*id))
            .min_by_key(|id| {
                let transitive = problem
                    .input
                    .profile
                    .installation_lock
                    .packages
                    .get(*id)
                    .is_some_and(|p| p.root.is_none());
                (
                    *id != &problem.target,
                    self.sources[*id].is_none(),
                    self.paths[*id].len(),
                    transitive,
                    *id,
                )
            })
            .cloned()
    }

    pub fn accepts(&self, problem: &Problem<'_>, id: &PackageId, version: &PackageVersion) -> bool {
        problem
            .input
            .profile
            .installation_lock
            .packages
            .get(id)
            .and_then(|p| p.root.as_ref())
            .is_none_or(|range| range.matches(version))
            && self
                .incoming
                .get(id)
                .into_iter()
                .flatten()
                .all(|edge| edge.dependency.range.matches(version))
    }

    pub fn conflict(&self, problem: &Problem<'_>, id: &PackageId, reason: &str) -> Box<Diagnostic> {
        let mut requirements = Vec::new();
        if let Some(range) = problem
            .input
            .profile
            .installation_lock
            .packages
            .get(id)
            .and_then(|p| p.root.as_ref())
        {
            requirements.push(format!("{id} (root {range})"));
        }
        for edge in self.incoming.get(id).into_iter().flatten() {
            let source = match &edge.dependency.source {
                PackageSource::Git { url } => format!(" from {url}"),
                PackageSource::Official {} => String::new(),
            };
            requirements.push(format!("{} ({}{source})", path_text(&edge.path), edge.dependency.range));
        }
        let mut message = format!("Cannot select {id}. {reason}.");
        if !requirements.is_empty() {
            message.push_str(&format!(" Required by {}.", requirements.join(" and ")));
        }
        let mut issue = error(DiagnosticCode::Conflict, message);
        issue.package = Some(id.clone());
        issue.details.dependency_chain = self.paths[id].clone();
        issue.details.expected = Some(requirements.join(" and "));
        issue
    }

    fn source(
        &self,
        problem: &Problem<'_>,
        id: &PackageId,
        catalog: &impl InstallCatalog,
    ) -> ContractResult<Option<PackageProvenance>> {
        let profile = problem.input.profile;
        let lock = &profile.installation_lock;
        let previous = lock.packages.get(id).map(|p| &p.provenance);
        let official = catalog.official(id);
        let mut repositories = BTreeSet::new();
        if let Some(url) = catalog.supplied_source(id) {
            repositories.insert(url.clone());
        }
        if let Some(url) = profile.repositories.get(id) {
            repositories.insert(
                url.parse::<GitRepository>()
                    .map_err(|_| self.conflict(problem, id, "invalid stored Git repository"))?,
            );
        }
        if let Some(pin) = lock.source_pins.get(id) {
            repositories.insert(pin.clone());
        }
        for origin in previous.into_iter().chain(official) {
            if let Some(url) = origin.repository() {
                repositories.insert(url.clone());
            }
        }
        for edge in self.incoming.get(id).into_iter().flatten() {
            if let PackageSource::Git { url } = &edge.dependency.source {
                repositories.insert(url.clone());
            }
        }
        let target = (id == &problem.target).then_some(problem.input.target);
        if let Some(InstallTarget::Git { url, .. }) = target {
            repositories.insert(url.clone());
        }
        if repositories.len() > 1 {
            let urls = repositories
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" and ");
            return Err(self.conflict(problem, id, &format!("conflicting repositories {urls}")));
        }
        if let (
            Some(PackageProvenance::Official { publisher: old, .. }),
            Some(PackageProvenance::Official { publisher: new, .. }),
        ) = (previous, official)
            && old != new
        {
            return Err(self.conflict(problem, id, &format!("publisher changed from {old} to {new}")));
        }
        if matches!(target, Some(InstallTarget::LocalFile {})) {
            let file = problem.input.local.expect("checked local root");
            if let Some(origin) = official
                && catalog.attests(file)
            {
                return Ok(Some(origin.clone()));
            }
            if let Some(known) = lock.packages.get(id)
                && known.digest == file.digest()
                && known.provenance.repository() == repositories.first()
            {
                return Ok(Some(known.provenance.clone()));
            }
        }
        if matches!(target, Some(InstallTarget::LocalFile {}))
            || matches!(previous, Some(PackageProvenance::LocalFile {}))
        {
            if !repositories.is_empty() || matches!(target, Some(InstallTarget::Official { .. })) {
                return Err(self.conflict(
                    problem,
                    id,
                    "switching between a local file and a repository requires explicit source review",
                ));
            }
            return Ok(Some(PackageProvenance::LocalFile {}));
        }
        if let Some(official) = official {
            return Ok(Some(official.clone()));
        }
        if matches!(target, Some(InstallTarget::Official { .. }))
            && !matches!(previous, Some(PackageProvenance::Official { .. }))
        {
            return Err(missing(id, "no verified official registration"));
        }
        if let Some(previous) = previous {
            return Ok(Some(previous.clone()));
        }
        if let Some(url) = repositories.pop_first() {
            return Ok(Some(PackageProvenance::Git { url }));
        }
        // A pre-lock profile has no provenance beyond its repository map.
        // An installed local revision stays local and is never relabeled as signed.
        Ok(profile
            .installed
            .contains_key(id)
            .then_some(PackageProvenance::LocalFile {}))
    }
}
