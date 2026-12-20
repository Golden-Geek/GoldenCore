use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use ts_rs::TS;

use crate::{ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, GrantSet, PackageId, PermissionScope};

use super::{BindingTarget, DevelopmentAttachment, PackageOrigin, ResolutionPlan, graph};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionImpact {
    /// Dependencies precede consumers whose live bindings will change.
    pub prepare: Vec<PackageId>,
    /// Consumers precede dependencies when their previous generations retire.
    pub retire: Vec<PackageId>,
    pub deactivate: Vec<PackageId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RevokedGrant {
    pub package: PackageId,
    pub permission: PermissionScope,
    pub required: bool,
}

impl ResolutionPlan {
    /// Validates an enable or update before replacing a live plan. Startup and
    /// explicit disable operations use their own isolation and closure policy.
    pub fn check_update_from(&self, previous: &Self, changing: &BTreeSet<PackageId>) -> ContractResult<()> {
        let Some(unavailable) = changing
            .iter()
            .chain(previous.active.keys())
            .find(|id| !self.active.contains_key(*id))
        else {
            return Ok(());
        };
        let mut diagnostic = Diagnostic::new(
            DiagnosticPhase::Resolve,
            DiagnosticCode::Rejected,
            format!("candidate would leave {unavailable} unavailable"),
        )
        .at("/active");
        diagnostic.package = Some(unavailable.clone());
        if let Some(cause) = self
            .diagnostics
            .iter()
            .find(|entry| entry.package.as_ref() == Some(unavailable))
        {
            diagnostic.declaration = cause.declaration.clone();
            diagnostic.details = cause.details.clone();
        }
        Err(Box::new(diagnostic))
    }

    /// Compares the candidate with the live plan. Changes propagate only through
    /// bindings that existed in at least one of the two snapshots.
    pub fn impact_from(&self, previous: &Self) -> ResolutionImpact {
        let changed: BTreeSet<_> = self
            .active
            .keys()
            .chain(previous.active.keys())
            .filter(|id| self.active.get(*id) != previous.active.get(*id))
            .cloned()
            .collect();
        let current = graph::affected(&self.dependency_graph(false), &changed);
        let prior = graph::affected(&previous.dependency_graph(false), &changed);
        let affected: BTreeSet<_> = current.into_keys().chain(prior.into_keys()).collect();
        ResolutionImpact {
            prepare: self
                .prepare_order
                .iter()
                .filter(|id| affected.contains(*id))
                .cloned()
                .collect(),
            retire: previous
                .retire_order
                .iter()
                .filter(|id| affected.contains(*id))
                .cloned()
                .collect(),
            deactivate: previous
                .retire_order
                .iter()
                .filter(|id| !self.active.contains_key(*id))
                .cloned()
                .collect(),
        }
    }

    /// Orders an explicit disable and the live required dependents it will stop.
    /// Desired selections remain available for the next resolution attempt.
    pub fn required_disable(&self, requested: &BTreeSet<PackageId>) -> Vec<PackageId> {
        let affected = graph::affected(&self.dependency_graph(true), requested);
        self.retire_order
            .iter()
            .filter(|id| affected.contains_key(*id))
            .cloned()
            .collect()
    }

    /// Finds scopes to revoke on this live snapshot even when a candidate fails.
    pub fn revoked_grants(&self, grants: &GrantSet, development: &[DevelopmentAttachment<'_>]) -> Vec<RevokedGrant> {
        let mut revoked = Vec::new();
        for (id, package) in &self.active {
            let digest = package.selection.digest;
            let approvals = match package.origin {
                PackageOrigin::Installed => Some(grants),
                PackageOrigin::Development { attachment } => {
                    let mut matching = development
                        .iter()
                        .filter(|root| root.attachment == attachment || &root.artifact.manifest().id == id);
                    matching
                        .next()
                        .filter(|root| {
                            matching.next().is_none()
                                && root.attachment == attachment
                                && &root.artifact.manifest().id == id
                        })
                        .map(|root| root.grants)
                }
            };
            for need in &package.grants {
                let permission = PermissionScope::from(need);
                if !approvals.is_some_and(|grants| grants.allows_revision(id, digest, &permission)) {
                    revoked.push(RevokedGrant {
                        package: id.clone(),
                        permission,
                        required: need.required,
                    });
                }
            }
        }
        revoked
    }

    /// Removes the revoked generations and the consumers bound to them. A later
    /// resolution attempt can prepare optional consumers with their reduced bindings.
    pub fn quarantine(&self, revoked: &BTreeSet<PackageId>) -> Self {
        self.withdraw(revoked, None)
    }

    /// Withdraw a failed owner and required consumers while keeping optional
    /// consumers on their original generations with unavailable bindings.
    pub fn quarantine_fault(&self, owner: &PackageId, fault: Diagnostic) -> Self {
        self.withdraw(&[owner.clone()].into(), Some(fault))
    }

    fn withdraw(&self, roots: &BTreeSet<PackageId>, fault: Option<Diagnostic>) -> Self {
        let affected = graph::affected(&self.dependency_graph(fault.is_some()), roots);
        let mut plan = self.clone();
        plan.active.retain(|id, _| !affected.contains_key(id));
        for package in plan.active.values_mut() {
            for binding in &mut package.bindings {
                if matches!(&binding.target, Some(BindingTarget::Package { selection }) if affected.contains_key(&selection.package))
                {
                    binding.target = None;
                }
            }
        }
        plan.blocked.extend(affected.keys().cloned());
        plan.prepare_order.retain(|id| !affected.contains_key(id));
        plan.retire_order.retain(|id| !affected.contains_key(id));
        plan.features.retain(|feature| {
            feature
                .publisher
                .as_ref()
                .is_none_or(|publisher| !affected.contains_key(&publisher.package))
        });
        plan.services
            .retain(|service| !affected.contains_key(&service.publisher.package));
        let features: BTreeSet<_> = plan.features.iter().map(|feature| &feature.descriptor.key).collect();
        plan.contributions.retain(|entry| {
            !affected.contains_key(&entry.package.package)
                && features.contains(&entry.key.contract)
                && entry
                    .declaration
                    .gated_by
                    .as_ref()
                    .is_none_or(|gate| features.contains(&gate.key()))
        });
        let keys: BTreeSet<_> = plan
            .contributions
            .iter()
            .map(|entry| (&entry.key.contract, &entry.key.implementation))
            .collect();
        plan.modifiers
            .retain(|chain| chain.ordered.iter().all(|id| keys.contains(&(&chain.contract, id))));
        for (id, dependency) in &affected {
            let mut reason = if let Some(dependency) = dependency {
                let mut reason = Diagnostic::new(
                    DiagnosticPhase::Retire,
                    DiagnosticCode::DependencyMissing,
                    if fault.is_some() {
                        "a required dependency stopped after a runtime fault"
                    } else {
                        "a bound dependency has lost an approval"
                    },
                );
                reason.details.dependency_chain.extend([id.clone(), dependency.clone()]);
                reason
            } else if let Some(issue) = &fault {
                issue.clone()
            } else {
                Diagnostic::new(
                    DiagnosticPhase::Retire,
                    DiagnosticCode::PermissionDenied,
                    "a local approval was revoked",
                )
            };
            reason.package = Some(id.clone());
            plan.diagnostics.push(reason);
        }
        crate::sort_diagnostics(&mut plan.diagnostics);
        plan
    }

    fn dependency_graph(&self, required_only: bool) -> graph::Graph<PackageId> {
        self.active
            .iter()
            .map(|(id, package)| {
                let dependencies = package
                    .bindings
                    .iter()
                    .filter(|binding| !required_only || binding.required)
                    .filter_map(|binding| match &binding.target {
                        Some(BindingTarget::Package { selection }) if selection.package != *id => {
                            Some(selection.package.clone())
                        }
                        _ => None,
                    })
                    .collect();
                (id.clone(), dependencies)
            })
            .collect::<BTreeMap<_, _>>()
    }
}
