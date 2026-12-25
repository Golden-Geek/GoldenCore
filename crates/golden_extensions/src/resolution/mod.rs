use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::{
    ContentDigest, ContractAvailability, ContractDescriptor, ContractKey, ContractResult, Contribution, Diagnostic,
    DiagnosticCode, DiagnosticPhase, GrantSet, HostDescription, ImplementationKey, LocalId, Namespace, PackageArtifact,
    PackageId, PackageManifest, PackageRevision, PackageSource, Participation, PermissionNeed, QualifiedId,
    ServiceDescriptor, ServiceRequirement, VersionRange, compatibility::issue, sort_diagnostics,
};

mod graph;
mod impact;
mod policy;
mod removal;
mod solver;

pub use solver::*;

pub use impact::{ResolutionImpact, RevokedGrant};
pub use policy::{
    ChoiceRequest, ChoiceStatus, DecisionChoice, ModifierChain, ModifierScope, ModifierSelection,
    resolve_implementation,
};

/// One explicit selection from the local immutable store.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageSelection {
    pub package: PackageId,
    pub digest: ContentDigest,
}

impl From<&PackageArtifact> for PackageSelection {
    fn from(artifact: &PackageArtifact) -> Self {
        Self {
            package: artifact.manifest().id.clone(),
            digest: artifact.digest(),
        }
    }
}

/// The host supplies one session attachment ID per explicitly chosen local root.
pub struct DevelopmentAttachment<'a> {
    pub attachment: Uuid,
    pub artifact: &'a PackageArtifact,
    pub grants: &'a GrantSet,
}

