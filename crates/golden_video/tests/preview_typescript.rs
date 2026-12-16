use std::{collections::BTreeMap, path::Path};
fn files(directory: &Path) -> BTreeMap<String, String> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            (
                path.file_name().unwrap().to_str().unwrap().to_owned(),
                std::fs::read_to_string(path).unwrap().replace("\r\n", "\n"),
            )
        })
        .collect()
}
#[test]
fn checked_in_preview_control_typescript_matches_rust() {
    let directory = tempfile::tempdir().unwrap();
    golden_video::preview::protocol::export_typescript(directory.path()).unwrap();
    let generated = files(directory.path());
    let checked_in = files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/golden-video-ui/generated"));
    #[cfg(not(feature = "extensions"))]
    let checked_in = {
        let mut preview = checked_in;
        // The optional extension exports are verified by the same test with extensions enabled.
        for name in [
            "ComputeDefinition.ts",
            "ComputeFormat.ts",
            "ComputePass.ts",
            "ComputeResource.ts",
            "VideoContribution.ts",
            "VideoProgram.ts",
        ] {
            preview.remove(name);
        }
        preview
    };
    assert_eq!(
        generated.keys().collect::<Vec<_>>(),
        checked_in.keys().collect::<Vec<_>>()
    );
    for (name, source) in generated {
        assert_eq!(source, checked_in[&name], "{name}");
    }
}
