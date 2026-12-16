use std::{any::Any, collections::BTreeMap, sync::Arc};

use super::{
    ChoiceRequest, ContractEntry, ContractKey, ContractResult, DecisionChoice, DevelopmentAttachment, DiagnosticCode,
    DiagnosticPhase, ExtensionLease, GrantSet, ImplementationKey, PackageArtifact, PackageOrigin, PackageSelection,
    QualifiedId, RegistrySnapshot, ResolutionPlan, ResolvedContribution, diagnostic,
};

pub(super) type Value = dyn Any + Send + Sync;

pub(super) type Prepare = Box<dyn Fn(ContributionInput<'_>) -> ContractResult<Arc<Value>> + Send + Sync>;
pub(crate) type PreparedModules = BTreeMap<ImplementationKey, Prepared>;

/// Immutable data available to a module on the private preparation path.
pub struct ContributionInput<'a> {
    /// Binding admitted by compatibility, dependency resolution and local approvals.
    pub binding: &'a ResolvedContribution,
    /// Exact selected archive, for typed data and content-addressed asset access.
    pub artifact: &'a PackageArtifact,
    /// Approval set for the selected installed or development origin.
    pub grants: &'a GrantSet,
}

#[derive(Clone)]
pub(crate) struct Prepared {
    pub(super) selection: PackageSelection,
    value: Arc<Value>,
}

/// One typed module contribution from a published registry generation.
pub struct PreparedContribution<T> {
    lease: ExtensionLease,
    value: Arc<T>,
}

/// One selected prepared value, with its exact choice and any package authority.
pub struct PreparedDecision<T> {
    /// Effective implementation, including default and fallback status.
    pub choice: DecisionChoice,
    value: Arc<T>,
    lease: Option<ExtensionLease>,
}

impl<T> PreparedDecision<T> {
    /// Generation to fence if the selected implementation came from a package.
    pub fn lease(&self) -> Option<&ExtensionLease> {
        self.lease.as_ref()
    }

    /// Borrows the typed decision when its owner can still admit work.
    pub fn value(&self) -> ContractResult<&T> {
        if let Some(lease) = &self.lease {
            lease.check()?;
        }
        Ok(&self.value)
    }

    /// Checks the generation and borrows the value without allocating a diagnostic.
    pub fn live_value(&self) -> Option<&T> {
        self.lease
            .as_ref()
            .is_none_or(ExtensionLease::is_live)
            .then_some(&self.value)
    }
}

impl<T> PreparedContribution<T> {
    /// Liveness and identity of the package generation that prepared this value.
    pub fn lease(&self) -> &ExtensionLease {
        &self.lease
    }

    /// Borrows the immutable prepared data when its owner can still admit work.
    pub fn value(&self) -> ContractResult<&T> {
        self.lease.check()?;
        Ok(&self.value)
    }
}

impl ContractEntry {
    pub(super) fn is_prepared_decision(&self) -> bool {
        self.module_prepare.is_some() && !self.implementations.is_empty()
    }
}

impl RegistrySnapshot {
    pub(super) fn live_prepared_binding(&self, contract: &ContractKey, implementation: &QualifiedId) -> bool {
        self.published
            .modules
            .get(&ImplementationKey {
                contract: contract.clone(),
                implementation: implementation.clone(),
            })
            .and_then(|prepared| self.leases.get(&prepared.selection.package))
            .is_some_and(ExtensionLease::is_live)
    }

