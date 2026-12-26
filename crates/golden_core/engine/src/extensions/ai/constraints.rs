use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

use super::{ContractResult, Diagnostic, DiagnosticCode, Field, Schema, SchemaDocument, error};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Constraint {
    Choices { path: Vec<String>, allow: Vec<String> },
    MaxItems { path: Vec<String>, max: u32 },
}

fn invalid() -> Box<Diagnostic> {
    error(
        DiagnosticCode::InvalidPayload,
        "Finish constraints must narrow a declared string, choice or list at a valid result path.",
    )
}

pub(super) fn narrow(document: &mut SchemaDocument, value: Value) -> ContractResult<()> {
    let constraints: Vec<Constraint> = serde_json::from_value(value).map_err(|_| invalid())?;
    if constraints.len() > 16 {
        return Err(invalid());
    }
    for constraint in constraints {
        match constraint {
            Constraint::Choices { path, allow } => {
                if allow.is_empty() || allow.len() > 64 || allow.iter().collect::<BTreeSet<_>>().len() != allow.len() {
                    return Err(invalid());
                }
                let schema = at_path(&mut document.root, &path)?;
                let count = match schema {
                    Schema::String { max_bytes } => {
                        let keys = allow
                            .iter()
                            .map(|key| {
                                if key.len() > *max_bytes as usize {
                                    return Err(invalid());
                                }
                                key.parse().map_err(|_| invalid())
                            })
                            .collect::<ContractResult<Vec<_>>>()?;
                        *schema = Schema::Enum { keys };
                        allow.len()
                    }
                    Schema::Enum { keys } => {
                        keys.retain(|key| allow.iter().any(|id| id == key.as_str()));
                        keys.len()
                    }
                    Schema::TaggedUnion { variants, .. } => {
                        variants.retain(|variant| allow.iter().any(|id| id == variant.id.as_str()));
                        variants.len()
                    }
                    _ => return Err(invalid()),
                };
                if count != allow.len() {
                    return Err(invalid());
                }
            }
            Constraint::MaxItems { path, max } => {
                let Schema::List {
                    min_items,
                    max_items,
                    item,
                } = at_path(&mut document.root, &path)?
                else {
                    return Err(invalid());
                };
                if !(*min_items..=*max_items).contains(&max) {
                    return Err(invalid());
                }
                *max_items = max;
                if max == 0 {
                    **item = Schema::Boolean;
                }
            }
        }
    }
    Ok(())
}

fn at_path<'a>(root: &'a mut Schema, path: &[String]) -> ContractResult<&'a mut Schema> {
    if path.is_empty() || path.len() > 12 || path.iter().any(|element| element.len() > 64) {
        return Err(invalid());
    }
    descend(root, path).ok_or_else(invalid)
}

fn descend<'a>(schema: &'a mut Schema, path: &[String]) -> Option<&'a mut Schema> {
    let Some((head, tail)) = path.split_first() else {
        return Some(schema);
    };
    match schema {
        Schema::Record { fields } => field(fields, head, tail),
        Schema::List { item, .. } if head == "[]" => descend(item, tail),
        Schema::TaggedUnion { variants, .. } => {
            let variant = variants.iter_mut().find(|variant| variant.id.as_str() == head)?;
            let (field_name, rest) = tail.split_first()?;
            field(&mut variant.fields, field_name, rest)
        }
        _ => None,
    }
}

fn field<'a>(fields: &'a mut [Field], name: &str, rest: &[String]) -> Option<&'a mut Schema> {
    let field = fields.iter_mut().find(|field| field.name == name)?;
    descend(&mut field.schema, rest)
}
