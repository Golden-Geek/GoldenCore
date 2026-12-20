//! Intrinsic construction policy; this is not an authored product setting.
use serde::{Deserialize, Serialize};

use crate::extensions::{AuthoredRows, AuthoredTypeIdentity};
use crate::presets::PresetCollection;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRecord {
    schema_owned: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    accepts_authored_items: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset_collection: Option<PresetCollection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authored_type: Option<AuthoredTypeIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authored_rows: Option<AuthoredRows>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub(super) fn encode(
    schema_owned: bool,
    accepts_authored_items: bool,
    preset_collection: Option<PresetCollection>,
    authored_type: Option<&AuthoredTypeIdentity>,
    authored_rows: Option<&AuthoredRows>,
) -> Result<serde_json::Value, String> {
    if !schema_owned
        && !accepts_authored_items
        && preset_collection.is_none()
        && authored_type.is_none()
        && authored_rows.is_none()
    {
        return Ok(serde_json::Value::Null);
    }
    serde_json::to_value(FolderRecord {
        schema_owned,
        accepts_authored_items,
        preset_collection,
        authored_type: authored_type.cloned(),
        authored_rows: authored_rows.cloned(),
    })
    .map_err(|error| error.to_string())
}

pub(super) fn decode(
    data: &serde_json::Value,
) -> Result<
    (
        bool,
        bool,
        Option<PresetCollection>,
        Option<AuthoredTypeIdentity>,
        Option<AuthoredRows>,
    ),
    String,
> {
    if data.is_null() {
        return Ok((false, false, None, None, None));
    }
    let record = serde_json::from_value::<FolderRecord>(data.clone()).map_err(|error| error.to_string())?;
    if record.accepts_authored_items && (record.schema_owned || record.preset_collection.is_some()) {
        return Err("only ordinary folders can admit authored extension objects".into());
    }
    if (record.authored_type.is_some() || record.authored_rows.is_some())
        && (!record.schema_owned
            || record.preset_collection.is_some()
            || (record.authored_type.is_some() && record.authored_rows.is_some()))
    {
        return Err("extension-authored folders require a single schema-owned role".into());
    }
    if let Some(rows) = &record.authored_rows {
        rows.validate()?;
    }
    Ok((
        record.schema_owned,
        record.accepts_authored_items,
        record.preset_collection,
        record.authored_type,
        record.authored_rows,
    ))
}
