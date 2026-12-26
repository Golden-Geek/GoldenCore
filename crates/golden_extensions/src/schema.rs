use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use ts_rs::TS;
use uuid::Uuid;

use crate::{
    ContractResult, LocalId, MAX_PACKED_BYTES, PackedScalar, QualifiedId,
    canonical_json::MAX_SAFE_INTEGER,
    diagnostic::{child_path, invalid_contract, invalid_payload},
    packed::PackedLayout,
    payload,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SchemaLimits {
    pub max_schema_depth: u8,
    pub max_schema_fields: u32,
    /// Root and descendants when all authored collections reach their declared capacity.
    pub max_authored_nodes: u32,
    pub max_value_depth: u8,
    pub max_values: u32,
    pub max_payload_bytes: u32,
}

impl SchemaLimits {
    pub const MAXIMUM: Self = Self {
        max_schema_depth: 12,
        max_schema_fields: 8_192,
        max_authored_nodes: 65_536,
        max_value_depth: 16,
        // Every JSON value takes at least one byte. By default the byte budget
        // alone bounds cardinality. A caller can still opt into a tighter cap.
        max_values: u32::MAX,
        max_payload_bytes: 256 * 1024,
    };

    pub(crate) fn check(self) -> ContractResult<()> {
        let max = Self::MAXIMUM;
        for (field, value, limit) in [
            (
                "maxSchemaDepth",
                u32::from(self.max_schema_depth),
                u32::from(max.max_schema_depth),
            ),
            ("maxSchemaFields", self.max_schema_fields, max.max_schema_fields),
            ("maxAuthoredNodes", self.max_authored_nodes, max.max_authored_nodes),
            (
                "maxValueDepth",
                u32::from(self.max_value_depth),
                u32::from(max.max_value_depth),
            ),
            ("maxValues", self.max_values, max.max_values),
            ("maxPayloadBytes", self.max_payload_bytes, max.max_payload_bytes),
        ] {
            if !(1..=limit).contains(&value) {
                return Err(invalid_contract(
                    &child_path("/limits", field),
                    format!("limit must be in 1..={limit}"),
                ));
            }
        }
        Ok(())
    }
}

impl Default for SchemaLimits {
    fn default() -> Self {
        Self::MAXIMUM
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Schema {
    Boolean,
    Integer {
        min: i64,
        max: i64,
    },
    Number {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    String {
        max_bytes: u32,
    },
    Enum {
        keys: Vec<LocalId>,
    },
    Uuid,
    Reference {
        #[serde(default)]
        target_type: Option<QualifiedId>,
    },
    Resource {
        class: LocalId,
    },
    Record {
        fields: Vec<Field>,
    },
    TaggedUnion {
        tag: String,
        variants: Vec<TaggedVariant>,
    },
    List {
        #[serde(default)]
        min_items: u32,
        max_items: u32,
        item: Box<Schema>,
    },
    /// Root-only Wasm array whose elements have a fixed little-endian representation.
    PackedArray {
        element: PackedScalar,
        #[serde(default)]
        min_items: u32,
        max_items: u32,
    },
    Named {
        id: LocalId,
    },
}

const fn required_default() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Field {
    pub name: String,
    #[serde(default = "required_default")]
    pub required: bool,
    pub schema: Schema,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaggedVariant {
    pub id: LocalId,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NamedSchema {
    pub id: LocalId,
    pub schema: Schema,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SchemaDocument {
    pub root: Schema,
    #[serde(default)]
    pub definitions: Vec<NamedSchema>,
}

impl SchemaDocument {
    pub(crate) fn packed_layout(&self) -> Option<PackedLayout> {
        packed_layout(&self.root)
    }
    pub fn check(&self, limits: SchemaLimits) -> ContractResult<()> {
        self.checked_fields(limits).map(|_| ())
    }

    pub(crate) fn checked_fields(&self, limits: SchemaLimits) -> ContractResult<u32> {
        limits.check()?;
        let mut checker = SchemaCheck {
            limits,
            remaining: limits.max_schema_fields as usize,
            definitions: BTreeMap::new(),
            active: BTreeSet::new(),
            expanded: BTreeSet::new(),
        };
        checker.charge("/definitions", self.definitions.len())?;
        for definition in &self.definitions {
            if checker.definitions.insert(&definition.id, &definition.schema).is_some() {
                return Err(invalid_contract(
                    &child_path("/definitions", definition.id.as_str()),
                    "duplicate named schema",
                ));
            }
        }
        if self.packed_layout().is_some() && !self.definitions.is_empty() {
            return Err(invalid_contract(
                "/definitions",
                "packed array roots have no definitions",
            ));
        }
        checker.schema(&self.root, "/root", 1)?;
        for definition in &self.definitions {
            if !checker.expanded.contains(&definition.id) {
                let path = child_path("/definitions", definition.id.as_str());
                checker.active.insert(&definition.id);
                checker.schema(&definition.schema, &path, 1)?;
                checker.active.remove(&definition.id);
            }
        }
        Ok(limits.max_schema_fields - checker.remaining as u32)
    }

    pub fn compile(self) -> ContractResult<CompiledSchema> {
        self.compile_with_limits(SchemaLimits::default())
    }

    pub fn compile_with_limits(self, limits: SchemaLimits) -> ContractResult<CompiledSchema> {
        self.check(limits)?;
        Ok(CompiledSchema {
            root: self.root,
            limits,
            definitions: self
                .definitions
                .into_iter()
                .map(|entry| (entry.id, entry.schema))
                .collect(),
        })
    }
}

struct SchemaCheck<'a> {
    limits: SchemaLimits,
    remaining: usize,
    definitions: BTreeMap<&'a LocalId, &'a Schema>,
    active: BTreeSet<&'a LocalId>,
    expanded: BTreeSet<&'a LocalId>,
}

impl<'a> SchemaCheck<'a> {
    fn charge(&mut self, path: &str, count: usize) -> ContractResult<()> {
        self.remaining = self
            .remaining
            .checked_sub(count)
            .ok_or_else(|| invalid_contract(path, "schema exceeds its expanded declaration limit"))?;
        Ok(())
    }

    fn schema(&mut self, schema: &'a Schema, path: &str, depth: u8) -> ContractResult<()> {
        if depth > self.limits.max_schema_depth {
            return Err(invalid_contract(path, "schema exceeds its nesting limit"));
        }
        self.charge(path, 1)?;
        match schema {
            Schema::Integer { min, max } if min > max || *min < -MAX_SAFE_INTEGER || *max > MAX_SAFE_INTEGER => {
                return Err(invalid_contract(
                    path,
                    "integer bounds must be ordered safe JavaScript integers",
                ));
            }
            Schema::Number { min, max } => {
                if min.iter().chain(max).any(|value| !value.is_finite())
                    || min.zip(*max).is_some_and(|(lo, hi)| lo > hi)
                {
                    return Err(invalid_contract(path, "number bounds must be finite and ordered"));
                }
            }
            Schema::String { max_bytes } if *max_bytes > self.limits.max_payload_bytes => {
                return Err(invalid_contract(path, "string bound exceeds the payload byte limit"));
            }
            Schema::Enum { keys } => {
                self.charge(path, keys.len())?;
                if keys.is_empty() || keys.iter().collect::<BTreeSet<_>>().len() != keys.len() {
                    return Err(invalid_contract(path, "enum requires unique, nonempty keys"));
                }
            }
            Schema::Record { fields } => self.fields(fields, path, depth, None)?,
            Schema::TaggedUnion { tag, variants } => {
                self.charge(path, variants.len())?;
                if !valid_field_name(tag) || variants.is_empty() {
                    return Err(invalid_contract(
                        path,
                        "tagged union requires a valid tag and at least one variant",
                    ));
                }
                let mut tags = BTreeSet::new();
                for variant in variants {
                    let path = child_path(path, variant.id.as_str());
                    if !tags.insert(&variant.id) {
                        return Err(invalid_contract(&path, "duplicate union tag"));
                    }
                    self.fields(&variant.fields, &path, depth, Some(tag))?;
                }
            }
            Schema::List {
                min_items,
                max_items,
                item,
            } => {
                if min_items > max_items || *max_items > self.limits.max_values {
                    return Err(invalid_contract(
                        path,
                        "list bounds must be ordered and within the payload value limit",
                    ));
                }
                self.schema(item, &child_path(path, "item"), depth + 1)?;
            }
            Schema::PackedArray {
                element,
                min_items,
                max_items,
            } => {
                if path != "/root"
                    || min_items > max_items
                    || *max_items as usize > MAX_PACKED_BYTES as usize / element.width()
                {
                    return Err(invalid_contract(
                        path,
                        "packed arrays require a root layout within the binary byte limit",
                    ));
                }
            }
            Schema::Named { id } => {
                let definition = *self
                    .definitions
                    .get(id)
                    .ok_or_else(|| invalid_contract(path, "unknown named schema"))?;
                if !self.active.insert(id) {
                    return Err(invalid_contract(path, "recursive schema definition"));
                }
                self.schema(definition, &child_path(path, id.as_str()), depth + 1)?;
                self.active.remove(id);
                self.expanded.insert(id);
            }
            _ => {}
        }
        Ok(())
    }

    fn fields(&mut self, fields: &'a [Field], path: &str, depth: u8, tag: Option<&str>) -> ContractResult<()> {
        if fields.len() > self.remaining {
            return Err(invalid_contract(path, "too many record fields"));
        }
        let mut names = BTreeSet::new();
        for field in fields {
            let field_path = child_path(path, &field.name);
            if !valid_field_name(&field.name) || tag == Some(&field.name) || !names.insert(&field.name) {
                return Err(invalid_contract(
                    &field_path,
                    "invalid, duplicate or reserved field name",
                ));
            }
            self.schema(&field.schema, &field_path, depth + 1)?;
        }
        Ok(())
    }
}

fn valid_field_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() <= 64
        && bytes
            .first()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Debug)]
pub struct CompiledSchema {
    root: Schema,
    limits: SchemaLimits,
    definitions: BTreeMap<LocalId, Schema>,
}

pub enum ReferenceKind<'a> {
    Node { target_type: Option<&'a QualifiedId> },
    Resource { class: &'a LocalId },
}

pub struct ReferenceUse<'a> {
    pub path: &'a str,
    pub id: Uuid,
    pub kind: ReferenceKind<'a>,
}

impl CompiledSchema {
    /// Whether this endpoint exchanges a packed numeric Wasm array.
    pub fn is_packed(&self) -> bool {
        packed_layout(&self.root).is_some()
    }

    /// Validates and encodes a native numeric array for the declared Wasm layout.
    pub fn encode_packed(&self, value: &Value, byte_limit: u32) -> ContractResult<Vec<u8>> {
        packed_layout(&self.root)
            .ok_or_else(|| invalid_payload("", "expected a packed array contract"))?
            .encode(value, byte_limit)
    }

    /// Checks the complete little-endian payload before returning its numeric values.
    pub fn decode_packed(&self, bytes: &[u8], byte_limit: u32) -> ContractResult<Value> {
        packed_layout(&self.root)
            .ok_or_else(|| invalid_payload("", "expected a packed array contract"))?
            .decode(bytes, byte_limit)
    }

    /// Validates a packed payload without retaining its decoded values.
    pub fn check_packed_bytes(&self, bytes: &[u8], byte_limit: u32) -> ContractResult<()> {
        packed_layout(&self.root)
            .ok_or_else(|| invalid_payload("", "expected a packed array contract"))?
            .check_bytes(bytes, byte_limit)
    }

    /// Decode a bounded wire payload and validate its complete structural shape.
    pub fn decode(&self, bytes: &[u8]) -> ContractResult<Value> {
        self.decode_scoped(bytes, |_| Ok(()))
    }

    /// Decode a bounded payload and check the authority of each typed reference or resource.
    pub fn decode_scoped(
        &self,
        bytes: &[u8],
        mut admit: impl FnMut(ReferenceUse<'_>) -> Result<(), String>,
    ) -> ContractResult<Value> {
        if self.is_packed() {
            return Err(invalid_payload(
                "",
                "packed arrays require the declared binary wire format",
            ));
        }
        let value = payload::decode(bytes, self.limits)?;
        self.value(&self.root, &value, "", &mut admit)?;
        Ok(value)
    }

    pub fn validate(&self, value: &Value) -> ContractResult<()> {
        self.validate_scoped(value, |_| Ok(()))
    }

    /// The caller checks typed references and opaque resources against its live,
    /// scoped authority. Structural validation alone establishes no authority.
    pub fn validate_scoped(
        &self,
        value: &Value,
        mut admit: impl FnMut(ReferenceUse<'_>) -> Result<(), String>,
    ) -> ContractResult<()> {
        if let Some(layout) = packed_layout(&self.root) {
            return layout.encode(value, MAX_PACKED_BYTES).map(|_| ());
        }
        payload::check_value(value, self.limits)?;
        self.value(&self.root, value, "", &mut admit)
    }

    fn value(
        &self,
        schema: &Schema,
        value: &Value,
        path: &str,
        admit: &mut impl FnMut(ReferenceUse<'_>) -> Result<(), String>,
    ) -> ContractResult<()> {
        let fail = |message| invalid_payload(path, message);
        match schema {
            Schema::Boolean if value.is_boolean() => Ok(()),
            Schema::Integer { min, max }
                if value
                    .as_f64()
                    .is_some_and(|v| v.fract() == 0.0 && v >= *min as f64 && v <= *max as f64) =>
            {
                Ok(())
            }
            Schema::Number { min, max }
                if value
                    .as_f64()
                    .is_some_and(|v| v.is_finite() && min.is_none_or(|m| v >= m) && max.is_none_or(|m| v <= m)) =>
            {
                Ok(())
            }
            Schema::String { max_bytes } if value.as_str().is_some_and(|v| v.len() <= *max_bytes as usize) => Ok(()),
            Schema::Enum { keys } if value.as_str().is_some_and(|v| keys.iter().any(|key| key.as_str() == v)) => Ok(()),
            Schema::Uuid if canonical_uuid(value).is_some() => Ok(()),
            Schema::Reference { .. } | Schema::Resource { .. } => {
                let id = canonical_uuid(value)
                    .filter(|uuid| !uuid.is_nil())
                    .ok_or_else(|| fail("reference requires a nonnil canonical UUID"))?;
                let kind = match schema {
                    Schema::Reference { target_type } => ReferenceKind::Node {
                        target_type: target_type.as_ref(),
                    },
                    Schema::Resource { class } => ReferenceKind::Resource { class },
                    _ => unreachable!(),
                };
                admit(ReferenceUse { path, id, kind }).map_err(|reason| invalid_payload(path, reason))
            }
            Schema::Record { fields } => self.record(
                fields,
                value.as_object().ok_or_else(|| fail("expected a record"))?,
                path,
                None,
                admit,
            ),
            Schema::TaggedUnion { tag, variants } => {
                let object = value.as_object().ok_or_else(|| fail("expected a tagged record"))?;
                let tag_path = child_path(path, tag);
                let discriminator = object
                    .get(tag)
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_payload(&tag_path, "missing or invalid union tag"))?;
                let variant = variants
                    .iter()
                    .find(|variant| variant.id.as_str() == discriminator)
                    .ok_or_else(|| invalid_payload(&tag_path, "unknown union tag"))?;
                self.record(&variant.fields, object, path, Some(tag), admit)
            }
            Schema::List {
                min_items,
                max_items,
                item,
            } => {
                let values = value.as_array().ok_or_else(|| fail("expected a list"))?;
                if !(*min_items as usize..=*max_items as usize).contains(&values.len()) {
                    return Err(fail("list length is outside the declared bounds"));
                }
                values
                    .iter()
                    .enumerate()
                    .try_for_each(|(index, v)| self.value(item, v, &child_path(path, &index.to_string()), admit))
            }
            Schema::Named { id } => self.value(&self.definitions[id], value, path, admit),
            _ => Err(fail("value is outside its declared type or bounds")),
        }
    }

    fn record(
        &self,
        fields: &[Field],
        object: &Map<String, Value>,
        path: &str,
        tag: Option<&str>,
        admit: &mut impl FnMut(ReferenceUse<'_>) -> Result<(), String>,
    ) -> ContractResult<()> {
        // Check unknown keys in stable order even if another crate enables preserve_order.
        if let Some(key) = object
            .keys()
            .filter(|key| tag != Some(key.as_str()) && !fields.iter().any(|field| field.name == **key))
            .min()
        {
            return Err(invalid_payload(&child_path(path, key), "unknown record field"));
        }
        for field in fields {
            let next = child_path(path, &field.name);
            match object.get(&field.name) {
                Some(value) => self.value(&field.schema, value, &next, admit)?,
                None if field.required => return Err(invalid_payload(&next, "missing required field")),
                None => {}
            }
        }
        Ok(())
    }

    /// The structural TypeScript type of this schema. Runtime checks enforce bounds.
    pub fn typescript_type(&self) -> String {
        self.ts_type(&self.root, None)
    }

    /// Keeps shared definitions in one declaration instead of expanding a schema DAG.
    pub(crate) fn sdk_types(&self, name: &str) -> (String, String) {
        let declaration = if self.definitions.is_empty() {
            String::new()
        } else {
            let mut declaration = format!("interface {name} {{\n");
            for (id, schema) in &self.definitions {
                use std::fmt::Write;
                let _ = writeln!(
                    declaration,
                    "    {}: {};",
                    quoted(id.as_str()),
                    self.ts_type(schema, Some(name)),
                );
            }
            declaration.push_str("}\n");
            declaration
        };
        (self.ts_type(&self.root, Some(name)), declaration)
    }

    /// A small data-only example. Authority-bearing values must come from the live host.
    pub(crate) fn sdk_example(&self) -> Option<Value> {
        const EXAMPLE_BYTES: usize = 16 * 1024;
        let mut remaining = self.limits.max_values.min(EXAMPLE_BYTES as u32);
        let example = self.example(&self.root, &mut remaining)?;
        self.validate(&example).ok()?;
        (crate::canonical_bytes(&example).ok()?.len() <= EXAMPLE_BYTES).then_some(example)
    }

    fn example(&self, schema: &Schema, remaining: &mut u32) -> Option<Value> {
        *remaining = remaining.checked_sub(1)?;
        Some(match schema {
            Schema::Boolean => Value::Bool(false),
            Schema::Integer { min, max } => Value::from(0_i64.clamp(*min, *max)),
            Schema::Number { min, max } => Value::Number(Number::from_f64(
                0.0_f64.max(min.unwrap_or(f64::MIN)).min(max.unwrap_or(f64::MAX)),
            )?),
            Schema::String { .. } => Value::String(String::new()),
            Schema::Enum { keys } => Value::String(keys.first()?.to_string()),
            Schema::Uuid => Value::String(Uuid::nil().to_string()),
            Schema::Reference { .. } | Schema::Resource { .. } => return None,
            Schema::Record { fields } => Value::Object(self.example_fields(fields, remaining)?),
            Schema::TaggedUnion { tag, variants } => {
                let first = variants.first()?;
                let mut fields = self.example_fields(&first.fields, remaining)?;
                fields.insert(tag.clone(), Value::String(first.id.to_string()));
                Value::Object(fields)
            }
            Schema::List { min_items, item, .. } => {
                if *min_items > *remaining {
                    return None;
                }
                Value::Array(
                    (0..*min_items)
                        .map(|_| self.example(item, remaining))
                        .collect::<Option<_>>()?,
                )
            }
            Schema::PackedArray { min_items, .. } => {
                *remaining = remaining.checked_sub(*min_items)?;
                Value::Array(vec![Value::from(0); *min_items as usize])
            }
            Schema::Named { id } => self.example(&self.definitions[id], remaining)?,
        })
    }

    fn example_fields(&self, fields: &[Field], remaining: &mut u32) -> Option<Map<String, Value>> {
        fields
            .iter()
            .filter(|field| field.required)
            .map(|field| Some((field.name.clone(), self.example(&field.schema, remaining)?)))
            .collect()
    }

    fn ts_type(&self, schema: &Schema, definitions: Option<&str>) -> String {
        match schema {
            Schema::Boolean => "boolean".into(),
            Schema::Integer { .. } | Schema::Number { .. } => "number".into(),
            Schema::String { .. } | Schema::Uuid | Schema::Reference { .. } | Schema::Resource { .. } => {
                "string".into()
            }
            Schema::Enum { keys } => keys
                .iter()
                .map(|key| quoted(key.as_str()))
                .collect::<Vec<_>>()
                .join(" | "),
            Schema::Record { fields } => ts_record(self.ts_fields(fields, definitions)),
            Schema::TaggedUnion { tag, variants } => variants
                .iter()
                .map(|variant| {
                    let mut fields = vec![format!("{}: {}", quoted(tag), quoted(variant.id.as_str()))];
                    fields.extend(self.ts_fields(&variant.fields, definitions));
                    ts_record(fields)
                })
                .collect::<Vec<_>>()
                .join(" | "),
            Schema::List { item, .. } => format!("Array<{}>", self.ts_type(item, definitions)),
            Schema::PackedArray { .. } => "Array<number>".into(),
            Schema::Named { id } => match definitions {
                Some(name) => format!("{name}[{}]", quoted(id.as_str())),
                None => self.ts_type(&self.definitions[id], None),
            },
        }
    }

    fn ts_fields(&self, fields: &[Field], definitions: Option<&str>) -> Vec<String> {
        fields
            .iter()
            .map(|field| {
                format!(
                    "{}{}: {}",
                    quoted(&field.name),
                    if field.required { "" } else { "?" },
                    self.ts_type(&field.schema, definitions)
                )
            })
            .collect()
    }
}

fn canonical_uuid(value: &Value) -> Option<Uuid> {
    let text = value.as_str()?;
    let id = Uuid::parse_str(text).ok()?;
    (id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == text).then_some(id)
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("string serializes to JSON")
}

fn packed_layout(root: &Schema) -> Option<PackedLayout> {
    let Schema::PackedArray {
        element,
        min_items,
        max_items,
    } = root
    else {
        return None;
    };
    Some(PackedLayout {
        element: *element,
        min_items: *min_items,
        max_items: *max_items,
    })
}

fn ts_record(fields: Vec<String>) -> String {
    if fields.is_empty() {
        "Record<string, never>".into()
    } else {
        format!("{{ {} }}", fields.join("; "))
    }
}
