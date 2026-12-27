use std::{collections::BTreeSet, num::NonZeroU32};

use golden_parameters::{
    ParamValue, ParameterConstraintPolicy, ParameterConstraints, ParameterEnumDomainPolicy, RangeConstraint,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ContentDigest, ContractResult, LocalId, QualifiedId, SchemaLimits,
    canonical::canonical_serialized,
    diagnostic::{child_path, invalid_contract},
};

/// Maximum number of parent row edges in an authored collection.
pub const MAX_AUTHORED_ROW_DEPTH: u8 = 32;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthoredType {
    pub id: QualifiedId,
    pub schema: NonZeroU32,
    pub label: String,
    #[serde(default)]
    pub help: String,
    pub fields: Vec<AuthoredField>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthoredField {
    pub id: LocalId,
    pub label: String,
    #[serde(default)]
    pub help: String,
    #[serde(default = "required_default")]
    pub required: bool,
    /// An optional parameter or organizational parameter folder for previously saved instances.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compatible_addition: Option<bool>,
    pub definition: AuthoredDefinition,
}

const fn required_default() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AuthoredDefinition {
    Parameter {
        default: ParamValue,
        #[serde(default)]
        constraints: ParameterConstraints,
    },
    /// A native Golden curve. Its keys, easing and range are editable project data.
    Curve {
        #[serde(default)]
        can_be_disabled: bool,
        enabled: bool,
    },
    Folder {
        #[serde(default)]
        can_be_disabled: bool,
        fields: Vec<AuthoredField>,
    },
    Collection {
        #[serde(default)]
        min_rows: u32,
        max_rows: u32,
        /// New collections start at this count, independently of the deletion floor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        initial_rows: Option<u32>,
        /// Each item uses the standard enabled state when opted in.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        row_can_be_disabled: Option<bool>,
        /// Allow rows under this many organizational folders, sharing one collection budget.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        folder_depth: Option<u8>,
        /// Allow authored rows to parent other rows from this collection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        row_depth: Option<u8>,
        fields: Vec<AuthoredField>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthoredTypeIdentity {
    pub id: QualifiedId,
    pub schema: NonZeroU32,
    pub fingerprint: ContentDigest,
}

impl AuthoredType {
    pub fn identity(&self) -> ContractResult<AuthoredTypeIdentity> {
        Ok(AuthoredTypeIdentity {
            id: self.id.clone(),
            schema: self.schema,
            fingerprint: self.fingerprint()?,
        })
    }

    pub fn fingerprint(&self) -> ContractResult<ContentDigest> {
        let mut count = SchemaLimits::MAXIMUM.max_schema_fields;
        let fields = structural_fields(
            &self.fields,
            "/fields",
            1,
            SchemaLimits::MAXIMUM.max_schema_depth,
            &mut count,
        )?;
        check_materialized_size(&self.fields, SchemaLimits::MAXIMUM.max_authored_nodes)?;
        Ok(ContentDigest::hash(&canonical_serialized(&fields)?))
    }

    pub(crate) fn checked_fields(&self, limits: SchemaLimits) -> ContractResult<u32> {
        let mut count = limits.max_schema_fields;
        structural_fields(&self.fields, "/fields", 1, limits.max_schema_depth, &mut count)?;
        check_materialized_size(&self.fields, limits.max_authored_nodes)?;
        Ok(limits.max_schema_fields - count)
    }
}

fn check_materialized_size(fields: &[AuthoredField], limit: u32) -> ContractResult<()> {
    fn size(fields: &[AuthoredField]) -> u64 {
        fields.iter().fold(0u64, |total, field| {
            let children = match &field.definition {
                AuthoredDefinition::Parameter { .. } | AuthoredDefinition::Curve { .. } => 0,
                AuthoredDefinition::Folder { fields, .. } => size(fields),
                AuthoredDefinition::Collection {
                    max_rows,
                    fields,
                    folder_depth,
                    ..
                } => {
                    let overhead = 1 + u64::from(folder_depth.unwrap_or_default());
                    u64::from(*max_rows).saturating_mul(overhead.saturating_add(size(fields)))
                }
            };
            total.saturating_add(1).saturating_add(children)
        })
    }
    if size(fields) >= u64::from(limit) {
        return Err(invalid_contract(
            "/fields",
            "expanded authored tree exceeds the host node budget",
        ));
    }
    Ok(())
}

#[derive(Serialize)]
struct StructuralField<'a> {
    id: &'a LocalId,
    required: bool,
    definition: StructuralDefinition<'a>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum StructuralDefinition<'a> {
    Parameter {
        default: ParamValue,
        constraints: ParameterConstraints,
    },
    Curve {
        can_be_disabled: bool,
        enabled: bool,
    },
    Folder {
        can_be_disabled: bool,
        fields: Vec<StructuralField<'a>>,
    },
    Collection {
        min_rows: u32,
        max_rows: u32,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        row_can_be_disabled: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        folder_depth: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        row_depth: Option<u8>,
        fields: Vec<StructuralField<'a>>,
    },
}

fn structural_fields<'a>(
    fields: &'a [AuthoredField],
    path: &str,
    depth: u8,
    max_depth: u8,
    remaining: &mut u32,
) -> ContractResult<Vec<StructuralField<'a>>> {
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    if depth > max_depth {
        return Err(invalid_contract(path, "authored type exceeds its nesting limit"));
    }
    charge(path, remaining, fields.len())?;
    let mut ids = BTreeSet::new();
    let mut additions = false;
    fields
        .iter()
        .map(|field| {
            let path = child_path(path, field.id.as_str());
            let addition = field.compatible_addition == Some(true);
            if addition && (field.required || !compatible_settings_tree(&field.definition)) || additions && !addition {
                return Err(invalid_contract(
                    &path,
                    "compatible additions must be trailing optional parameters or organizational parameter folders",
                ));
            }
            additions |= addition;
            if !ids.insert(&field.id) {
                return Err(invalid_contract(&path, "duplicate authored declaration ID"));
            }
            let definition = match &field.definition {
                AuthoredDefinition::Curve {
                    can_be_disabled,
                    enabled,
                } => {
                    if !enabled && !can_be_disabled {
                        return Err(invalid_contract(&path, "a disabled curve must allow enablement"));
                    }
                    StructuralDefinition::Curve {
                        can_be_disabled: *can_be_disabled,
                        enabled: *enabled,
                    }
                }
                AuthoredDefinition::Folder {
                    can_be_disabled,
                    fields,
                } => StructuralDefinition::Folder {
                    can_be_disabled: *can_be_disabled,
                    fields: structural_fields(fields, &path, depth + 1, max_depth, remaining)?,
                },
                AuthoredDefinition::Collection {
                    min_rows,
                    max_rows,
                    initial_rows,
                    row_can_be_disabled,
                    folder_depth,
                    row_depth,
                    fields,
                } => {
                    if *max_rows == 0 || min_rows > max_rows {
                        return Err(invalid_contract(
                            &path,
                            "collection requires ordered row bounds and a positive maximum",
                        ));
                    }
                    if initial_rows.is_some_and(|count| count < *min_rows || count > *max_rows) {
                        return Err(invalid_contract(
                            &path,
                            "initial row count must be within the collection bounds",
                        ));
                    }
                    if folder_depth.is_some_and(|levels| {
                        *min_rows != 0 || levels == 0 || depth.saturating_add(levels) >= max_depth
                    }) {
                        return Err(invalid_contract(
                            &path,
                            "row folders require zero minimum and a positive depth within the schema nesting limit",
                        ));
                    }
                    if row_depth.is_some_and(|levels| {
                        folder_depth.is_some() || *min_rows != 0 || !(1..=MAX_AUTHORED_ROW_DEPTH).contains(&levels)
                    }) {
                        return Err(invalid_contract(
                            &path,
                            "nested rows require zero minimum, no row folders, and a depth of 1 through 32",
                        ));
                    }
                    // The initial count affects creation only. Existing projects keep their rows.
                    StructuralDefinition::Collection {
                        min_rows: *min_rows,
                        max_rows: *max_rows,
                        row_can_be_disabled: row_can_be_disabled.unwrap_or(false),
                        folder_depth: *folder_depth,
                        row_depth: *row_depth,
                        fields: structural_fields(
                            fields,
                            &path,
                            depth + 1 + folder_depth.unwrap_or_default(),
                            max_depth,
                            remaining,
                        )?,
                    }
                }
                AuthoredDefinition::Parameter { default, constraints } => {
                    charge(&path, remaining, constraints.enum_options.len())?;
                    check_parameter(default, constraints, &path)?;
                    StructuralDefinition::Parameter {
                        default: semantic_value(default),
                        constraints: semantic_constraints(constraints),
                    }
                }
            };
            Ok((!addition).then_some(StructuralField {
                id: &field.id,
                required: field.required,
                definition,
            }))
        })
        .filter_map(Result::transpose)
        .collect()
}

fn compatible_settings_tree(definition: &AuthoredDefinition) -> bool {
    match definition {
        AuthoredDefinition::Parameter { .. } => true,
        AuthoredDefinition::Folder {
            can_be_disabled: false,
            fields,
        } => !fields.is_empty() && fields.iter().all(|field| compatible_settings_tree(&field.definition)),
        _ => false,
    }
}

fn charge(path: &str, remaining: &mut u32, count: usize) -> ContractResult<()> {
    *remaining = u32::try_from(count)
        .ok()
        .and_then(|count| remaining.checked_sub(count))
        .ok_or_else(|| invalid_contract(path, "authored type exceeds its declaration limit"))?;
    Ok(())
}

fn check_parameter(default: &ParamValue, constraints: &ParameterConstraints, path: &str) -> ContractResult<()> {
    if constraints.step.is_some_and(|n| !n.is_finite() || n <= 0.0)
        || constraints.step_base.is_some_and(|n| !n.is_finite())
    {
        return Err(invalid_contract(path, "invalid parameter step or step base"));
    }
    let finite = match &constraints.range {
        Some(RangeConstraint::Uniform { min, max }) => min.iter().chain(max).all(|n| n.is_finite()),
        Some(RangeConstraint::Components { min, max }) => min.iter().chain(max).flatten().all(|n| n.is_finite()),
        None => true,
    };
    if !finite {
        return Err(invalid_contract(path, "range bounds must be finite"));
    }
    let mut keys = BTreeSet::new();
    for option in &constraints.enum_options {
        if option.variant_id.is_empty()
            || !option.value.has_only_finite_numbers()
            || !keys.insert(option.variant_id.as_str())
        {
            return Err(invalid_contract(
                path,
                "parameter enum options require unique keys and finite values",
            ));
        }
    }
    let mut exact = constraints.clone();
    exact.policy = ParameterConstraintPolicy::Reject;
    let checked = exact
        .normalize_ref(default)
        .map_err(|reason| invalid_contract(path, reason))?;
    if checked.as_ref() != default {
        return Err(invalid_contract(path, "parameter default would require normalization"));
    }
    Ok(())
}

fn semantic_value(value: &ParamValue) -> ParamValue {
    let mut value = value.clone();
    if let ParamValue::Reference(reference) = &mut value {
        reference.cached_name = None;
        reference.cached_id = None;
    }
    value
}

fn semantic_constraints(constraints: &ParameterConstraints) -> ParameterConstraints {
    let mut semantic = constraints.clone();
    semantic.reference.default_search_filter = None;
    if semantic.enum_domain == Some(ParameterEnumDomainPolicy::Closed) {
        semantic.enum_domain = None;
    }
    semantic.enum_options = semantic
        .enum_options
        .iter()
        .cloned()
        .map(|mut option| {
            option.label.clear();
            option.tags.clear();
            option.ordering = None;
            option.value = semantic_value(&option.value);
            option
        })
        .collect();
    semantic
}

/// Checks live field constraints by the same rules as the authored schema fingerprint.
pub fn authored_constraints_match(left: &ParameterConstraints, right: &ParameterConstraints) -> bool {
    left == right || semantic_constraints(left) == semantic_constraints(right)
}
