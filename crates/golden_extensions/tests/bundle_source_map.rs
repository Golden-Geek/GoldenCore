use golden_extensions::{SourceLocation, resolve_bundle_source};

#[test]
fn looks_up_source_deltas_and_keeps_unmapped_positions_unmapped() {
    let map = br#"{"version":3,"sources":["extension.ts","src/helper.ts"],"mappings":"AAAA,CAAC,C,CCEG;AACD;;ACAA"}"#;
    let location = |file: &str, line, column| {
        Some(SourceLocation {
            file: file.into(),
            line,
            column,
        })
    };
    assert_eq!(resolve_bundle_source(map, 1, 1), location("extension.ts", 1, 1));
    assert_eq!(resolve_bundle_source(map, 1, 2), location("extension.ts", 1, 2));
    assert_eq!(resolve_bundle_source(map, 1, 3), None);
    assert_eq!(resolve_bundle_source(map, 1, 5), location("src/helper.ts", 3, 5));
    assert_eq!(resolve_bundle_source(map, 2, 1), location("src/helper.ts", 4, 4));
    assert_eq!(resolve_bundle_source(map, 3, 1), None);
    assert_eq!(resolve_bundle_source(map, 4, 1), None); // Source index exceeds the map.
    assert_eq!(resolve_bundle_source(map, 0, 1), None);
}

#[test]
fn ignores_unsafe_source_labels_and_malformed_mappings() {
    for map in [
        br#"{"version":3,"sources":["../outside.ts"],"mappings":"AAAA"}"#.as_slice(),
        br#"{"version":3,"sources":["C:/outside.ts"],"mappings":"AAAA"}"#,
        br#"{"version":3,"sources":["src/test.ts"],"mappings":"gggggggAAAA"}"#,
        br#"{"version":3,"sources":["src/test.ts"],"mappings":"AC"}"#,
    ] {
        assert_eq!(resolve_bundle_source(map, 1, 1), None);
    }
}
