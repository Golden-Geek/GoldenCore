use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ArchiveLimits, ContentDigest, ContractId, ContractKey, ContractResult, LocalId, MAX_PACKED_BYTES, Namespace,
    QualifiedId, SchemaDocument, SchemaLimits, canonical::canonical_serialized, diagnostic::invalid_contract,
};

pub const SDK_ABI: u32 = 1;
pub const MAX_REGISTRATIONS: usize = 256;
pub const MAX_INVOCATION_MS: u32 = 2_000;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractRequirement {
    pub id: ContractId,
    pub major: NonZeroU32,
    #[serde(default)]
    pub min_minor: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum Participation {
    Contribute,
    Observe,
    Modify,
    Provide,
    Replace,
    Publish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum Cardinality {
    Single,
    Multiple,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum SelectionScope {
    None,
    Project,
    Item,
    Editor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionClass {
    Rust,
    QuickJs,
    Wasm,
    Video,
    Audio,
    Timeline,
    Graph,
    NativeHelper,
}

impl ExecutionClass {
    /// Guest execution classes with structured schema payloads.
    pub fn uses_guest_wire(self) -> bool {
        matches!(self, Self::QuickJs | Self::Wasm)
    }

    /// Module decisions admitted from portable data and evaluated by native code.
    pub fn uses_prepared_decision(self) -> bool {
        matches!(self, Self::Audio | Self::Timeline | Self::Graph)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeatureBudget {
    pub max_input_bytes: u32,
    pub max_output_bytes: u32,
    pub timeout_ms: u32,
}

impl FeatureBudget {
    pub(crate) fn check(&self, limits: SchemaLimits) -> ContractResult<()> {
        self.check_directions(limits.max_payload_bytes, limits.max_payload_bytes)
    }

    fn check_directions(&self, input_limit: u32, output_limit: u32) -> ContractResult<()> {
        if !(1..=input_limit).contains(&self.max_input_bytes)
            || !(1..=output_limit).contains(&self.max_output_bytes)
            || !(1..=MAX_INVOCATION_MS).contains(&self.timeout_ms)
        {
            return Err(invalid_contract(
                "/budget",
                "budget is outside the supported request limits",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum PermissionKind {
    ProjectRead,
    ProjectObserve,
    ProjectWrite,
    NodeAttach,
    Command,
    Service,
    Event,
    AutonomousBehavior,
    File,
    Network,
    /// Send prompts to the host's configured provider on an explicit local action.
    AiGeneration,
    Device,
    Gpu,
    SharedStream,
    ExternalHandle,
    NativeHelper,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionNeed {
    pub kind: PermissionKind,
    /// Scope declared by the feature owner. Local grants are absent from this descriptor.
    pub scope: LocalId,
    pub required: bool,
}

/// Policy for an unavailable implementation before dispatch. Failed invocations
/// return their own error and are never replayed through another implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum FallbackPolicy {
    RejectInvocation,
    UseBuiltIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum PreparationPolicy {
    Direct,
    Prepare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum RetirementPolicy {
    Cancel,
    DrainSubmitted,
}

/// Serializable feature semantics. Typed Rust adapters and guest bindings live
/// alongside the checked descriptor in the runtime registry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractDescriptor {
    pub owner: Namespace,
    pub key: ContractKey,
    pub minor: u32,
    pub documentation: String,
    pub input: SchemaDocument,
    pub output: SchemaDocument,
    #[serde(default)]
    pub contribution: Option<SchemaDocument>,
    pub participation: BTreeSet<Participation>,
    pub cardinality: Cardinality,
    pub selection: SelectionScope,
    pub classes: BTreeSet<ExecutionClass>,
    pub budget: FeatureBudget,
    pub permissions: Vec<PermissionNeed>,
    #[serde(default)]
    pub default_implementation: Option<QualifiedId>,
    pub fallback: FallbackPolicy,
    pub preparation: PreparationPolicy,
    pub retirement: RetirementPolicy,
}

impl ContractDescriptor {
    pub fn check(&self, limits: SchemaLimits) -> ContractResult<()> {
        self.checked_fields(limits).map(|_| ())
    }

    pub(crate) fn checked_fields(&self, limits: SchemaLimits) -> ContractResult<u32> {
        self.check_fields(limits).map_err(|mut diagnostic| {
            diagnostic.owner = Some(self.owner.clone());
            diagnostic.declaration = Some(self.key.to_string());
            diagnostic
        })
    }

    fn check_fields(&self, limits: SchemaLimits) -> ContractResult<u32> {
        limits.check()?;
        if !self.owner.owns(self.key.id()) {
            return Err(invalid_contract(
                "/key",
                "contract ID is outside its declared owner's namespace",
            ));
        }
        check_text("/documentation", &self.documentation, 8192)?;
        if self.participation.is_empty() || self.classes.is_empty() {
            return Err(invalid_contract(
                "",
                "contract requires a participation mode and an execution class",
            ));
        }
        if matches!(self.fallback, FallbackPolicy::UseBuiltIn) && !self.allows_builtin_fallback() {
            return Err(invalid_contract(
                "/fallback",
                "built-in fallback requires a selected pure decision with an explicit default implementation",
            ));
        }
        if self
            .default_implementation
            .as_ref()
            .is_some_and(|id| !self.owner.contains(id.owner()))
        {
            return Err(invalid_contract(
                "/defaultImplementation",
                "the default implementation must belong to the contract owner",
            ));
        }
        let packed_input = self.input.packed_layout();
        let packed_output = self.output.packed_layout();
        if packed_input.is_some() || packed_output.is_some() {
            if !self.classes.contains(&ExecutionClass::Wasm)
                || !self
                    .classes
                    .iter()
                    .all(|class| matches!(class, ExecutionClass::Wasm | ExecutionClass::Rust))
                || self.cardinality != Cardinality::Single
                || !self
                    .participation
                    .iter()
                    .all(|mode| matches!(mode, Participation::Provide | Participation::Replace))
            {
                return Err(invalid_contract(
                    "/classes",
                    "packed arrays require a single Wasm decision",
                ));
            }
        }
        if self
            .contribution
            .as_ref()
            .is_some_and(|schema| schema.packed_layout().is_some())
        {
            return Err(invalid_contract(
                "/contribution",
                "packed arrays are supported only in decision payloads",
            ));
        }
        self.budget.check_directions(
            packed_input.map_or(limits.max_payload_bytes, |_| MAX_PACKED_BYTES),
            packed_output.map_or(limits.max_payload_bytes, |_| MAX_PACKED_BYTES),
        )?;
        for (field, layout, budget) in [
            ("input", packed_input, self.budget.max_input_bytes),
            ("output", packed_output, self.budget.max_output_bytes),
        ] {
            if let Some(layout) = layout
                && u64::from(layout.max_items) * layout.element.width() as u64 > u64::from(budget)
            {
                return Err(invalid_contract(
                    &format!("/{field}"),
                    "packed array bound exceeds the feature byte budget",
                ));
            }
        }
        if self.permissions.len() > MAX_REGISTRATIONS {
            return Err(invalid_contract(
                "/permissions",
                "too many feature permission declarations",
            ));
        }
        let mut permissions = BTreeSet::new();
        for need in &self.permissions {
            if !permissions.insert((need.kind, &need.scope)) {
                return Err(invalid_contract("/permissions", "duplicate scoped feature permission"));
            }
        }
        let mut remaining = limits.max_schema_fields;
        for (field, schema) in [
            ("input", Some(&self.input)),
            ("output", Some(&self.output)),
            ("contribution", self.contribution.as_ref()),
        ] {
            if let Some(schema) = schema {
                let used = schema.checked_fields(limits).map_err(|mut diagnostic| {
                    diagnostic.details.path.insert_str(0, &format!("/{field}"));
                    diagnostic
                })?;
                remaining = remaining.checked_sub(used).ok_or_else(|| {
                    invalid_contract(
                        &format!("/{field}"),
                        "contract exceeds the combined schema declaration limit",
                    )
                })?;
            }
        }
        Ok(limits.max_schema_fields - remaining)
    }

    pub fn satisfies(&self, requirement: &ContractRequirement) -> bool {
        self.key.id() == &requirement.id && self.key.major() == requirement.major && self.minor >= requirement.min_minor
    }

    pub(crate) fn allows_builtin_fallback(&self) -> bool {
        self.fallback == FallbackPolicy::UseBuiltIn
            && self.default_implementation.is_some()
            && self.selection != SelectionScope::None
            && self.cardinality == Cardinality::Single
            && !self.classes.contains(&ExecutionClass::NativeHelper)
            && self
                .participation
                .iter()
                .any(|mode| matches!(mode, Participation::Provide | Participation::Replace))
            && self
                .permissions
                .iter()
                .all(|need| matches!(need.kind, PermissionKind::ProjectRead | PermissionKind::ProjectObserve))
    }

    pub fn canonical_bytes(&self) -> ContractResult<Vec<u8>> {
        self.check(SchemaLimits::default())?;
        canonical_serialized(self)
    }

    pub fn digest(&self) -> ContractResult<ContentDigest> {
        Ok(ContentDigest::hash(&self.canonical_bytes()?))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ContractAvailability {
    Available,
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostContract {
    pub descriptor: ContractDescriptor,
    pub availability: ContractAvailability,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostPlatform {
    pub os: LocalId,
    pub arch: LocalId,
}

/// Offline description of a host build. Runtime routes, grants and project
/// state never enter this export.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostDescription {
    pub sdk_abi: u32,
    pub id: Namespace,
    pub build: String,
    pub classes: BTreeSet<ExecutionClass>,
    #[serde(default)]
    pub platform: Option<HostPlatform>,
    #[serde(default)]
    pub limits: SchemaLimits,
    #[serde(default)]
    pub archive_limits: ArchiveLimits,
    pub contracts: Vec<HostContract>,
}

impl HostDescription {
    pub fn check(&self) -> ContractResult<()> {
        self.limits.check()?;
        self.archive_limits.check()?;
        check_text("/build", &self.build, 256)?;
        if self.sdk_abi != SDK_ABI {
            return Err(invalid_contract("/sdkAbi", "unsupported extension SDK ABI"));
        }
        if self.contracts.len() > MAX_REGISTRATIONS {
            return Err(invalid_contract("/contracts", "too many advertised contracts"));
        }
        let contracts = self.sorted_contracts();
        let mut owners = BTreeMap::new();
        let mut keys = BTreeSet::new();
        for contract in contracts {
            let descriptor = &contract.descriptor;
            descriptor.check(self.limits)?;
            if owners
                .insert(descriptor.key.id(), &descriptor.owner)
                .is_some_and(|owner| owner != &descriptor.owner)
            {
                return Err(invalid_contract(
                    "/contracts",
                    format!("conflicting owners for {}", descriptor.key.id()),
                ));
            }
            if !keys.insert(&descriptor.key) {
                return Err(invalid_contract(
                    "/contracts",
                    format!("duplicate contract {}", descriptor.key),
                ));
            }
            match &contract.availability {
                ContractAvailability::Available if !descriptor.classes.is_subset(&self.classes) => {
                    return Err(invalid_contract(
                        "/contracts",
                        format!("{} advertises an unsupported execution class", descriptor.key),
                    ));
                }
                ContractAvailability::Unavailable { reason } => {
                    check_text("/contracts/availability/reason", reason, 2048)?
                }
                ContractAvailability::Available => {}
            }
        }
        Ok(())
    }

    fn sorted_contracts(&self) -> Vec<&HostContract> {
        let mut by_key: Vec<_> = self.contracts.iter().collect();
        by_key.sort_unstable_by(|a, b| a.descriptor.key.cmp(&b.descriptor.key));
        by_key
    }

    pub fn canonical_bytes(&self) -> ContractResult<Vec<u8>> {
        self.check()?;
        let mut export = self.clone();
        export
            .contracts
            .sort_unstable_by(|a, b| a.descriptor.key.cmp(&b.descriptor.key));
        canonical_serialized(&export)
    }

    pub fn digest(&self) -> ContractResult<ContentDigest> {
        Ok(ContentDigest::hash(&self.canonical_bytes()?))
    }
}

fn check_text(path: &str, text: &str, limit: usize) -> ContractResult<()> {
    if text.trim().is_empty() || text.len() > limit {
        return Err(invalid_contract(path, "required text is empty or over its byte limit"));
    }
    Ok(())
}
