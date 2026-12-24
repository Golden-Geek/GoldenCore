use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{BufRead, Read},
    num::NonZeroU32,
    ops::Range,
    str::FromStr,
    sync::Arc,
};

use golden_parameters::ParamValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::{
    ArchiveLimits, AuthoredDefinition, AuthoredType, ContentDigest, ContractDescriptor, ContractId, ContractKey,
    ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExecutionClass, ExtensionViewDeclaration,
    HostPlatform, InvalidIdentity, LocalId, MAX_REGISTRATIONS, MAX_VIEW_FIELDS, MAX_VIEW_SOURCE_BYTES, Namespace,
    PackageId, PackagePath, PackagePresentation, PackageSource, PackageVersion, Participation, PermissionKind,
    PermissionNeed, SchemaLimits, ServiceDescriptor, ServiceExecution, ServiceRequirement,
    archive::{self, MANIFEST_PATH},
    canonical::canonical_serialized,
    payload::decode_bounded_json,
};

const BEHAVIOR_PATH: &str = "behavior.js";
/// Maximum size of a core Wasm module shipped in an extension package.
pub const MAX_WASM_MODULE_BYTES: u32 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum PackageFormat {
    #[serde(rename = "golden.package/1")]
    GoldenPackage1,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(as = "String")]
pub struct VersionRange(semver::VersionReq);

impl VersionRange {
    pub fn matches(&self, version: &PackageVersion) -> bool {
        self.0.matches(version.version())
    }
}

impl FromStr for VersionRange {
    type Err = InvalidIdentity;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = InvalidIdentity("expected a bounded SemVer requirement");
        if text.len() > 256 {
            return Err(invalid);
        }
        text.parse().map(Self).map_err(|_| invalid)
    }
}

