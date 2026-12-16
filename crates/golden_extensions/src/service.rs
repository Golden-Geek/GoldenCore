use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ContractKey, ContractResult, FeatureBudget, LocalId, Namespace, PackageId, Schema, SchemaDocument, SchemaLimits,
    WireCounter, diagnostic::invalid_contract,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ServiceEffect {
    ReadOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ServiceCancellation {
    Cancel,
}

/// A checked QuickJS service method. `scope` names the caller's Service permission.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceMethod {
    pub id: LocalId,
    pub handler: LocalId,
    pub input: SchemaDocument,
    pub output: SchemaDocument,
    pub budget: FeatureBudget,
    pub scope: LocalId,
}

/// A package-owned read-only data service. Methods run in the publishing generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceDescriptor {
    pub owner: PackageId,
    pub key: ContractKey,
    pub minor: u32,
    pub effect: ServiceEffect,
    pub cancellation: ServiceCancellation,
    pub methods: Vec<ServiceMethod>,
}

impl ServiceDescriptor {
    pub fn method(&self, id: &LocalId) -> Option<&ServiceMethod> {
        self.methods.iter().find(|method| &method.id == id)
    }

    pub(crate) fn checked_fields(&self, limits: SchemaLimits) -> ContractResult<u32> {
        if !Namespace::from(self.owner.clone()).owns(self.key.id()) || self.methods.is_empty() {
            return Err(invalid_contract(
                "",
                "service needs a key in its owner's namespace and at least one method",
            ));
        }
        let mut fields = 0;
        let mut ids = BTreeSet::new();
        for method in &self.methods {
            let path = format!("/methods/{}", method.id);
            if !ids.insert(&method.id) {
                return Err(invalid_contract(&path, "duplicate service method"));
            }
            method.budget.check(limits).map_err(|mut error| {
                error.details.path.insert_str(0, &path);
                error
            })?;
            for (field, schema) in [("input", &method.input), ("output", &method.output)] {
                let path = format!("{path}/{field}");
                if schema.packed_layout().is_some() {
                    return Err(invalid_contract(&path, "service methods require structured payloads"));
                }
                let count = schema.checked_fields(limits).map_err(|mut error| {
                    error.details.path.insert_str(0, &path);
                    error
                })?;
                if carries_authority(&schema.root)
                    || schema.definitions.iter().any(|entry| carries_authority(&entry.schema))
                {
                    return Err(invalid_contract(
                        &path,
                        "read-only service schemas cannot carry references or resources",
                    ));
                }
                fields += count;
                if fields > limits.max_schema_fields {
                    return Err(invalid_contract(
                        &path,
                        "service exceeds the combined schema declaration limit",
                    ));
                }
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
