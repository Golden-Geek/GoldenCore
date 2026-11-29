use std::io::Read;

use super::*;

#[test]
fn profile_origin_is_stable_across_root_and_entry_changes_and_isolates_channels() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let profile = Profile {
        document: uuid::Uuid::new_v4(),
        channel: uuid::Uuid::new_v4(),
    };
    let (_, entry) = Assets::new(profile, first.path(), "nested/Start #1.html").unwrap();
    let (_, moved) = Assets::new(profile, second.path(), "other/next.HTM").unwrap();
    let (_, peer) = Assets::new(
        Profile {
            channel: uuid::Uuid::new_v4(),
            ..profile
        },
        first.path(),
        "nested/Start #1.html",
    )
    .unwrap();
    assert_eq!(entry.origin(), moved.origin());
    assert_ne!(entry.origin(), peer.origin());
    assert_eq!(entry.path(), "/Start%20%231.html");
}

#[test]
fn resolves_only_regular_sibling_files_and_rejects_invalid_origins_and_paths() {
    let project = tempfile::tempdir().unwrap();
    let bundle = project.path().join("pages");
    fs::create_dir_all(bundle.join("scripts")).unwrap();
    fs::write(bundle.join("main.html"), "test entry").unwrap();
    fs::write(bundle.join("scripts").join("café.js"), "export const value = 1;").unwrap();
    fs::write(project.path().join("other.txt"), "outside page bundle").unwrap();
    let (assets, entry) = Assets::new(
        Profile {
            document: uuid::Uuid::new_v4(),
            channel: uuid::Uuid::new_v4(),
        },
        project.path(),
        "pages/main.html",
    )
    .unwrap();

    let script = entry.join("./scripts/caf%C3%A9.js?v=2").unwrap();
    let read = assets.resource(script.as_str(), "GET");
    assert_eq!(read.status, 200);
    assert_eq!(read.extension, "js");
    let mut payload = String::new();
    read.body.unwrap().file.read_to_string(&mut payload).unwrap();
    assert_eq!(payload, "export const value = 1;");
    let head = assets.resource(script.as_str(), "HEAD");
    assert_eq!(head.length, payload.len() as u64);
    assert!(head.body.is_none());
    assert_eq!(assets.resource(script.as_str(), "POST").status, 405);

    let origin = entry.origin().ascii_serialization();
    for bad in [
        format!("{origin}/scripts"),
        format!("{origin}/../other.txt"),
        format!("{origin}/%2e%2e/other.txt"),
        format!("{origin}/%2e%2e%2fother.txt"),
        format!("{origin}/..%5cother.txt"),
        format!("{origin}/main.html%00"),
        format!("{origin}/main.html%3Adata"),
        "https://other.invalid/main.html".to_owned(),
    ] {
        assert_eq!(assets.resource(&bad, "GET").status, 404, "{bad}");
    }
    assets.active.store(false, Ordering::Release);
    assert_eq!(assets.resource(entry.as_str(), "GET").status, 404);
}
