//! Intrinsic construction policy; this is not an authored product setting.
use serde::{Deserialize, Serialize};

use crate::presets::PresetCollection;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRecord {
    schema_owned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset_collection: Option<PresetCollection>,
}

pub(super) fn encode(
    schema_owned: bool,
    preset_collection: Option<PresetCollection>,
) -> Result<serde_json::Value, String> {
    if !schema_owned && preset_collection.is_none() {
        return Ok(serde_json::Value::Null);
    }
    serde_json::to_value(FolderRecord {
        schema_owned,
        preset_collection,
    })
    .map_err(|error| error.to_string())
}

pub(super) fn decode(data: &serde_json::Value) -> Result<(bool, Option<PresetCollection>), String> {
    if data.is_null() {
        return Ok((false, None));
    }
    serde_json::from_value::<FolderRecord>(data.clone())
        .map(|record| (record.schema_owned, record.preset_collection))
        .map_err(|error| error.to_string())
}
