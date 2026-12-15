//! Intrinsic construction policy; this is not an authored product setting.
use serde::{Deserialize, Serialize};

use crate::extensions::AuthoredTypeIdentity;
use crate::presets::PresetCollection;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRecord {
    schema_owned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset_collection: Option<PresetCollection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authored_type: Option<AuthoredTypeIdentity>,
}

pub(super) fn encode(
    schema_owned: bool,
    preset_collection: Option<PresetCollection>,
    authored_type: Option<&AuthoredTypeIdentity>,
) -> Result<serde_json::Value, String> {
    if !schema_owned && preset_collection.is_none() && authored_type.is_none() {
        return Ok(serde_json::Value::Null);
    }
    serde_json::to_value(FolderRecord {
        schema_owned,
        preset_collection,
        authored_type: authored_type.cloned(),
    })
    .map_err(|error| error.to_string())
}

pub(super) fn decode(
    data: &serde_json::Value,
) -> Result<(bool, Option<PresetCollection>, Option<AuthoredTypeIdentity>), String> {
    if data.is_null() {
        return Ok((false, None, None));
    }
    let record = serde_json::from_value::<FolderRecord>(data.clone()).map_err(|error| error.to_string())?;
    if record.authored_type.is_some() && (!record.schema_owned || record.preset_collection.is_some()) {
        return Err("extension-authored root must be a schema-owned folder".into());
    }
    Ok((record.schema_owned, record.preset_collection, record.authored_type))
}
