use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ContentDigest, ContractAvailability, ContractDescriptor, ContractKey, ContractResult, Contribution, Diagnostic,
    DiagnosticCode, DiagnosticPhase, ExecutionClass, FeatureRequirement, HostDescription, HostPlatform, LocalId,
    Namespace, PackageArtifact, PackageId, PackageManifest, PackageRevision, PackageVersion, PermissionKind,
    PermissionScope, QualifiedId, ServiceDescriptor, ServiceRequirement,
    archive::MANIFEST_PATH,
    native_helper::{NativeHelperTarget, NativeHelperTrust},
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Approval {
    package: PackageId,
    digest: ContentDigest,
    permission: PermissionScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native: Option<NativeHelperTarget>,
}

/// Local decisions for exact package bytes. Package metadata cannot create approvals.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GrantSet(BTreeSet<Approval>);

impl GrantSet {
    pub(crate) fn remove_package(&mut self, package: &PackageId) {
        self.0.retain(|approval| &approval.package != package);
    }

    /// Removes approval for one exact archive and scope, even when its bytes are unavailable.
    pub fn revoke(&mut self, selection: &crate::PackageSelection, permission: &PermissionScope) -> bool {
        let previous = self.0.len();
        self.0.retain(|approval| {
            approval.package != selection.package
                || approval.digest != selection.digest
                || approval.permission != *permission
        });
        previous != self.0.len()
    }

    /// Records a local decision for one of the artifact's declared scopes.
    pub fn set(
        &mut self,
        artifact: &PackageArtifact,
        permission: &PermissionScope,
        approved: bool,
    ) -> ContractResult<()> {
        if permission.kind == PermissionKind::NativeHelper {
            return Err(Box::new(issue(
                artifact.manifest(),
                DiagnosticCode::PermissionDenied,
                "/permissions",
                "native helper trust requires separate approval",
            )));
        }
        if !artifact
            .manifest()
            .permissions
            .iter()
            .any(|need| permission.matches(need))
        {
            return Err(Box::new(issue(
                artifact.manifest(),
                DiagnosticCode::PermissionDenied,
                "/permissions",
                "local approval must name a declared permission scope",
            )));
        }
        let approval = Approval {
            package: artifact.manifest().id.clone(),
            digest: artifact.digest(),
            permission: permission.clone(),
            native: None,
        };
        if approved {
            self.0.insert(approval);
        } else {
            self.0.remove(&approval);
        }
        Ok(())
    }

    pub fn allows(&self, artifact: &PackageArtifact, permission: &PermissionScope) -> bool {
        if permission.kind == PermissionKind::NativeHelper {
            return artifact
                .manifest()
                .variants
                .iter()
                .find(|variant| variant.id == permission.scope && variant.execution == ExecutionClass::NativeHelper)
                .is_some_and(|variant| {
                    let platform = HostPlatform {
                        os: variant.os.clone(),
                        arch: variant.arch.clone(),
                    };
                    NativeHelperTrust::review(artifact, &platform)
                        .is_ok_and(|review| self.native_target(&review).is_some())
                });
        }
        self.allows_revision(&artifact.manifest().id, artifact.digest(), permission)
    }

    pub(crate) fn set_native(&mut self, trust: NativeHelperTrust) {
        let permission = trust.permission();
        self.revoke(&trust.selection, &permission);
        self.0.insert(Approval {
            package: trust.selection.package,
            digest: trust.selection.digest,
            permission,
            native: Some(trust.target),
        });
    }

    pub(crate) fn native_target(&self, trust: &NativeHelperTrust) -> Option<&NativeHelperTarget> {
        self.0
            .get(&Approval {
                package: trust.selection.package.clone(),
                digest: trust.selection.digest,
                permission: trust.permission(),
                native: Some(trust.target.clone()),
            })?
            .native
            .as_ref()
    }