    /// Resolves one module's ready decision with the ordinary built-in fallback policy.
    /// This lookup belongs on the control path before publishing work to the module.
    pub fn select_prepared_decision<T: Send + Sync + 'static>(
        &self,
        key: &ContractKey,
        request: ChoiceRequest<'_>,
    ) -> ContractResult<PreparedDecision<T>> {
        let missing = || {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                key,
                "prepared module decision is unavailable",
            )
        };
        let entry = self
            .contracts
            .get(key)
            .filter(|entry| entry.is_prepared_decision())
            .ok_or_else(missing)?;
        let choice = self.choose(entry, request);
        let effective = choice.effective.as_ref().ok_or_else(missing)?;
        let (value, lease) = if let Some(builtin) = entry.implementations.get(effective) {
            let value = builtin
                .downcast_ref::<Arc<Value>>()
                .and_then(|value| value.clone().downcast::<T>().ok())
                .ok_or_else(|| {
                    diagnostic(
                        DiagnosticPhase::Invoke,
                        DiagnosticCode::InvalidContract,
                        key,
                        "prepared built-in type differs from its module registration",
                    )
                })?;
            (value, None)
        } else {
            let prepared = self.prepared_contribution(&ImplementationKey {
                contract: key.clone(),
                implementation: effective.clone(),
            })?;
            (prepared.value, Some(prepared.lease))
        };
        Ok(PreparedDecision { choice, value, lease })
    }

    /// Resolves an exact selected module implementation and its generation lease.
    pub fn prepared_contribution<T: Send + Sync + 'static>(
        &self,
        key: &ImplementationKey,
    ) -> ContractResult<PreparedContribution<T>> {
        let missing = || {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::Unavailable,
                &key.contract,
                format!("prepared contribution {} is unavailable", key.implementation),
            )
        };
        let entry = self.published.modules.get(key).ok_or_else(missing)?;
        let lease = self.lease(&entry.selection.package).ok_or_else(missing)?;
        lease.check()?;
        let value = entry.value.clone().downcast::<T>().map_err(|_| {
            diagnostic(
                DiagnosticPhase::Invoke,
                DiagnosticCode::InvalidContract,
                &key.contract,
                "prepared contribution type differs from its module registration",
            )
        })?;
        Ok(PreparedContribution { lease, value })
    }

    pub(crate) fn prepares_module(&self, binding: &ResolvedContribution) -> bool {
        self.module_preparation(binding).is_some()
    }

    fn module_preparation(&self, binding: &ResolvedContribution) -> Option<&Prepare> {
        let entry = self.contracts.get(&binding.key.contract)?;
        let class = binding.declaration.execution_class()?;
        if !entry.advertised.descriptor.classes.contains(&class) {
            return None;
        }
        entry.module_prepare.as_ref()
    }
}

pub(crate) fn prepare_module_contributions(
    base: &RegistrySnapshot,
    plan: &ResolutionPlan,
    artifacts: &[PackageArtifact],
    installed_grants: &GrantSet,
    development: &[DevelopmentAttachment<'_>],
    changed: &std::collections::BTreeSet<super::PackageId>,
) -> ContractResult<PreparedModules> {
    let mut prepared = BTreeMap::new();
    for binding in &plan.contributions {
        let Some(prepare) = base.module_preparation(binding) else {
            continue;
        };
        if !changed.contains(&binding.package.package)
            && let Some(previous) = base.published.modules.get(&binding.key)
            && previous.selection == binding.package
        {
            prepared.insert(binding.key.clone(), previous.clone());
            continue;
        }
        let missing = || {
            diagnostic(
                DiagnosticPhase::Prepare,
                DiagnosticCode::InvalidPackage,
                &binding.key.contract,
                "the selected module artifact or approval source is unavailable",
            )
        };
        let source = match &plan.active[&binding.package.package].origin {
            PackageOrigin::Installed => artifacts
                .iter()
                .find(|artifact| {
                    artifact.digest() == binding.package.digest && artifact.manifest().id == binding.package.package
                })
                .map(|artifact| (artifact, installed_grants)),
            PackageOrigin::Development { attachment } => development
                .iter()
                .find(|candidate| {
                    candidate.attachment == *attachment
                        && candidate.artifact.digest() == binding.package.digest
                        && candidate.artifact.manifest().id == binding.package.package
                })
                .map(|candidate| (candidate.artifact, candidate.grants)),
        };
        let prepare_value = || {
            let (artifact, grants) = source.ok_or_else(missing)?;
            prepare(ContributionInput {
                binding,
                artifact,
                grants,
            })
        };
        let value = prepare_value().map_err(|mut error| {
            error.package = Some(binding.package.package.clone());
            error.declaration = Some(binding.key.implementation.to_string());
            error
        })?;
        prepared.insert(
            binding.key.clone(),
            Prepared {
                selection: binding.package.clone(),
                value,
            },
        );
    }
    Ok(prepared)
}