/// Exact artifacts and local policy for one resolution attempt.
pub struct ResolutionInput<'a> {
    pub host: &'a HostDescription,
    pub installed: &'a [PackageArtifact],
    pub enabled: &'a [PackageSelection],
    pub grants: &'a GrantSet,
    pub development: &'a [DevelopmentAttachment<'a>],
    pub builtins: &'a [ImplementationKey],
    /// Ordered chains the caller wants validated as part of this candidate.
    pub modifiers: &'a [ModifierSelection],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PackageOrigin {
    Installed,
    Development { attachment: Uuid },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum BindingRequirement {
    Package {
        id: PackageId,
        range: VersionRange,
        source: PackageSource,
    },
    Feature {
        key: ContractKey,
        min_minor: u32,
        owner: Option<PackageId>,
    },
    Service {
        service: ServiceRequirement,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum BindingTarget {
    Package { selection: PackageSelection },
    Host { descriptor: ContentDigest },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedBinding {
    pub requirement: BindingRequirement,
    pub required: bool,
    /// A declared optional dependency with no admitted binding has no target.
    pub target: Option<BindingTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPackage {
    pub selection: PackageSelection,
    pub version: crate::PackageVersion,
    pub origin: PackageOrigin,
    pub bindings: Vec<ResolvedBinding>,
    pub grants: BTreeSet<PermissionNeed>,
    pub denied_contributions: BTreeSet<LocalId>,
}

impl ResolvedPackage {
    /// Looks up a declared feature, including an explicit absent optional target.
    pub fn feature_binding(&self, key: &ContractKey) -> Option<&ResolvedBinding> {
        self.bindings.iter().find(|binding| {
            matches!(&binding.requirement, BindingRequirement::Feature { key: declared, .. } if declared == key)
        })
    }

    /// Looks up a declared service, including an explicit absent optional target.
    pub fn service_binding(&self, key: &ContractKey) -> Option<&ResolvedBinding> {
        self.bindings.iter().find(
            |binding| matches!(&binding.requirement, BindingRequirement::Service { service } if &service.key == key),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedFeature {
    pub descriptor: ContractDescriptor,
    pub publisher: Option<PackageSelection>,
    pub builtins: BTreeSet<QualifiedId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedService {
    pub descriptor: ServiceDescriptor,
    pub publisher: PackageSelection,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedContribution {
    pub key: ImplementationKey,
    pub package: PackageSelection,
    pub declaration: Contribution,
}

/// An opaque selection for one input. Descendants belong to that selection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChildChoice {
    pub input: LocalId,
    pub handle: ContentDigest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(type = "Array<ChildChoice>", optional)]
    pub children: Vec<ChildChoice>,
}

/// A checked child option. Only the calling service receives the picker fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ChildOption {
    pub handle: ContentDigest,
    /// Opaque identity for selecting the same implementation in a later catalog.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(type = "ContentDigest", optional)]
    pub choice: Option<ContentDigest>,
    /// Opaque catalog revision for a selection being reviewed locally.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(type = "ContentDigest", optional)]
    pub catalog_revision: Option<ContentDigest>,
    pub version: crate::PackageVersion,
    pub child_inputs: Vec<LocalId>,
    #[ts(type = "unknown")]
    pub descriptor: Option<serde_json::Value>,
}

/// Public static information for one admitted package decision. A revision
/// identifies a choice for revalidation, never an authorization to invoke it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    pub child_inputs: Vec<LocalId>,
    pub contract: ContractKey,
    pub minor: u32,
    pub implementation: QualifiedId,
    pub version: crate::PackageVersion,
    #[ts(type = "unknown")]
    pub descriptor: Option<serde_json::Value>,
    pub revision: ContentDigest,
}

/// A candidate's admitted graph and policy. Creating it changes no live state.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionPlan {
    pub desired: BTreeMap<PackageId, PackageSelection>,
    pub active: BTreeMap<PackageId, ResolvedPackage>,
    pub blocked: BTreeSet<PackageId>,
    pub prepare_order: Vec<PackageId>,
    pub retire_order: Vec<PackageId>,
    pub features: Vec<ResolvedFeature>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ResolvedService>>", optional)]
    pub services: Vec<ResolvedService>,
    pub contributions: Vec<ResolvedContribution>,
    pub modifiers: Vec<ModifierChain>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ResolutionPlan {
    pub fn feature(&self, key: &ContractKey) -> Option<&ResolvedFeature> {
        self.features
            .binary_search_by(|feature| feature.descriptor.key.cmp(key))
            .ok()
            .map(|index| &self.features[index])
    }

    pub fn service(&self, key: &ContractKey) -> Option<&ResolvedService> {
        self.services
            .binary_search_by(|service| service.descriptor.key.cmp(key))
            .ok()
            .map(|index| &self.services[index])
    }
}

struct Candidate<'a> {
    artifact: &'a PackageArtifact,
    grants: &'a GrantSet,
    origin: PackageOrigin,
}

struct Candidates<'a> {
    desired: BTreeMap<PackageId, PackageSelection>,
    selected: BTreeMap<PackageId, Candidate<'a>>,
    blocked: BTreeSet<PackageId>,
    diagnostics: Vec<Diagnostic>,
}

/// Resolves exact package selections independently of enumeration order.
pub fn resolve_extensions(input: ResolutionInput<'_>) -> ContractResult<ResolutionPlan> {
    input.host.check()?;
    let Candidates {
        desired,
        selected,
        mut blocked,
        mut diagnostics,
    } = select_candidates(&input);
    let revisions: BTreeMap<_, _> = selected
        .iter()
        .map(|(id, candidate)| (id.clone(), candidate.artifact.revision()))
        .collect();
    let required = required_edges(&selected, &revisions);

    reject_conflicting_publishers(&selected, &mut blocked, &mut diagnostics);
    for (id, candidate) in &selected {
        let report = candidate
            .artifact
            .compatibility_checked_host(input.host, &revisions, candidate.grants)?;
        if !report.compatible {
            blocked.insert(id.clone());
            diagnostics.extend(
                report
                    .diagnostics
                    .into_iter()
                    .filter(|entry| entry.blocking && entry.diagnostic.code != DiagnosticCode::Cycle)
                    .map(|entry| affected_choices(entry.diagnostic, candidate.artifact.manifest())),
            );
        }
    }
    reject_required_cycles(&required, &selected, &mut blocked, &mut diagnostics);
    propagate_blocked(&required, &selected, &mut blocked, &mut diagnostics);
    let admitted = admit_optional_edges(required, &selected, &revisions, &blocked, &mut diagnostics);
    let prepare_order = graph::order(&admitted, |_| 0).expect("admitted dependencies are acyclic");
    let retire_order = prepare_order.iter().rev().cloned().collect();

    let mut features = host_features(input.host, input.builtins)?;
    let host_hashes = features
        .iter()
        .map(|(key, feature)| Ok((key.clone(), feature.descriptor.digest()?)))
        .collect::<ContractResult<BTreeMap<_, _>>>()?;
    let mut active = BTreeMap::new();
    let mut services = BTreeMap::new();
    let mut contributions = Vec::new();
    for id in &prepare_order {
        let candidate = &selected[id];
        let manifest = candidate.artifact.manifest();
        let neighbors: BTreeMap<_, _> = admitted[id]
            .iter()
            .map(|id| (id.clone(), revisions[id].clone()))
            .collect();
        let report = candidate
            .artifact
            .compatibility_checked_host(input.host, &neighbors, candidate.grants)?;
        for issue in report.diagnostics {
            if issue.blocking {
                return Err(Box::new(issue.diagnostic));
            }
            if issue.diagnostic.code != DiagnosticCode::Cycle {
                diagnostics.push(issue.diagnostic);
            }
        }
        let selection = PackageSelection::from(candidate.artifact);
        let denied_contributions: BTreeSet<_> = report.unavailable_contributions.into_iter().collect();
        for descriptor in &manifest.publishes {
            features.insert(
                descriptor.key.clone(),
                ResolvedFeature {
                    descriptor: descriptor.clone(),
                    publisher: Some(selection.clone()),
                    builtins: BTreeSet::new(),
                },
            );
        }
        for descriptor in &manifest.publishes_services {
            services.insert(
                descriptor.key.clone(),
                ResolvedService {
                    descriptor: descriptor.clone(),
                    publisher: selection.clone(),
                },
            );
        }
        contributions.extend(
            manifest
                .contributes
                .iter()
                .filter(|entry| !denied_contributions.contains(&entry.id))
                .map(|entry| ResolvedContribution {
                    key: implementation_key(manifest, entry),
                    package: selection.clone(),
                    declaration: entry.clone(),
                }),
        );
        let bindings = bind_requirements(
            manifest,
            &selection,
            &neighbors,
            &host_hashes,
            &report.missing_optional_features,
            &report.missing_optional_services,
        );
        active.insert(
            id.clone(),
            ResolvedPackage {
                selection,
                version: manifest.version.clone(),
                origin: candidate.origin.clone(),
                bindings,
                denied_contributions,
                grants: manifest
                    .permissions
                    .iter()
                    .filter(|need| {
                        need.kind != crate::PermissionKind::NativeHelper
                            || manifest.variants.iter().any(|variant| {
                                variant.id == need.scope
                                    && input
                                        .host
                                        .platform
                                        .as_ref()
                                        .is_some_and(|platform| variant.matches_native(platform))
                            })
                    })
                    .filter(|need| candidate.grants.allows(candidate.artifact, &(*need).into()))
                    .cloned()
                    .collect(),
            },
        );
    }
    contributions.sort_by(|left, right| left.key.cmp(&right.key));
    sort_diagnostics(&mut diagnostics);
    let mut plan = ResolutionPlan {
        desired,
        active,
        blocked,
        prepare_order,
        retire_order,
        features: features.into_values().collect(),
        services: services.into_values().collect(),
        contributions,
        modifiers: Vec::new(),
        diagnostics,
    };
    let mut chains = BTreeMap::new();
    for selection in input.modifiers {
        let key = (&selection.contract, selection.stage, &selection.scope);
        if chains.insert(key, selection).is_some() {
            return Err(Box::new(
                Diagnostic::new(
                    DiagnosticPhase::Resolve,
                    DiagnosticCode::Conflict,
                    format!("duplicate modifier selection for {}", selection.contract),
                )
                .at("/modifiers"),
            ));
        }
    }
    plan.modifiers = chains
        .into_values()
        .map(|selection| plan.order_modifiers(selection))
        .collect::<ContractResult<_>>()?;
    Ok(plan)
}

fn select_candidates<'a>(input: &ResolutionInput<'a>) -> Candidates<'a> {
    let mut desired = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for selection in input.enabled {
        if desired.insert(selection.package.clone(), selection.clone()).is_some() {
            blocked.insert(selection.package.clone());
        }
    }
    for id in &blocked {
        desired.remove(id);
        diagnostics.push(package_error(
            id,
            DiagnosticCode::Conflict,
            "/enabled",
            "package has multiple enabled selections",
        ));
    }

    let mut development = BTreeMap::new();
    let mut attachments = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    for entry in input.development {
        let id = &entry.artifact.manifest().id;
        if development.insert(id, entry).is_some() {
            ambiguous.insert(id.clone());
        }
        if let Some(other) = attachments.insert(entry.attachment, id) {
            ambiguous.extend([other.clone(), id.clone()]);
        }
    }
    for id in ambiguous {
        diagnostics.push(package_error(
            &id,
            DiagnosticCode::Conflict,
            "/development",
            "package has an ambiguous development attachment",
        ));
        blocked.insert(id);
    }

    let installed: BTreeMap<_, _> = input
        .installed
        .iter()
        .map(|artifact| (PackageSelection::from(artifact), artifact))
        .collect();
    let ids: BTreeSet<_> = desired.keys().chain(development.keys().copied()).cloned().collect();
    let mut selected = BTreeMap::new();
    for id in ids {
        if blocked.contains(&id) {
            continue;
        }
        if let Some(entry) = development.get(&id) {
            selected.insert(
                id,
                Candidate {
                    artifact: entry.artifact,
                    grants: entry.grants,
                    origin: PackageOrigin::Development {
                        attachment: entry.attachment,
                    },
                },
            );
        } else if let Some(artifact) = installed.get(&desired[&id]) {
            selected.insert(
                id,
                Candidate {
                    artifact,
                    grants: input.grants,
                    origin: PackageOrigin::Installed,
                },
            );
        } else {
            let mut diagnostic = package_error(
                &id,
                DiagnosticCode::Unavailable,
                "/enabled",
                "the explicitly selected archive is unavailable",
            );
            diagnostic.details.expected = Some(desired[&id].digest.to_string());
            diagnostic.details.recovery =
                Some("Restore the selected archive or explicitly select another revision.".into());
            diagnostics.push(diagnostic);
            blocked.insert(id);
        }
    }
    Candidates {
        desired,
        selected,
        blocked,
        diagnostics,
    }
}

fn required_edges(
    selected: &BTreeMap<PackageId, Candidate<'_>>,
    revisions: &BTreeMap<PackageId, PackageRevision>,
) -> graph::Graph<PackageId> {
    selected
        .iter()
        .map(|(id, candidate)| {
            let providers = candidate
                .artifact
                .manifest()
                .dependencies
                .iter()
                .filter(|need| {
                    !need.optional
                        && (&need.id == id
                            || revisions
                                .get(&need.id)
                                .is_some_and(|provider| need.range.matches(&provider.manifest().version)))
                })
                .map(|need| need.id.clone())
                .collect();
            (id.clone(), providers)
        })
        .collect()
}

fn reject_conflicting_publishers(
    selected: &BTreeMap<PackageId, Candidate<'_>>,
    blocked: &mut BTreeSet<PackageId>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut claims: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for (id, candidate) in selected {
        let manifest = candidate.artifact.manifest();
        for contract in &manifest.publishes {
            claims
                .entry(("feature", "/publishes", contract.key.id()))
                .or_default()
                .insert(id);
        }
        for service in &manifest.publishes_services {
            claims
                .entry(("service", "/publishesServices", service.key.id()))
                .or_default()
                .insert(id);
        }
    }
    for ((kind, path, contract), owners) in claims {
        if owners.len() < 2 {
            continue;
        }
        for owner in &owners {
            let manifest = selected[*owner].artifact.manifest();
            let mut diagnostic = issue(
                manifest,
                DiagnosticCode::Conflict,
                path,
                format!("multiple packages own {kind} {contract}"),
            );
            diagnostic.declaration = Some(contract.to_string());
            diagnostic.details.actual = Some(owners.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "));
            diagnostic.details.recovery = Some(format!("Enable only the intended publisher for this {kind}."));
            diagnostics.push(affected_choices(diagnostic, manifest));
            blocked.insert((*owner).clone());
        }
    }
}

fn reject_required_cycles(
    graph: &graph::Graph<PackageId>,
    selected: &BTreeMap<PackageId, Candidate<'_>>,
    blocked: &mut BTreeSet<PackageId>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for cycle in graph::cycles(graph) {
        for id in &cycle {
            let manifest = selected[id].artifact.manifest();
            let route = graph::cycle_path(graph, &cycle, id);
            let mut diagnostic = issue(
                manifest,
                DiagnosticCode::Cycle,
                "/dependencies",
                format!("required dependency cycle through {}", policy::display_path(&route)),
            );
            diagnostic.declaration = route.get(1).map(ToString::to_string);
            diagnostic.details.dependency_chain = route;
            diagnostic.details.recovery = Some("Remove a required dependency from the cycle.".into());
            diagnostics.push(affected_choices(diagnostic, manifest));
            blocked.insert(id.clone());
        }
    }
}

fn propagate_blocked(
    graph: &graph::Graph<PackageId>,
    selected: &BTreeMap<PackageId, Candidate<'_>>,
    blocked: &mut BTreeSet<PackageId>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let affected = graph::affected(graph, blocked);
    for (id, cause) in &affected {
        let Some(cause) = cause else { continue };
        let manifest = selected[id].artifact.manifest();
        let mut diagnostic = issue(
            manifest,
            DiagnosticCode::DependencyMissing,
            "/dependencies",
            format!("required dependency {cause} is blocked"),
        );
        diagnostic.declaration = Some(cause.to_string());
        let mut cursor = Some(id);
        while let Some(step) = cursor {
            diagnostic.details.dependency_chain.push(step.clone());
            cursor = affected[step].as_ref();
        }
        diagnostic.details.recovery = Some("Resolve the blocking dependency before enabling this package.".into());
        diagnostics.push(affected_choices(diagnostic, manifest));
    }
    blocked.extend(affected.into_keys());
}

fn admit_optional_edges(
    mut graph: graph::Graph<PackageId>,
    selected: &BTreeMap<PackageId, Candidate<'_>>,
    revisions: &BTreeMap<PackageId, PackageRevision>,
    blocked: &BTreeSet<PackageId>,
    diagnostics: &mut Vec<Diagnostic>,
) -> graph::Graph<PackageId> {
    graph.retain(|id, _| !blocked.contains(id));
    let mut optional = BTreeSet::new();
    for id in graph.keys() {
        for need in &selected[id].artifact.manifest().dependencies {
            if need.optional
                && graph.contains_key(&need.id)
                && (&need.id == id || need.range.matches(&revisions[&need.id].manifest().version))
            {
                optional.insert((id.clone(), need.id.clone()));
            }
        }
    }
    for (id, provider) in optional {
        if let Some(mut route) = graph::path(&graph, &provider, &id) {
            route.insert(0, id.clone());
            let manifest = selected[&id].artifact.manifest();
            let mut diagnostic = issue(
                manifest,
                DiagnosticCode::Cycle,
                "/dependencies",
                format!("omitted optional dependency {provider} because it closes a cycle"),
            );
            diagnostic.declaration = Some(provider.to_string());
            diagnostic.details.dependency_chain = route;
            diagnostics.push(diagnostic);
        } else {
            graph.get_mut(&id).expect("candidate is active").insert(provider);
        }
    }
    graph
}

fn host_features(
    host: &HostDescription,
    builtins: &[ImplementationKey],
) -> ContractResult<BTreeMap<ContractKey, ResolvedFeature>> {
    let mut features: BTreeMap<_, _> = host
        .contracts
        .iter()
        .filter(|entry| entry.availability == ContractAvailability::Available)
        .map(|entry| {
            (
                entry.descriptor.key.clone(),
                ResolvedFeature {
                    descriptor: entry.descriptor.clone(),
                    publisher: None,
                    builtins: BTreeSet::new(),
                },
            )
        })
        .collect();
    for implementation in builtins {
        let Some(feature) = features.get_mut(&implementation.contract) else {
            return Err(host_binding_error(
                implementation,
                DiagnosticCode::InvalidContract,
                "built-in names an unavailable feature",
            ));
        };
        if !feature.descriptor.owner.contains(implementation.implementation.owner()) {
            return Err(host_binding_error(
                implementation,
                DiagnosticCode::InvalidContract,
                "built-in implementation is outside the feature owner namespace",
            ));
        }
        if !feature.builtins.insert(implementation.implementation.clone()) {
            return Err(host_binding_error(
                implementation,
                DiagnosticCode::Conflict,
                "duplicate built-in implementation",
            ));
        }
    }
    Ok(features)
}

fn bind_requirements(
    manifest: &PackageManifest,
    own_selection: &PackageSelection,
    neighbors: &BTreeMap<PackageId, PackageRevision>,
    host_hashes: &BTreeMap<ContractKey, ContentDigest>,
    missing_optional: &[ContractKey],
    missing_services: &[ContractKey],
) -> Vec<ResolvedBinding> {
    let mut packages: Vec<_> = manifest
        .dependencies
        .iter()
        .map(|need| ResolvedBinding {
            requirement: BindingRequirement::Package {
                id: need.id.clone(),
                range: need.range.clone(),
                source: need.source.clone(),
            },
            required: !need.optional,
            target: neighbors
                .get(&need.id)
                .map(|revision| package_binding(&need.id, revision)),
        })
        .collect();
    packages.sort_by(|a, b| package_requirement(a).cmp(package_requirement(b)));
    let mut features = BTreeMap::new();
    for (required, requirements) in [(true, &manifest.requires), (false, &manifest.optional)] {
        for need in requirements {
            let key = need.key();
            let target = if !required && missing_optional.binary_search(&key).is_ok() {
                None
            } else if let Some(owner) = &need.owner {
                neighbors.get(owner).map(|revision| package_binding(owner, revision))
            } else {
                host_hashes
                    .get(&key)
                    .map(|digest| BindingTarget::Host { descriptor: *digest })
            };
            features.insert(
                key.clone(),
                ResolvedBinding {
                    requirement: BindingRequirement::Feature {
                        key,
                        min_minor: need.min_minor,
                        owner: need.owner.clone(),
                    },
                    required,
                    target,
                },
            );
        }
    }
    packages.extend(features.into_values());
    let services: BTreeMap<_, _> = manifest
        .uses_services
        .iter()
        .map(|need| {
            let target = if missing_services.binary_search(&need.key).is_ok() {
                None
            } else if need.owner == manifest.id {
                Some(BindingTarget::Package {
                    selection: own_selection.clone(),
                })
            } else {
                neighbors
                    .get(&need.owner)
                    .map(|revision| package_binding(&need.owner, revision))
            };
            (
                &need.key,
                ResolvedBinding {
                    requirement: BindingRequirement::Service { service: need.clone() },
                    required: !need.optional,
                    target,
                },
            )
        })
        .collect();
    packages.extend(services.into_values());
    packages
}

fn package_requirement(binding: &ResolvedBinding) -> &PackageId {
    let BindingRequirement::Package { id, .. } = &binding.requirement else {
        unreachable!("sorted only package requirements")
    };
    id
}

fn package_binding(id: &PackageId, revision: &PackageRevision) -> BindingTarget {
    BindingTarget::Package {
        selection: PackageSelection {
            package: id.clone(),
            digest: revision.digest(),
        },
    }
}

fn implementation_key(manifest: &PackageManifest, entry: &Contribution) -> ImplementationKey {
    ImplementationKey {
        contract: entry.key(),
        implementation: QualifiedId::new(Namespace::from(manifest.id.clone()), entry.id.clone()),
    }
}

fn affected_choices(mut diagnostic: Diagnostic, manifest: &PackageManifest) -> Diagnostic {
    diagnostic.details.affected_choices.extend(
        manifest
            .contributes
            .iter()
            .filter(|entry| matches!(entry.kind, Participation::Provide | Participation::Replace))
            .map(|entry| implementation_key(manifest, entry)),
    );
    diagnostic
}

fn host_binding_error(implementation: &ImplementationKey, code: DiagnosticCode, message: &str) -> Box<Diagnostic> {
    let mut diagnostic = Diagnostic::new(DiagnosticPhase::Resolve, code, message).at("/builtins");
    diagnostic.declaration = Some(implementation.contract.to_string());
    diagnostic.details.affected_choices.push(implementation.clone());
    Box::new(diagnostic)
}

fn package_error(id: &PackageId, code: DiagnosticCode, path: &str, message: &str) -> Diagnostic {
    let mut diagnostic = Diagnostic::new(DiagnosticPhase::Resolve, code, message).at(path);
    diagnostic.package = Some(id.clone());
    diagnostic
}