    pub(crate) fn allows_revision(
        &self,
        package: &PackageId,
        digest: ContentDigest,
        permission: &PermissionScope,
    ) -> bool {
        if permission.kind == PermissionKind::NativeHelper {
            return self.0.iter().any(|approval| {
                &approval.package == package
                    && approval.digest == digest
                    && approval.permission == *permission
                    && approval
                        .native
                        .as_ref()
                        .is_some_and(|target| target.variant == permission.scope)
            });
        }
        self.0.contains(&Approval {
            package: package.clone(),
            digest,
            permission: permission.clone(),
            native: None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompatibilityIssue {
    pub diagnostic: Diagnostic,
    pub blocking: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeatureProvider {
    pub key: ContractKey,
    pub owner: Namespace,
    pub minor: u32,
    pub default_implementation: Option<QualifiedId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceProvider {
    pub key: ContractKey,
    pub owner: PackageId,
    pub version: PackageVersion,
    pub minor: u32,
}

/// Offline compatibility against an explicit host description and selected dependencies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompatibilityReport {
    pub package: PackageId,
    pub digest: ContentDigest,
    pub compatible: bool,
    pub missing_optional_packages: Vec<PackageId>,
    pub missing_optional_features: Vec<ContractKey>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ContractKey>>", optional)]
    pub missing_optional_services: Vec<ContractKey>,
    pub unavailable_contributions: Vec<LocalId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<FeatureProvider>>", optional)]
    pub feature_providers: Vec<FeatureProvider>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ServiceProvider>>", optional)]
    pub service_providers: Vec<ServiceProvider>,
    pub diagnostics: Vec<CompatibilityIssue>,
}

impl CompatibilityReport {
    fn add(&mut self, diagnostic: Diagnostic, blocking: bool) {
        self.compatible &= !blocking;
        self.diagnostics.push(CompatibilityIssue { diagnostic, blocking });
    }

    fn finish(mut self) -> Self {
        self.missing_optional_packages.sort();
        self.missing_optional_features.sort();
        self.missing_optional_services.sort();
        self.unavailable_contributions.sort();
        self.service_providers.sort_by(|left, right| left.key.cmp(&right.key));
        self.diagnostics.sort();
        self
    }
}

impl PackageManifest {
    /// Filters discovery using facts available before dependency resolution and archive download.
    pub fn matches_catalog_host(&self, host: &HostDescription) -> bool {
        self.sdk_abi == host.sdk_abi
            && self.id.check_external(&host.id).is_ok()
            && self
                .requires
                .iter()
                .filter(|requirement| requirement.owner.is_none())
                .all(|requirement| lookup(requirement, host, &BTreeMap::new()).is_ok())
            && self
                .contributes
                .iter()
                .filter(|contribution| contribution.gated_by.is_none())
                .all(|contribution| {
                    contribution
                        .execution_class()
                        .is_none_or(|class| host.classes.contains(&class))
                })
            && self
                .publishes_services
                .iter()
                .all(|service| host.classes.contains(&service.execution.class()))
    }
}

impl PackageArtifact {
    /// Compares the checked archive to offline inputs. This stage never loads
    /// behavior or helpers, and applies no changes to the store or host.
    pub fn compatibility(
        &self,
        host: &HostDescription,
        selected: &BTreeMap<PackageId, PackageRevision>,
        grants: &GrantSet,
    ) -> ContractResult<CompatibilityReport> {
        host.check()?;
        self.compatibility_checked_host(host, selected, grants)
    }

    pub(crate) fn compatibility_checked_host(
        &self,
        host: &HostDescription,
        selected: &BTreeMap<PackageId, PackageRevision>,
        grants: &GrantSet,
    ) -> ContractResult<CompatibilityReport> {
        self.check_compatibility(host, selected, Some(grants))
    }

    /// Checks the exported host and selected dependencies without consulting a local profile.
    /// Checks permission declarations. Local approvals belong to preparation.
    pub fn offline_compatibility(
        &self,
        host: &HostDescription,
        selected: &BTreeMap<PackageId, PackageRevision>,
    ) -> ContractResult<CompatibilityReport> {
        host.check()?;
        self.check_compatibility(host, selected, None)
    }

    fn check_compatibility(
        &self,
        host: &HostDescription,
        selected: &BTreeMap<PackageId, PackageRevision>,
        grants: Option<&GrantSet>,
    ) -> ContractResult<CompatibilityReport> {
        let manifest = self.manifest();
        let mut report = CompatibilityReport {
            package: manifest.id.clone(),
            digest: self.digest(),
            compatible: true,
            missing_optional_packages: Vec::new(),
            missing_optional_features: Vec::new(),
            missing_optional_services: Vec::new(),
            unavailable_contributions: Vec::new(),
            feature_providers: Vec::new(),
            service_providers: Vec::new(),
            diagnostics: Vec::new(),
        };
        if manifest.sdk_abi != host.sdk_abi {
            let mut diagnostic = issue(
                manifest,
                DiagnosticCode::Unsupported,
                "/sdkAbi",
                "SDK ABI is unavailable on this host",
            );
            diagnostic.details.expected = Some(host.sdk_abi.to_string());
            diagnostic.details.actual = Some(manifest.sdk_abi.to_string());
            report.add(diagnostic, true);
        }
        if let Err(error) = manifest.id.check_external(&host.id) {
            report.add(
                issue(manifest, DiagnosticCode::Conflict, "/id", error.to_string()),
                true,
            );
        }
        if let Err(error) = manifest.check(host.limits) {
            report.add(*error, true);
        }
        let limits = host.archive_limits;
        if self.archive_bytes().len() > limits.max_archive_bytes as usize
            || manifest.files.len() >= limits.max_files as usize
            || self
                .file(MANIFEST_PATH)
                .is_some_and(|bytes| bytes.len() > limits.max_manifest_bytes as usize)
            || manifest.files.iter().map(|file| u64::from(file.bytes)).sum::<u64>()
                > u64::from(limits.max_payload_bytes)
        {
            report.add(
                issue(
                    manifest,
                    DiagnosticCode::Unsupported,
                    "/archive",
                    "archive exceeds the host's limits",
                ),
                true,
            );
        }
        if !report.compatible {
            return Ok(report.finish());
        }

        let mut dependencies = BTreeMap::new();
        for requirement in &manifest.dependencies {
            if requirement.id == manifest.id {
                let mut diagnostic = issue(
                    manifest,
                    DiagnosticCode::Cycle,
                    "/dependencies",
                    "dependency refers to the package itself",
                );
                diagnostic.declaration = Some(manifest.id.to_string());
                diagnostic.details.dependency_chain = vec![manifest.id.clone(), manifest.id.clone()];
                report.add(diagnostic, !requirement.optional);
                if requirement.optional {
                    report.missing_optional_packages.push(manifest.id.clone());
                }
                continue;
            }
            let selected = selected
                .get(&requirement.id)
                .map(PackageRevision::manifest)
                .filter(|selected| selected.id == requirement.id);
            if let Some(selected) = selected.filter(|selected| requirement.range.matches(&selected.version)) {
                dependencies.insert(&requirement.id, selected);
            } else {
                let mut diagnostic = issue(
                    manifest,
                    DiagnosticCode::DependencyMissing,
                    "/dependencies",
                    format!("no compatible selected revision of {}", requirement.id),
                );
                diagnostic.declaration = Some(requirement.id.to_string());
                diagnostic.details.dependency_chain = vec![manifest.id.clone(), requirement.id.clone()];
                diagnostic.details.expected = Some(requirement.range.to_string());
                diagnostic.details.actual = selected.map(|selected| selected.version.to_string());
                report.add(diagnostic, !requirement.optional);
                if requirement.optional {
                    report.missing_optional_packages.push(requirement.id.clone());
                }
            }
        }

        let mut available = BTreeMap::new();
        for contract in &manifest.publishes {
            if host
                .contracts
                .iter()
                .any(|host| host.descriptor.key.id() == contract.key.id())
            {
                let mut diagnostic = issue(
                    manifest,
                    DiagnosticCode::Conflict,
                    "/publishes",
                    format!("host already owns {}", contract.key.id()),
                );
                diagnostic.declaration = Some(contract.key.to_string());
                report.add(diagnostic, true);
            } else {
                available.insert(contract.key.clone(), contract);
            }
        }
        let mut missing_optional = BTreeSet::new();
        for (optional, requirements) in [(false, &manifest.requires), (true, &manifest.optional)] {
            for requirement in requirements {
                let key = requirement.key();
                match lookup(requirement, host, &dependencies) {
                    Ok(contract) => {
                        available.insert(key, contract);
                    }
                    Err((code, reason, actual)) => {
                        let mut diagnostic =
                            issue(manifest, code, if optional { "/optional" } else { "/requires" }, reason);
                        diagnostic.declaration = Some(key.to_string());
                        diagnostic.details.expected = Some(format!("minor >= {}", requirement.min_minor));
                        diagnostic.details.actual = actual;
                        if let Some(owner) = &requirement.owner {
                            diagnostic.details.dependency_chain = vec![manifest.id.clone(), owner.clone()];
                        }
                        report.add(diagnostic, !optional);
                        if optional {
                            missing_optional.insert(key);
                        }
                    }
                }
            }
        }
        report
            .missing_optional_features
            .extend(missing_optional.iter().cloned());

        for service in &manifest.publishes_services {
            if host.classes.contains(&service.execution.class()) {
                continue;
            }
            let mut diagnostic = issue(
                manifest,
                DiagnosticCode::Unsupported,
                "/publishesServices",
                "service execution class is unavailable on this host",
            );
            diagnostic.declaration = Some(service.key.to_string());
            report.add(diagnostic, true);
        }
        for requirement in &manifest.uses_services {
            let publisher = if requirement.owner == manifest.id {
                Some(manifest)
            } else {
                dependencies.get(&requirement.owner).copied()
            };
            match check_service_requirement(manifest, requirement, publisher) {
                Ok((publisher, service)) => report.service_providers.push(ServiceProvider {
                    key: service.key.clone(),
                    owner: publisher.id.clone(),
                    version: publisher.version.clone(),
                    minor: service.minor,
                }),
                Err((code, message)) => {
                    let mut diagnostic = issue(manifest, code, "/usesServices", message);
                    diagnostic.declaration = Some(requirement.key.to_string());
                    if requirement.owner != manifest.id {
                        diagnostic.details.dependency_chain = vec![manifest.id.clone(), requirement.owner.clone()];
                    }
                    report.add(diagnostic, !requirement.optional);
                    if requirement.optional {
                        report.missing_optional_services.push(requirement.key.clone());
                    }
                }
            }
        }

        report.feature_providers = available
            .values()
            .map(|descriptor| FeatureProvider {
                key: descriptor.key.clone(),
                owner: descriptor.owner.clone(),
                minor: descriptor.minor,
                default_implementation: descriptor.default_implementation.clone(),
            })
            .collect();

        let mut denied = BTreeSet::new();
        let native_variant = host.platform.as_ref().and_then(|platform| {
            manifest
                .variants
                .iter()
                .find(|variant| variant.matches_native(platform))
        });
        for need in &manifest.permissions {
            let permission = PermissionScope::from(need);
            if need.kind == PermissionKind::NativeHelper
                && !native_variant.is_some_and(|variant| variant.id == need.scope)
            {
                if native_variant.is_none() && need.required {
                    report.add(
                        issue(
                            manifest,
                            DiagnosticCode::Unsupported,
                            "/variants",
                            "no required native helper matches the host platform",
                        ),
                        true,
                    );
                }
                denied.insert(permission);
                continue;
            }
            if grants.is_some_and(|grants| !grants.allows(self, &permission)) {
                let mut diagnostic = issue(
                    manifest,
                    DiagnosticCode::PermissionDenied,
                    "/permissions",
                    format!(
                        "{:?} scope {} requires local approval for this revision",
                        need.kind, need.scope
                    ),
                );
                diagnostic.declaration = Some(need.scope.to_string());
                diagnostic.details.recovery = Some(if need.kind == PermissionKind::NativeHelper {
                    "Review the exact native executable, private dependencies and privileges for separate local trust."
                } else {
                    "Review this revision's requested scopes in the local profile."
                }.into());
                report.add(diagnostic, need.required);
                denied.insert(permission);
            }
        }

        for entry in &manifest.contributes {
            let key = entry.key();
            for child in &entry.children {
                if let Some(descriptor) = available.get(&child.contract)
                    && (descriptor.cardinality != crate::Cardinality::Single
                        || descriptor.participation.contains(&crate::Participation::Modify)
                        || !descriptor.participation.contains(&crate::Participation::Provide)
                        || !descriptor.classes.iter().any(|c| c.uses_guest_wire()))
                {
                    report.add(
                        issue(
                            manifest,
                            DiagnosticCode::InvalidContract,
                            &format!("/contributes/{}/children/{}", entry.id, child.input),
                            "child inputs require a data-only published decision",
                        ),
                        true,
                    );
                }
            }
            // Malformed static data is a package error even when the binding
            // would currently be hidden by an optional grant or gate.
            let provider = entry.is_decision_provider()
                && (manifest.publishes.iter().any(|d| d.key == key)
                    || manifest
                        .requires
                        .iter()
                        .chain(&manifest.optional)
                        .any(|r| r.owner.is_some() && r.key() == key));
            if provider
                && let Some(descriptor) = available.get(&key)
                && let Err(error) = check_provider_data(entry, descriptor, host.limits)
            {
                let path = format!("/contributes/{}/data{}", entry.id, error.details.path);
                let mut diagnostic = issue(manifest, DiagnosticCode::InvalidPayload, &path, error.message);
                diagnostic.declaration = Some(entry.id.to_string());
                report.add(diagnostic, true);
                report.unavailable_contributions.push(entry.id.clone());
                continue;
            }
            if entry
                .gated_by
                .as_ref()
                .is_some_and(|gate| missing_optional.contains(&gate.key()))
                || entry.permissions.iter().any(|permission| denied.contains(permission))
            {
                report.unavailable_contributions.push(entry.id.clone());
                continue;
            }
            let Some(descriptor) = available.get(&key) else {
                report.unavailable_contributions.push(entry.id.clone());
                continue;
            };
            let path = format!("/contributes/{}", entry.id);
            if let Err(error) = check_binding(manifest, host, entry, descriptor, &path, provider) {
                report.unavailable_contributions.push(entry.id.clone());
                let blocking = entry.gated_by.is_none();
                report.add(*error, blocking);
            }
        }
        Ok(report.finish())
    }
}

type RequirementFailure = (DiagnosticCode, String, Option<String>);

fn check_service_requirement<'a>(
    manifest: &PackageManifest,
    need: &ServiceRequirement,
    publisher: Option<&'a PackageManifest>,
) -> Result<(&'a PackageManifest, &'a ServiceDescriptor), (DiagnosticCode, String)> {
    let (publisher, service) = publisher
        .and_then(|publisher| {
            publisher
                .publishes_services
                .iter()
                .find(|service| service.key == need.key && service.minor >= need.min_minor)
                .map(|service| (publisher, service))
        })
        .ok_or_else(|| {
            (
                DiagnosticCode::DependencyMissing,
                format!("no compatible service {} from {}", need.key, need.owner),
            )
        })?;
    for id in &need.methods {
        let method = service.method(id).ok_or_else(|| {
            (
                DiagnosticCode::DependencyMissing,
                format!("{} has no method {id}", need.key),
            )
        })?;
        if !manifest
            .permissions
            .iter()
            .any(|need| need.kind == PermissionKind::Service && need.scope == method.scope)
        {
            return Err((
                DiagnosticCode::PermissionDenied,
                format!("method {id} requires a declared Service scope {}", method.scope),
            ));
        }
    }
    Ok((publisher, service))
}

fn lookup<'a>(
    requirement: &FeatureRequirement,
    host: &'a HostDescription,
    dependencies: &BTreeMap<&PackageId, &'a PackageManifest>,
) -> Result<&'a ContractDescriptor, RequirementFailure> {
    let key = requirement.key();
    let descriptor = if let Some(owner) = &requirement.owner {
        dependencies
            .get(owner)
            .and_then(|publisher| publisher.publishes.iter().find(|contract| contract.key == key))
    } else {
        match host.contracts.iter().find(|contract| contract.descriptor.key == key) {
            Some(contract) => match &contract.availability {
                ContractAvailability::Available => Some(&contract.descriptor),
                ContractAvailability::Unavailable { reason } => {
                    return Err((DiagnosticCode::Unavailable, reason.clone(), None));
                }
            },
            None => None,
        }
    };
    let descriptor = descriptor.ok_or_else(|| {
        (
            DiagnosticCode::DependencyMissing,
            format!("missing feature {key}"),
            None,
        )
    })?;
    if descriptor.minor < requirement.min_minor {
        return Err((
            DiagnosticCode::Unsupported,
            format!("incompatible feature version for {key}"),
            Some(descriptor.minor.to_string()),
        ));
    }
    Ok(descriptor)
}

pub(crate) fn check_provider_data(
    entry: &Contribution,
    contract: &ContractDescriptor,
    limits: crate::SchemaLimits,
) -> ContractResult<()> {
    match (&contract.contribution, &entry.data) {
        (None, None) => Ok(()),
        (Some(schema), Some(data)) => schema.clone().compile_with_limits(limits)?.validate_scoped(data, |_| {
            Err("static descriptors cannot contain project references or resources".into())
        }),
        (Some(_), None) => Err(crate::diagnostic::invalid_payload("", "missing provider descriptor")),
        (None, Some(_)) => Err(crate::diagnostic::invalid_payload(
            "",
            "publisher declares no descriptor schema",
        )),
    }
}

fn check_binding(
    manifest: &PackageManifest,
    host: &HostDescription,
    entry: &Contribution,
    descriptor: &ContractDescriptor,
    path: &str,
    checked_provider: bool,
) -> ContractResult<()> {
    let reject = |code, reason: &str| {
        let mut diagnostic = issue(manifest, code, path, reason);
        diagnostic.declaration = Some(entry.id.to_string());
        Box::new(diagnostic)
    };
    if !descriptor.participation.contains(&entry.kind) {
        return Err(reject(
            DiagnosticCode::InvalidContract,
            "feature does not permit this contribution kind",
        ));
    }
    if let Some(class) = entry.execution_class()
        && (class == ExecutionClass::NativeHelper
            || !descriptor.classes.contains(&class)
            || !host.classes.contains(&class))
    {
        return Err(reject(
            DiagnosticCode::Unsupported,
            "binding execution class is unavailable for this feature",
        ));
    }
    if let Some(variant) = &entry.variant {
        let platform_variant = manifest
            .variants
            .iter()
            .find(|candidate| &candidate.id == variant)
            .expect("validated platform variant");
        if !host
            .platform
            .as_ref()
            .is_some_and(|platform| platform.os == platform_variant.os && platform.arch == platform_variant.arch)
        {
            return Err(reject(
                DiagnosticCode::Unsupported,
                "binding variant does not match the host platform",
            ));
        }
    }
    if descriptor
        .permissions
        .iter()
        .any(|required| required.required && !entry.permissions.iter().any(|permission| permission.matches(required)))
    {
        return Err(reject(
            DiagnosticCode::PermissionDenied,
            "binding omits a required feature permission",
        ));
    }
    if !checked_provider && let Some(data) = &entry.data {
        let schema = descriptor.contribution.as_ref().ok_or_else(|| {
            reject(
                DiagnosticCode::InvalidContract,
                "feature has no contribution data schema",
            )
        })?;
        schema
            .clone()
            .compile_with_limits(host.limits)?
            .validate(data)
            .map_err(|error| {
                let mut diagnostic = reject(DiagnosticCode::InvalidPayload, &error.message);
                diagnostic.details.path.push_str("/data");
                diagnostic.details.path.push_str(&error.details.path);
                diagnostic
            })?;
    }
    Ok(())
}

pub(crate) fn issue(
    manifest: &PackageManifest,
    code: DiagnosticCode,
    path: &str,
    message: impl Into<String>,
) -> Diagnostic {
    let mut diagnostic = Diagnostic::new(DiagnosticPhase::Resolve, code, message).at(path);
    diagnostic.package = Some(manifest.id.clone());
    diagnostic
}
