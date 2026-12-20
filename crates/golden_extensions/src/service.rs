use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ContractKey, ContractResult, ExecutionClass, FeatureBudget, LocalId, Namespace, PackageId, Schema, SchemaDocument,
    SchemaLimits, WireCounter, diagnostic::invalid_contract, native_helper::MAX_NATIVE_FRAME_BYTES,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ServiceEffect {
    ReadOnly,
    /// May change a resource explicitly selected by a trusted local caller.
    LocalResource,
    /// May invoke one project command explicitly selected by the trusted local caller.
    ProjectCommand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ServiceCancellation {
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ServiceExecution {
    #[default]
    QuickJs,
    NativeHelper,
}

impl ServiceExecution {
    fn is_quick_js(&self) -> bool {
        *self == Self::QuickJs
    }

    pub fn class(self) -> ExecutionClass {
        match self {
            Self::QuickJs => ExecutionClass::QuickJs,
            Self::NativeHelper => ExecutionClass::NativeHelper,
        }
    }
}

/// A checked service method. `scope` names the caller's Service permission.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceMethod {
    pub id: LocalId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub handler: Option<LocalId>,
    pub input: SchemaDocument,
    pub output: SchemaDocument,
    pub budget: FeatureBudget,
    pub scope: LocalId,
}

/// One device or service event emitted by an approved native publisher.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeServiceEvent {
    pub id: LocalId,
    pub scope: LocalId,
    pub payload: SchemaDocument,
    pub max_bytes: u32,
}

// Room for the bounded route key, request ID, deadline and response envelope.
pub const NATIVE_SERVICE_ENVELOPE_BYTES: u32 = 1024;
const MAX_NATIVE_SERVICE_PAYLOAD: u32 = MAX_NATIVE_FRAME_BYTES - NATIVE_SERVICE_ENVELOPE_BYTES;

/// A package-owned service. Methods run in the publishing generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceDescriptor {
    pub owner: PackageId,
    pub key: ContractKey,
    pub minor: u32,
    pub effect: ServiceEffect,
    pub cancellation: ServiceCancellation,
    pub methods: Vec<ServiceMethod>,
    #[serde(default, skip_serializing_if = "ServiceExecution::is_quick_js")]
    #[ts(as = "Option<ServiceExecution>", optional)]
    pub execution: ServiceExecution,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<NativeServiceEvent>>", optional)]
    pub events: Vec<NativeServiceEvent>,
}

impl ServiceDescriptor {
    pub fn method(&self, id: &LocalId) -> Option<&ServiceMethod> {
        self.methods.iter().find(|method| &method.id == id)
    }

    pub(crate) fn checked_fields(&self, limits: SchemaLimits) -> ContractResult<u32> {
        let native = self.execution == ServiceExecution::NativeHelper;
        if native && self.effect != ServiceEffect::ReadOnly {
            return Err(invalid_contract("/effect", "local effects require a QuickJS service"));
        }
        if !Namespace::from(self.owner.clone()).owns(self.key.id())
            || (self.methods.is_empty() && self.events.is_empty())
            || (!native && !self.events.is_empty())
        {
            return Err(invalid_contract(
                "",
                "service needs an owned key and at least one method or native event",
            ));
        }
        let mut fields = 0;
        let mut ids = BTreeSet::new();
        for method in &self.methods {
            let path = format!("/methods/{}", method.id);
            if !ids.insert(&method.id) {
                return Err(invalid_contract(&path, "duplicate service method"));
            }
            if method.handler.is_some() == native {
                return Err(invalid_contract(
                    &path,
                    "only QuickJS service methods require a handler name",
                ));
            }
            method.budget.check(limits).map_err(|mut error| {
                error.details.path.insert_str(0, &path);
                error
            })?;
            if native
                && (method.budget.max_input_bytes > MAX_NATIVE_SERVICE_PAYLOAD
                    || method.budget.max_output_bytes > MAX_NATIVE_SERVICE_PAYLOAD)
            {
                return Err(invalid_contract(
                    &path,
                    "service budget exceeds the native control frame",
                ));
            }
            for (field, schema) in [("input", &method.input), ("output", &method.output)] {
                let path = format!("{path}/{field}");
                fields += checked_service_schema(schema, limits, &path)?;
                if fields > limits.max_schema_fields {
                    return Err(invalid_contract(
                        &path,
                        "service exceeds the combined schema declaration limit",
                    ));
                }
            }
        }
        ids.clear();
        for event in &self.events {
            let path = format!("/events/{}", event.id);
            if !ids.insert(&event.id) {
                return Err(invalid_contract(&path, "duplicate native service event"));
            }
            if !(1..=limits.max_payload_bytes.min(MAX_NATIVE_SERVICE_PAYLOAD)).contains(&event.max_bytes) {
                return Err(invalid_contract(
                    &path,
                    "native event budget exceeds the supported payload limit",
                ));
            }
            fields += checked_service_schema(&event.payload, limits, &path)?;
            if fields > limits.max_schema_fields {
                return Err(invalid_contract(
                    &path,
                    "service exceeds the combined schema declaration limit",
                ));
            }
        }
        Ok(fields)
    }
}

/// The caller declares the exact publisher, compatible version, and methods it uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceRequirement {
    pub owner: PackageId,
    pub key: ContractKey,
    #[serde(default)]
    pub min_minor: u32,
    #[serde(default)]
    pub optional: bool,
    pub methods: BTreeSet<LocalId>,
}

/// A checked method's availability in one consumer generation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceAvailability {
    pub key: ContractKey,
    pub method: LocalId,
    pub status: ServiceAvailabilityStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ServiceAvailabilityStatus {
    Available { generation: WireCounter },
    Unavailable,
    PermissionDenied,
}

fn checked_service_schema(schema: &SchemaDocument, limits: SchemaLimits, path: &str) -> ContractResult<u32> {
    if schema.packed_layout().is_some() {
        return Err(invalid_contract(path, "services require structured payloads"));
    }
    let fields = schema.checked_fields(limits).map_err(|mut error| {
        error.details.path.insert_str(0, path);
        error
    })?;
    if carries_authority(&schema.root) || schema.definitions.iter().any(|entry| carries_authority(&entry.schema)) {
        return Err(invalid_contract(
            path,
            "service schemas cannot carry references or resources",
        ));
    }
    Ok(fields)
}

fn carries_authority(schema: &Schema) -> bool {
    match schema {
        Schema::Reference { .. } | Schema::Resource { .. } => true,
        Schema::Record { fields } => fields.iter().any(|field| carries_authority(&field.schema)),
        Schema::TaggedUnion { variants, .. } => variants
            .iter()
            .flat_map(|variant| &variant.fields)
            .any(|field| carries_authority(&field.schema)),
        Schema::List { item, .. } => carries_authority(item),
        _ => false,
    }
}