impl TryFrom<String> for VersionRange {
    type Error = InvalidIdentity;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<VersionRange> for String {
    fn from(range: VersionRange) -> Self {
        range.to_string()
    }
}

impl fmt::Display for VersionRange {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(output)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageDependency {
    pub id: PackageId,
    pub range: VersionRange,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub source: PackageSource,
}

/// A feature dependency on the host or on an explicitly named publishing package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeatureRequirement {
    pub id: ContractId,
    pub major: NonZeroU32,
    #[serde(default)]
    pub min_minor: u32,
    #[serde(default)]
    pub owner: Option<PackageId>,
}

impl FeatureRequirement {
    pub fn key(&self) -> ContractKey {
        ContractKey::new(self.id.clone(), self.major)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeatureReference {
    pub id: ContractId,
    pub major: NonZeroU32,
}

impl FeatureReference {
    pub fn key(&self) -> ContractKey {
        ContractKey::new(self.id.clone(), self.major)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionScope {
    pub kind: PermissionKind,
    pub scope: LocalId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ModifierStage {
    Input,
    Output,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModifierReference {
    pub implementation: crate::QualifiedId,
    #[serde(default)]
    pub optional: bool,
}

impl PermissionScope {
    pub(crate) fn matches(&self, need: &PermissionNeed) -> bool {
        self.kind == need.kind && self.scope == need.scope
    }
}

impl From<&PermissionNeed> for PermissionScope {
    fn from(need: &PermissionNeed) -> Self {
        Self {
            kind: need.kind,
            scope: need.scope.clone(),
        }
    }
}

/// A local selection input bound to a package-published decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChildDecision {
    pub input: LocalId,
    pub contract: ContractKey,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contribution {
    pub id: LocalId,
    pub contract: ContractId,
    pub major: NonZeroU32,
    pub kind: Participation,
    /// Nonempty only for asynchronous composite providers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ChildDecision>>", optional)]
    pub children: Vec<ChildDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stage: Option<ModifierStage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ModifierReference>>", optional)]
    pub before: Vec<ModifierReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ModifierReference>>", optional)]
    pub after: Vec<ModifierReference>,
    #[serde(default)]
    pub handler: Option<LocalId>,
    #[serde(default)]
    pub execution: Option<ExecutionClass>,
    #[serde(default)]
    pub variant: Option<LocalId>,
    /// Portable core module using the Golden Wasm guest ABI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub wasm: Option<PackagePath>,
    #[serde(default)]
    pub gated_by: Option<FeatureReference>,
    #[serde(default)]
    pub permissions: Vec<PermissionScope>,
    #[serde(default)]
    pub data: Option<Value>,
}

impl Contribution {
    pub(crate) fn is_decision_provider(&self) -> bool {
        matches!(self.kind, Participation::Provide | Participation::Replace)
            && self.execution_class().is_some_and(ExecutionClass::uses_guest_wire)
    }

    pub fn key(&self) -> ContractKey {
        ContractKey::new(self.contract.clone(), self.major)
    }

    pub fn execution_class(&self) -> Option<ExecutionClass> {
        self.execution
            .or_else(|| self.handler.as_ref().map(|_| ExecutionClass::QuickJs))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlatformVariant {
    pub id: LocalId,
    pub os: LocalId,
    pub arch: LocalId,
    pub execution: ExecutionClass,
    pub path: PackagePath,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<PackagePath>>", optional)]
    pub dependencies: Vec<PackagePath>,
}

impl PlatformVariant {
    pub(crate) fn matches_native(&self, platform: &HostPlatform) -> bool {
        self.execution == ExecutionClass::NativeHelper && self.os == platform.os && self.arch == platform.arch
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageFile {
    pub path: PackagePath,
    pub bytes: u32,
    pub sha256: ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageManifest {
    pub format: PackageFormat,
    pub sdk_abi: u32,
    pub id: PackageId,
    pub name: String,
    /// Plain-text description displayed when reviewing an installed revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub presentation: Option<PackagePresentation>,
    pub version: PackageVersion,
    #[serde(default)]
    pub requires: Vec<FeatureRequirement>,
    #[serde(default)]
    pub optional: Vec<FeatureRequirement>,
    #[serde(default)]
    pub dependencies: Vec<PackageDependency>,
    #[serde(default)]
    pub permissions: Vec<PermissionNeed>,
    #[serde(default)]
    pub publishes: Vec<ContractDescriptor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ServiceDescriptor>>", optional)]
    pub publishes_services: Vec<ServiceDescriptor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ServiceRequirement>>", optional)]
    pub uses_services: Vec<ServiceRequirement>,
    #[serde(default)]
    pub authored_types: Vec<AuthoredType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ExtensionViewDeclaration>>", optional)]
    pub views: Vec<ExtensionViewDeclaration>,
    /// Public project commands on the package's own authored items.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<crate::PackageItemCommand>>", optional)]
    pub commands: Vec<crate::PackageItemCommand>,
    /// Exact commands this package can discover or invoke with local approval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<crate::PackageCommandRequirement>>", optional)]
    pub uses_commands: Vec<crate::PackageCommandRequirement>,
    #[serde(default)]
    pub contributes: Vec<Contribution>,
    #[serde(default)]
    pub behavior: Option<PackagePath>,
    #[serde(default)]
    pub variants: Vec<PlatformVariant>,
    #[serde(default)]
    pub files: Vec<PackageFile>,
}

impl PackageManifest {
    /// The subset of feature names that must use bindComposite.
    pub fn composite_bindings(&self) -> BTreeSet<String> {
        self.contributes
            .iter()
            .filter(|entry| !entry.children.is_empty())
            .filter_map(|entry| entry.handler.as_ref().map(ToString::to_string))
            .collect()
    }

    /// Binding names expected during activation of the checked QuickJS module.
    pub fn behavior_bindings(&self) -> (BTreeSet<String>, BTreeSet<String>) {
        let features = self
            .contributes
            .iter()
            .filter(|entry| entry.execution_class() == Some(ExecutionClass::QuickJs))
            .filter_map(|entry| entry.handler.as_ref().map(ToString::to_string))
            .collect();
        let services = self
            .publishes_services
            .iter()
            .flat_map(|service| &service.methods)
            .filter_map(|method| method.handler.as_ref().map(ToString::to_string))
            .collect();
        (features, services)
    }

    pub fn check(&self, limits: SchemaLimits) -> ContractResult<()> {
        self.check_fields(limits).map_err(|mut diagnostic| {
            diagnostic.package = Some(self.id.clone());
            diagnostic
        })
    }

    fn check_fields(&self, limits: SchemaLimits) -> ContractResult<()> {
        limits.check()?;
        if self.sdk_abi == 0
            || self.name.trim().is_empty()
            || self.name.len() > 256
            || self.name.chars().any(char::is_control)
        {
            return Err(invalid_package(
                "/manifest",
                "package requires a name and a positive SDK ABI",
            ));
        }
        if self.description.as_ref().is_some_and(|description| {
            description.trim().is_empty()
                || description.len() > 2048
                || description
                    .chars()
                    .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
        }) {
            return Err(invalid_package(
                "/description",
                "package description must be nonempty plain text of at most 2048 UTF-8 bytes",
            ));
        }
        if let Some(presentation) = &self.presentation {
            presentation.check(&self.files)?;
        }
        self.id
            .check_external(&"golden".parse().expect("valid reserved namespace"))
            .map_err(|error| invalid_package("/id", error.to_string()))?;
        if [
            self.requires.len(),
            self.optional.len(),
            self.dependencies.len(),
            self.permissions.len(),
            self.publishes.len(),
            self.publishes_services.len(),
            self.publishes_services
                .iter()
                .map(|service| service.methods.len() + service.events.len())
                .sum(),
            self.uses_services.len(),
            self.uses_services.iter().map(|service| service.methods.len()).sum(),
            self.authored_types.len(),
            self.views.len(),
            self.commands.len(),
            self.uses_commands.len(),
            self.contributes.len(),
            self.variants.len(),
        ]
        .into_iter()
        .sum::<usize>()
            > MAX_REGISTRATIONS
        {
            return Err(invalid_package(
                "/manifest",
                "package exceeds the combined declaration count",
            ));
        }

        let dependencies = index_unique("/dependencies", &self.dependencies, |entry| &entry.id)?;
        let mut requirements = BTreeMap::new();
        let mut optional = BTreeSet::new();
        for (is_optional, entries) in [(false, &self.requires), (true, &self.optional)] {
            for entry in entries {
                let key = entry.key();
                if requirements.insert(key.clone(), entry).is_some() {
                    return Err(invalid_package(
                        "/requires",
                        format!("duplicate feature requirement {key}"),
                    ));
                }
                if let Some(owner) = &entry.owner {
                    let dependency = dependencies.get(owner).ok_or_else(|| {
                        invalid_package("/requires", format!("missing dependency for publisher {owner}"))
                    })?;
                    if !Namespace::from(owner.clone()).owns(&entry.id) || (!is_optional && dependency.optional) {
                        return Err(invalid_package(
                            "/requires",
                            format!("inconsistent publisher dependency for {key}"),
                        ));
                    }
                }
                if is_optional {
                    optional.insert(key);
                }
            }
        }

        let declared_scopes: BTreeSet<_> = self.permissions.iter().map(PermissionScope::from).collect();
        if declared_scopes.len() != self.permissions.len() {
            return Err(invalid_package("/permissions", "duplicate permission scope"));
        }
        index_unique("/usesServices", &self.uses_services, |service| &service.key)?;
        for need in &self.uses_services {
            let dependency = dependencies.get(&need.owner);
            if need.methods.is_empty()
                || !Namespace::from(need.owner.clone()).owns(need.key.id())
                || (need.owner != self.id && !dependency.is_some_and(|entry| need.optional || !entry.optional))
            {
                return Err(invalid_package(
                    "/usesServices",
                    format!("inconsistent owner, dependency or methods for {}", need.key),
                ));
            }
        }
        let file_table = index_unique("/files", &self.files, |file| &file.path)?;
        if file_table
            .keys()
            .any(|path| path.as_str().eq_ignore_ascii_case(MANIFEST_PATH))
        {
            return Err(invalid_package("/files", "file table cannot include the manifest"));
        }
        if let Some(behavior) = &self.behavior
            && (behavior.as_str() != BEHAVIOR_PATH || !file_table.contains_key(behavior))
        {
            return Err(invalid_package(
                "/behavior",
                "behavior must reference the declared behavior.js payload",
            ));
        }
        if self.behavior.is_none()
            && self
                .files
                .iter()
                .any(|file| file.path.as_str().eq_ignore_ascii_case(BEHAVIOR_PATH))
        {
            return Err(invalid_package(
                "/behavior",
                "behavior.js must be named as the behavior entry",
            ));
        }
        let variants = index_unique("/variants", &self.variants, |variant| &variant.id)?;
        let mut native_platforms = BTreeSet::new();
        for variant in &self.variants {
            if matches!(variant.execution, ExecutionClass::Rust | ExecutionClass::QuickJs)
                || !file_table.contains_key(&variant.path)
                || self.behavior.as_ref() == Some(&variant.path)
            {
                return Err(invalid_package(
                    "/variants",
                    format!("invalid payload or class for variant {}", variant.id),
                ));
            }
            if variant.execution == ExecutionClass::NativeHelper {
                if !native_platforms.insert((&variant.os, &variant.arch)) {
                    return Err(invalid_package("/variants", "multiple native entries for one platform"));
                }
                let permission = PermissionScope {
                    kind: PermissionKind::NativeHelper,
                    scope: variant.id.clone(),
                };
                let dependencies = index_unique("/variants/dependencies", &variant.dependencies, |path| path)?;
                if !declared_scopes.contains(&permission)
                    || file_table[&variant.path].bytes == 0
                    || dependencies.keys().any(|path| {
                        *path == &variant.path
                            || self.behavior.as_ref() == Some(*path)
                            || !file_table.contains_key(*path)
                    })
                {
                    return Err(invalid_package(
                        "/variants",
                        "native entry requires its own permission, a nonempty executable and separate declared dependencies",
                    ));
                }
            } else if !variant.dependencies.is_empty() {
                return Err(invalid_package(
                    "/variants",
                    "private dependencies require a native helper",
                ));
            }
        }
        for scope in declared_scopes
            .iter()
            .filter(|scope| scope.kind == PermissionKind::NativeHelper)
        {
            if !variants
                .get(&scope.scope)
                .is_some_and(|variant| variant.execution == ExecutionClass::NativeHelper)
            {
                return Err(invalid_package(
                    "/permissions",
                    "native helper scope must name a native variant",
                ));
            }
        }

        let owner = Namespace::from(self.id.clone());
        let published = index_unique("/publishes", &self.publishes, |contract| &contract.key)?;
        let contributions = index_unique("/contributes", &self.contributes, |entry| &entry.id)?;
        index_unique("/commands", &self.commands, |entry| &entry.id)?;
        index_unique("/usesCommands", &self.uses_commands, |entry| &entry.id)?;
        for requirement in &self.uses_commands {
            let path = format!("/usesCommands/{}", requirement.id);
            let publisher = requirement
                .id
                .owner()
                .as_str()
                .parse::<PackageId>()
                .map_err(|_| invalid_package(&path, "command publisher must be a package"))?;
            if publisher == self.id {
                if !self
                    .commands
                    .iter()
                    .any(|command| &command.id == requirement.id.local())
                {
                    return Err(invalid_package(&path, "self-use must name a declared command"));
                }
            } else if !self.dependencies.iter().any(|dependency| dependency.id == publisher) {
                return Err(invalid_package(
                    &path,
                    "foreign command requires a declared package dependency",
                ));
            }
            if !self
                .permissions
                .iter()
                .any(|need| need.kind == PermissionKind::Command && need.scope == requirement.scope)
            {
                return Err(invalid_package(&path, "command use requires a declared Command scope"));
            }
        }
        for command in &self.commands {
            let path = format!("/commands/{}", command.id);
            let decision = published.get(&command.contract).filter(|decision| {
                decision.cardinality == crate::Cardinality::Single
                    && decision.participation.contains(&Participation::Provide)
                    && !decision.participation.contains(&Participation::Modify)
                    && decision.classes.contains(&ExecutionClass::QuickJs)
                    && matches!(decision.input.root, crate::Schema::Record { .. })
                    && matches!(decision.output.root, crate::Schema::Record { .. })
            });
            let Some(decision) = decision else {
                return Err(invalid_package(
                    &path,
                    "command requires its own structured QuickJS decision",
                ));
            };
            let default = decision.default_implementation.as_ref();
            if !self.contributes.iter().any(|entry| {
                entry.key() == command.contract
                    && entry.execution_class() == Some(ExecutionClass::QuickJs)
                    && entry.kind == Participation::Provide
                    && default.is_some_and(|id| id.owner() == &owner && id.local() == &entry.id)
            }) {
                return Err(invalid_package(
                    &path,
                    "command requires its own structured QuickJS decision and default provider",
                ));
            }
            for (root, declared) in [
                (&decision.input.root, &command.read),
                (&decision.output.root, &command.write),
            ] {
                let crate::Schema::Record { fields } = root else {
                    unreachable!("structured command decision")
                };
                let names = fields.iter().map(|field| field.name.as_str()).collect::<BTreeSet<_>>();
                if !names.into_iter().eq(declared.iter().map(LocalId::as_str)) {
                    return Err(invalid_package(
                        &path,
                        "command decision fields must match its read and write declarations",
                    ));
                }
            }
            if command.label.trim().is_empty()
                || command.label.len() > 128
                || command.label.chars().any(char::is_control)
                || command.placements.is_empty()
                || command.write.is_empty()
                || command.read.union(&command.write).count() > 32
            {
                return Err(invalid_package(
                    &path,
                    "invalid command label, placement or field count",
                ));
            }
            let target = self.authored_types.iter().find(|ty| ty.id == command.target);
            if !target.is_some_and(|target| {
                command.read.union(&command.write).all(|id| {
                    target.fields.iter().any(|field| {
                        &field.id == id
                            && matches!(&field.definition, crate::AuthoredDefinition::Parameter { default, .. }
                            if !matches!(default, golden_parameters::ParamValue::Reference(_)))
                    })
                })
            }) {
                return Err(invalid_package(
                    &path,
                    "command fields must be direct data parameters on a package-owned item",
                ));
            }
            if [PermissionKind::Command, PermissionKind::ProjectWrite]
                .into_iter()
                .chain((!command.read.is_empty()).then_some(PermissionKind::ProjectRead))
                .any(|kind| {
                    !self
                        .permissions
                        .iter()
                        .any(|need| need.kind == kind && need.scope == command.id)
                })
            {
                return Err(invalid_package(
                    &path,
                    "command requires declared permissions scoped to its local ID",
                ));
            }
        }
        let mut available_fields = limits.max_schema_fields;
        index_unique("/publishesServices", &self.publishes_services, |service| &service.key)?;
        let native_services = self
            .publishes_services
            .iter()
            .any(|service| service.execution == ServiceExecution::NativeHelper);
        if native_services
            && (!self
                .variants
                .iter()
                .any(|variant| variant.execution == ExecutionClass::NativeHelper)
                || self
                    .permissions
                    .iter()
                    .any(|need| need.kind == PermissionKind::NativeHelper && !need.required))
        {
            return Err(invalid_package(
                "/publishesServices",
                "native services require a native variant and required native trust",
            ));
        }
        for service in &self.publishes_services {
            let path = format!("/publishesServices/{}", service.key);
            if service.owner != self.id || (service.execution == ServiceExecution::QuickJs && self.behavior.is_none()) {
                return Err(invalid_package(
                    &path,
                    "service publisher must own the service and supply its QuickJS behavior when selected",
                ));
            }
            if service.events.iter().any(|event| {
                !self
                    .permissions
                    .iter()
                    .any(|need| need.kind == PermissionKind::Event && need.scope == event.scope)
            }) {
                return Err(invalid_package(&path, "native events require declared Event scopes"));
            }
            let used = service.checked_fields(limits).map_err(|mut error| {
                error.declaration = Some(service.key.to_string());
                error.details.path.insert_str(0, &path);
                error
            })?;
            charge_schema(&mut available_fields, used, &path)?;
        }
        for published in &self.publishes {
            if published.owner != owner || requirements.contains_key(&published.key) {
                return Err(invalid_package(
                    "/publishes",
                    "published feature has conflicting ownership or requirement",
                ));
            }
            if let Some(default) = &published.default_implementation
                && (default.owner() != &owner
                    || !contributions.get(default.local()).is_some_and(|entry| {
                        entry.key() == published.key
                            && matches!(entry.kind, Participation::Provide | Participation::Replace)
                            && entry.gated_by.is_none()
                    }))
            {
                return Err(invalid_package(
                    "/publishes",
                    format!("default {default} must name a local binding for {}", published.key),
                ));
            }
            let used = published.checked_fields(limits)?;
            charge_schema(&mut available_fields, used, "/publishes")?;
        }
        let authored = index_unique("/authoredTypes", &self.authored_types, |definition| &definition.id)?;
        for definition in authored.values() {
            if definition.id.owner() != &owner || definition.label.trim().is_empty() {
                return Err(invalid_package(
                    "/authoredTypes",
                    "authored type requires the package owner and a label",
                ));
            }
            charge_schema(
                &mut available_fields,
                definition.checked_fields(limits)?,
                "/authoredTypes",
            )?;
        }
        index_unique("/views", &self.views, |view| &view.id)?;
        for view in &self.views {
            let path = format!("/views/{}", view.id);
            let target = authored
                .get(&view.target)
                .ok_or_else(|| invalid_package(&path, "view target must name an authored type owned by the package"))?;
            let module = view.module.as_str();
            if view.label.trim().is_empty()
                || view.label.len() > 128
                || view.label.chars().any(char::is_control)
                || !module.starts_with("ui/")
                || !module.ends_with(".js")
                || !file_table
                    .get(&view.module)
                    .is_some_and(|entry| (1..=MAX_VIEW_SOURCE_BYTES).contains(&entry.bytes))
            {
                return Err(invalid_package(
                    &path,
                    "view requires a label and a bounded ui/*.js payload",
                ));
            }
            if view.category.as_ref().is_some_and(|category| {
                category.trim().is_empty() || category.len() > 128 || category.chars().any(char::is_control)
            }) {
                return Err(invalid_package(
                    &path,
                    "view category must be a short plain-text submenu name",
                ));
            }
            if view.fields.len() > MAX_VIEW_FIELDS
                || view.fields.iter().collect::<BTreeSet<_>>().len() != view.fields.len()
                || view.fields.iter().any(|id| {
                    !target.fields.iter().any(|field| {
                        &field.id == id && matches!(field.definition, AuthoredDefinition::Parameter { .. })
                    })
                })
            {
                return Err(invalid_package(
                    &path,
                    "view fields must be distinct direct typed parameters",
                ));
            }
            if !view.fields.is_empty()
                && !self
                    .permissions
                    .iter()
                    .any(|need| need.kind == PermissionKind::ProjectRead && need.scope == view.id)
            {
                return Err(invalid_package(
                    &path,
                    "view field projection requires projectRead scoped to the view ID",
                ));
            }
            if !view.edits.is_empty() || !view.actions.is_empty() {
                use crate::ExtensionViewportAction::{Command, Pointer, Stroke};
                index_unique(&path, &view.edits, |edit| &edit.tool)?;
                index_unique(&path, &view.actions, crate::ExtensionViewportAction::id)?;
                let needs_write =
                    !view.edits.is_empty() || view.actions.iter().any(|action| !matches!(action, Pointer { .. }));
                let grants = |kind| {
                    self.permissions
                        .iter()
                        .any(|need| need.kind == kind && need.scope == view.id)
                };
                if view.surface != crate::ExtensionViewSurface::Viewport
                    || view.edits.len() + view.actions.len() > MAX_VIEW_FIELDS
                    || !grants(PermissionKind::Command)
                    || (needs_write && !grants(PermissionKind::ProjectWrite))
                {
                    return Err(invalid_package(
                        &path,
                        "viewport actions require command scoped to the view ID, and authored edits require projectWrite",
                    ));
                }
                if view.actions.iter().any(|action| {
                    view.edits.iter().any(|edit| &edit.tool == action.id())
                        || match action {
                            Stroke { max_samples, .. } => {
                                !(1..=crate::MAX_VIEWPORT_STROKE_SAMPLES).contains(max_samples)
                            }
                            Command { label, .. } => {
                                label.trim().is_empty() || label.len() > 128 || label.chars().any(char::is_control)
                            }
                            Pointer { .. } => false,
                        }
                }) {
                    return Err(invalid_package(
                        &path,
                        "invalid viewport action label, ID or sample limit",
                    ));
                }
                if view
                    .actions
                    .iter()
                    .any(|action| !action.matches_authored_fields(&target.fields))
                {
                    return Err(invalid_package(
                        &path,
                        "viewport action does not match the target's authored fields",
                    ));
                }
                if view.edits.iter().any(|edit| {
                    !edit.min.is_finite()
                        || !(edit.max - edit.min).is_finite()
                        || edit.max <= edit.min
                        || !view.fields.contains(&edit.field)
                        || !target.fields.iter().any(|field| {
                            field.id == edit.field
                                && matches!(
                                    field.definition,
                                    AuthoredDefinition::Parameter {
                                        default: ParamValue::Float(_) | ParamValue::Int(_),
                                        ..
                                    }
                                )
                        })
                }) {
                    return Err(invalid_package(
                        &path,
                        "viewport edits require a projected numeric field and a finite increasing range",
                    ));
                }
            }
        }

        let mut metadata_bytes = limits.max_payload_bytes as usize;
        let composites = self.composite_bindings();
        for entry in &self.contributes {
            let key = entry.key();
            let path = format!("/contributes/{}", entry.id);
            check_modifier_order(entry, &path)?;
            if entry
                .handler
                .as_ref()
                .is_some_and(|handler| composites.contains(handler.as_str()))
                && entry.children.is_empty()
            {
                return Err(invalid_package(
                    &path,
                    "a handler cannot be both synchronous and composite",
                ));
            }
            if !entry.children.is_empty() {
                let path = format!("{path}/children");
                let published_decision = |key: &ContractKey| {
                    published.contains_key(key)
                        || requirements
                            .get(key)
                            .is_some_and(|r| r.owner.is_some() && !optional.contains(key))
                };
                if entry.kind != Participation::Provide
                    || entry.execution_class() != Some(ExecutionClass::QuickJs)
                    || !published_decision(&key)
                    || entry.children.len() > 8
                {
                    return Err(invalid_package(
                        &path,
                        "composite providers require a published QuickJS decision and at most eight child inputs",
                    ));
                }
                index_unique(&path, &entry.children, |child| &child.input)?;
                charge_schema(&mut available_fields, entry.children.len() as u32, &path)?;
                for child in &entry.children {
                    if !published_decision(&child.contract) {
                        return Err(invalid_package(
                            &path,
                            "a child decision must be owned or explicitly required",
                        ));
                    }
                }
            }
            if !requirements.contains_key(&key) && !published.contains_key(&key) {
                return Err(invalid_package(
                    &path,
                    format!("contribution names an undeclared feature {key}"),
                ));
            }
            let gate = entry.gated_by.as_ref().map(FeatureReference::key);
            if gate.as_ref().is_some_and(|gate| !optional.contains(gate))
                || (optional.contains(&key) && gate.as_ref() != Some(&key))
            {
                return Err(invalid_package(
                    &path,
                    "contribution must name its declared optional requirement",
                ));
            }
            let permissions: BTreeSet<_> = entry.permissions.iter().collect();
            if permissions.len() != entry.permissions.len()
                || permissions.iter().any(|scope| !declared_scopes.contains(*scope))
            {
                return Err(invalid_package(
                    &path,
                    "contribution uses duplicate or undeclared permission scopes",
                ));
            }
            let variant = entry.variant.as_ref().and_then(|id| variants.get(id).copied());
            if entry.execution_class() == Some(ExecutionClass::Wasm)
                && let Some(module) = entry.wasm.as_ref().or_else(|| variant.map(|variant| &variant.path))
            {
                if !module.as_str().ends_with(".wasm") || !file_table.contains_key(module) {
                    return Err(invalid_package(&path, "Wasm binding requires a declared .wasm file"));
                }
                if file_table[module].bytes > MAX_WASM_MODULE_BYTES {
                    return Err(invalid_package(&path, "Wasm module exceeds the 2 MiB limit"));
                }
            }
            check_contribution_binding(entry, variant, self.behavior.is_some(), &path)?;
            // Host modules may use data as executable configuration. Only
            // published guest decisions expose it as static catalog metadata.
            if entry.is_decision_provider()
                && (published.contains_key(&key) || requirements.get(&key).is_some_and(|r| r.owner.is_some()))
            {
                let path = format!("{path}/data");
                if let Some(data) = &entry.data {
                    let mut bounds = limits;
                    bounds.max_values = bounds.max_values.min(available_fields);
                    bounds.max_payload_bytes = (metadata_bytes.min(16 * 1024)) as u32;
                    crate::payload::check_value(data, bounds).map_err(|error| invalid_package(&path, error.message))?;
                    metadata_bytes -= serde_json::to_vec(data).expect("JSON descriptor").len();
                    charge_schema(&mut available_fields, descriptor_values(data), &path)?;
                }
                if let Some(contract) = published.get(&key) {
                    crate::compatibility::check_provider_data(entry, contract, limits)
                        .map_err(|error| invalid_package(&format!("{path}{}", error.details.path), error.message))?;
                }
            }
        }
        Ok(())
    }
}

fn check_modifier_order(entry: &Contribution, path: &str) -> ContractResult<()> {
    if entry.kind == Participation::Modify {
        if entry.stage.is_none() {
            return Err(invalid_package(path, "modifier must declare its input or output stage"));
        }
        for references in [&entry.before, &entry.after] {
            if references.len() > MAX_REGISTRATIONS {
                return Err(invalid_package(path, "modifier exceeds its ordering declaration limit"));
            }
            index_unique(path, references, |reference| &reference.implementation)?;
        }
    } else if entry.stage.is_some() || !entry.before.is_empty() || !entry.after.is_empty() {
        return Err(invalid_package(path, "only modifiers can declare ordering or a stage"));
    }
    Ok(())
}

fn check_contribution_binding(
    entry: &Contribution,
    variant: Option<&PlatformVariant>,
    has_behavior: bool,
    path: &str,
) -> ContractResult<()> {
    if entry.wasm.is_some() {
        return if entry.execution_class() == Some(ExecutionClass::Wasm)
            && entry.handler.is_none()
            && entry.variant.is_none()
            && matches!(
                entry.kind,
                Participation::Provide | Participation::Replace | Participation::Modify
            ) {
            Ok(())
        } else {
            Err(invalid_package(
                path,
                "portable Wasm decisions require a module without a handler or variant",
            ))
        };
    }
    match (entry.execution_class(), &entry.handler, variant) {
        (None, None, None)
            if entry.variant.is_none()
                && matches!(entry.kind, Participation::Contribute | Participation::Publish)
                && entry.data.is_some() => {}
        (Some(ExecutionClass::QuickJs), Some(_), None) if has_behavior && entry.variant.is_none() => {}
        (Some(ExecutionClass::Video), None, None)
            if entry.variant.is_none()
                && entry.kind == Participation::Contribute
                && entry.data.is_some()
                && entry.permissions.iter().any(|right| right.kind == PermissionKind::Gpu) => {}
        (Some(class), None, None)
            if class.uses_prepared_decision()
                && entry.variant.is_none()
                && matches!(entry.kind, Participation::Provide | Participation::Replace)
                && entry.data.is_some() => {}
        (Some(class), Some(_), Some(variant)) if class == variant.execution && !class.uses_prepared_decision() => {
            if class == ExecutionClass::NativeHelper
                && !entry
                    .permissions
                    .iter()
                    .any(|right| right.kind == PermissionKind::NativeHelper && right.scope == variant.id)
            {
                return Err(invalid_package(
                    path,
                    "native binding requires approval for its declared variant",
                ));
            }
        }
        _ => {
            return Err(invalid_package(
                path,
                "contribution requires declared data or a handler with a matching payload",
            ));
        }
    }
    Ok(())
}

fn descriptor_values(value: &Value) -> u32 {
    1 + match value {
        Value::Array(values) => values.iter().map(descriptor_values).sum::<u32>(),
        Value::Object(fields) => fields.values().map(descriptor_values).sum(),
        _ => 0,
    }
}

fn charge_schema(remaining: &mut u32, used: u32, path: &str) -> ContractResult<()> {
    *remaining = remaining
        .checked_sub(used)
        .ok_or_else(|| invalid_package(path, "package exceeds its combined schema declaration limit"))?;
    Ok(())
}

fn index_unique<'a, K: Ord, T>(
    path: &str,
    values: &'a [T],
    key: impl Fn(&'a T) -> &'a K,
) -> ContractResult<BTreeMap<&'a K, &'a T>> {
    let mut index = BTreeMap::new();
    for value in values {
        if index.insert(key(value), value).is_some() {
            return Err(invalid_package(path, "duplicate package declaration"));
        }
    }
    Ok(index)
}

/// A fully checked archive with an immutable byte snapshot and exact file index.
#[derive(Clone, Debug)]
pub struct PackageArtifact(Arc<Artifact>);

#[derive(Debug)]
struct Artifact {
    bytes: Vec<u8>,
    entries: BTreeMap<PackagePath, Range<usize>>,
    revision: PackageRevision,
}

/// Checked declarations and digest of an exact revision, without retained payload bytes.
#[derive(Clone, Debug)]
pub struct PackageRevision {
    manifest: Arc<PackageManifest>,
    digest: ContentDigest,
}

impl PackageRevision {
    pub fn manifest(&self) -> &PackageManifest {
        &self.manifest
    }

    pub fn digest(&self) -> ContentDigest {
        self.digest
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageInspection {
    pub manifest: PackageManifest,
    pub digest: ContentDigest,
    pub file_count: u16,
    pub archive_bytes: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildHeader {
    manifest: PackageManifest,
    files: Vec<BuildFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildFile {
    path: PackagePath,
    bytes: u32,
}

impl PackageArtifact {
    /// Reads the compiler's UTF-8 JSON header and its ordered binary payloads.
    /// The caller supplies file bytes, so this boundary cannot resolve author paths.
    pub fn pack_compiler_output(mut input: impl BufRead, limits: ArchiveLimits) -> ContractResult<Self> {
        limits.check()?;
        let header_limit = u64::from(limits.max_manifest_bytes) + u64::from(limits.max_files) * 512;
        let mut header = Vec::new();
        (&mut input)
            .take(header_limit + 1)
            .read_until(b'\n', &mut header)
            .map_err(|error| invalid_package("/build", format!("could not read compiler header: {error}")))?;
        if header.len() as u64 > header_limit || header.last() != Some(&b'\n') {
            return Err(invalid_package(
                "/build",
                "compiler header exceeds its limit or has no terminator",
            ));
        }
        let BuildHeader { manifest, files } = decode_document(&header, "/build")?;
        if files.len() >= limits.max_files as usize
            || files.iter().map(|file| u64::from(file.bytes)).sum::<u64>() > u64::from(limits.max_payload_bytes)
            || files
                .iter()
                .any(|file| file.path.as_str().eq_ignore_ascii_case(MANIFEST_PATH))
        {
            return Err(invalid_package(
                "/files",
                "compiler file table exceeds the archive budget or names a manifest",
            ));
        }
        archive::validate_paths(files.iter().map(|file| &file.path))?;
        let mut payloads = BTreeMap::new();
        for file in files {
            let mut bytes = vec![0; file.bytes as usize];
            input.read_exact(&mut bytes).map_err(|error| {
                invalid_package(
                    "/files",
                    format!("could not read {} from the compiler: {error}", file.path),
                )
            })?;
            payloads.insert(file.path, bytes);
        }
        if !input
            .fill_buf()
            .map_err(|error| invalid_package("/files", error.to_string()))?
            .is_empty()
        {
            return Err(invalid_package(
                "/files",
                "compiler supplied bytes beyond the file table",
            ));
        }
        Self::pack(manifest, payloads, limits)
    }

    /// Writes and reopens the deterministic package. An omitted file table is
    /// generated from the payloads. An explicit table must match exactly.
    pub fn pack(
        mut manifest: PackageManifest,
        files: BTreeMap<PackagePath, Vec<u8>>,
        limits: ArchiveLimits,
    ) -> ContractResult<Self> {
        limits.check()?;
        if files.len() >= limits.max_files as usize
            || files
                .values()
                .try_fold(0usize, |bytes, file| bytes.checked_add(file.len()))
                .is_none_or(|bytes| bytes > limits.max_payload_bytes as usize)
            || files
                .keys()
                .any(|path| path.as_str().eq_ignore_ascii_case(MANIFEST_PATH))
        {
            return Err(invalid_package(
                "/files",
                "payloads exceed the archive budget or include a manifest",
            ));
        }
        let table: Vec<_> = files
            .iter()
            .map(|(path, bytes)| PackageFile {
                path: path.clone(),
                bytes: bytes.len() as u32,
                sha256: ContentDigest::hash(bytes),
            })
            .collect();
        if !manifest.files.is_empty() {
            manifest.files.sort_by(|left, right| left.path.cmp(&right.path));
            if manifest.files != table {
                return Err(invalid_package(
                    "/files",
                    "declared file table differs from supplied payloads",
                ));
            }
        }
        manifest.files = table;
        manifest.check(SchemaLimits::default())?;
        let manifest_bytes = canonical_serialized(&manifest)?;
        let mut entries: BTreeMap<_, _> = files
            .iter()
            .map(|(path, bytes)| (path.clone(), bytes.as_slice()))
            .collect();
        entries.insert(MANIFEST_PATH.parse().expect("valid manifest path"), &manifest_bytes);
        Self::open(archive::write(&entries, limits)?, limits)
    }

    /// Reads at most the host's archive ceiling plus one byte.
    pub fn read(reader: impl Read, limits: ArchiveLimits) -> ContractResult<Self> {
        limits.check()?;
        let mut bytes = Vec::new();
        reader
            .take(u64::from(limits.max_archive_bytes) + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| invalid_package("/archive", format!("could not read archive: {error}")))?;
        Self::open(bytes, limits)
    }

    pub fn open(bytes: Vec<u8>, limits: ArchiveLimits) -> ContractResult<Self> {
        let entries = archive::read(&bytes, limits)?;
        let range = entries
            .get(MANIFEST_PATH)
            .ok_or_else(|| invalid_package("/manifest", "archive has no manifest.json"))?;
        let manifest: PackageManifest = decode_document(&bytes[range.clone()], "/manifest")?;
        manifest.check(SchemaLimits::default())?;
        if entries.len() != manifest.files.len() + 1 {
            return Err(invalid_package("/files", "archive has undeclared or missing payloads"));
        }
        for item in &manifest.files {
            let data = entries
                .get(&item.path)
                .map(|range| &bytes[range.clone()])
                .ok_or_else(|| invalid_package("/files", format!("missing payload {}", item.path)))?;
            if data.len() as u32 != item.bytes || ContentDigest::hash(data) != item.sha256 {
                return Err(invalid_package(
                    "/files",
                    format!("length or SHA-256 mismatch for {}", item.path),
                ));
            }
            if std::str::from_utf8(data).is_err() {
                if manifest.behavior.as_ref() == Some(&item.path) {
                    return Err(invalid_package("/behavior", "behavior must use UTF-8"));
                }
                if let Some(view) = manifest.views.iter().find(|view| view.module == item.path) {
                    return Err(invalid_package(
                        &format!("/views/{}", view.id),
                        "view module must use UTF-8",
                    ));
                }
            }
        }
        let digest = ContentDigest::hash(&bytes);
        Ok(Self(Arc::new(Artifact {
            bytes,
            entries,
            revision: PackageRevision {
                manifest: Arc::new(manifest),
                digest,
            },
        })))
    }

    pub fn manifest(&self) -> &PackageManifest {
        self.0.revision.manifest()
    }

    pub fn digest(&self) -> ContentDigest {
        self.0.revision.digest()
    }

    pub fn revision(&self) -> PackageRevision {
        self.0.revision.clone()
    }

    pub fn archive_bytes(&self) -> &[u8] {
        &self.0.bytes
    }

    /// Reads one bounded data file with the same duplicate-key rejection as the manifest.
    pub fn json_file<T: serde::de::DeserializeOwned>(&self, path: &PackagePath, max_bytes: usize) -> ContractResult<T> {
        let bytes = self
            .file(path.as_str())
            .filter(|bytes| bytes.len() <= max_bytes)
            .ok_or_else(|| invalid_package(path.as_str(), "missing or oversized package data file"))?;
        decode_bounded_json(bytes, 32, max_bytes.max(1))
            .and_then(serde_json::from_value)
            .map_err(|error| invalid_package(path.as_str(), format!("invalid package data file: {error}")))
    }

    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.0.entries.get(path).map(|range| &self.0.bytes[range.clone()])
    }

    /// Returns the optional bounded author map from the same package as the bundle.
    pub fn bundle_source_map(&self, path: &PackagePath) -> Option<&[u8]> {
        self.file(&format!("{path}.map"))
            .filter(|map| map.len() <= crate::MAX_BUNDLE_SOURCE_MAP_BYTES)
    }

    pub fn inspection(&self) -> PackageInspection {
        PackageInspection {
            manifest: self.manifest().clone(),
            digest: self.digest(),
            file_count: self.0.entries.len() as u16,
            archive_bytes: self.0.bytes.len() as u32,
        }
    }
}

pub(crate) fn decode_document<T: serde::de::DeserializeOwned>(bytes: &[u8], path: &str) -> ContractResult<T> {
    decode_bounded_json(bytes, 64, 128 * 1024)
        .and_then(serde_json::from_value)
        .map_err(|error| invalid_package(path, error.to_string()))
}

pub(crate) fn invalid_package(path: &str, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Inspect, DiagnosticCode::InvalidPackage, message).at(path))
}
