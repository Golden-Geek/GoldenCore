use serde_json::json;

use super::repository::{Release, Repository};

fn release(tag: &str, names: &[&str], prerelease: bool) -> serde_json::Value {
    json!({
        "tag_name": tag,
        "draft": false,
        "prerelease": prerelease,
        "assets": names.iter().map(|name| json!({"name": name, "size": 512, "state": "uploaded"})).collect::<Vec<_>>(),
    })
}

fn releases(rows: Vec<serde_json::Value>) -> Vec<Release> {
    serde_json::from_value(json!(rows)).unwrap()
}

#[test]
fn repository_urls_are_normalized_and_restricted_to_public_github() {
    let repository = Repository::parse(" https://github.com/Example/Package.git/ ").unwrap();
    assert_eq!(repository.url(), "https://github.com/example/package");
    for url in [
        "https://github.com.evil.example/example/package",
        "https://github.com:8000/example/package",
        "https://credentials@github.com/example/package",
        "http://github.com/example/package",
        "file:///example/package",
        "https://github.com/example/package/releases",
        "https://github.com/example/package%2Fmore",
        "https://github.com/example/package?token=test",
    ] {
        assert!(Repository::parse(url).is_err(), "{url}");
    }
}

#[test]
fn release_selection_uses_stable_semver_and_an_exact_requested_version() {
    let repository = Repository::parse("https://github.com/example/package").unwrap();
    let catalog = || {
        releases(vec![
            release("v8.0.0", &["source.zip"], false),
            release("v7.0.0", &["Preview.golden-extension"], true),
            release("v6.0.0-rc.2", &["Preview.golden-extension"], false),
            release("v2.9.9", &["Package.golden-extension"], false),
            release("v2.10.0", &["Package.golden-extension"], false),
        ])
    };
    assert_eq!(
        repository.select(catalog(), None).unwrap().unwrap().version.to_string(),
        "2.10.0"
    );
    let requested = "2.9.9".parse().unwrap();
    assert_eq!(
        repository.select(catalog(), Some(&requested)).unwrap().unwrap().version,
        requested
    );
    assert!(
        repository
            .select(catalog(), Some(&"3.0.0".parse().unwrap()))
            .unwrap()
            .is_none()
    );
}

#[test]
fn release_selection_rejects_ambiguous_or_invalid_packages() {
    let repository = Repository::parse("https://github.com/example/package").unwrap();
    for names in [
        vec!["First.golden-extension", "Second.golden-extension"],
        vec!["../Package.golden-extension"],
    ] {
        let rows = releases(vec![release("v1.0.0", &names, false)]);
        assert!(repository.select(rows, None).is_err());
    }
}
