use super::{ArchiveLimits, PackageArtifact};
use serde_json::{Value, json};

pub const PLANES: &str = include_str!("planes.wgsl");
pub const TILES: &str = include_str!("tiles.wgsl");
pub const IMAGE: &str = include_str!("image.wgsl");
pub const IMAGE_COMPOSITE: &str = include_str!("image_composite.wgsl");

pub fn planes() -> Value {
    json!({"shader":"main.wgsl","capacity":2,"stride":16,"vertices":3,"parameters":1})
}

pub fn tiles() -> Value {
    json!({"shader":"main.wgsl","capacity":1,"stride":32,"vertices":6,"parameters":2,"inputs":1})
}

pub fn image() -> Value {
    json!({"shader":"main.wgsl","capacity":1,"stride":4,"vertices":3,"parameters":0,"rasterInputs":1})
}

pub fn image_composite() -> Value {
    json!({"shader":"main.wgsl","capacity":1,"stride":16,"vertices":3,"parameters":1,"resolve":true,"rasterInputs":2})
}

pub fn archive(id: &str, description: Value, wgsl: &str) -> PackageArtifact {
    let min_minor = if description.get("rasterInputs").is_some() {
        2
    } else {
        0
    };
    let manifest = serde_json::from_value(json!({
        "format":"golden.package/1", "sdkAbi":1, "id":id, "name":id, "version":"1.0.0",
        "requires":[{"id":"golden.video.triangles","major":1,"minMinor":min_minor}],
        "permissions":[{"kind":"gpu","scope":"triangles","required":true}],
        "contributes":[{
            "id":"program", "contract":"golden.video.triangles", "major":1, "kind":"contribute",
            "execution":"video", "permissions":[{"kind":"gpu","scope":"triangles"}],
            "data":{"program":"draw.json"}
        }]
    }))
    .unwrap();
    PackageArtifact::pack(
        manifest,
        [
            ("draw.json".parse().unwrap(), serde_json::to_vec(&description).unwrap()),
            ("main.wgsl".parse().unwrap(), wgsl.as_bytes().to_vec()),
        ]
        .into(),
        ArchiveLimits::default(),
    )
    .unwrap()
}
