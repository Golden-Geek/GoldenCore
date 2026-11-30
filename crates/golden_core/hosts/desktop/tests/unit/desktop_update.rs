use super::*;

const CONFIG: DesktopUpdateConfig = DesktopUpdateConfig {
    github_repository: "example/workbench",
    download_suffix: "-windows-x64.exe",
    updater_suffix: Some("-windows-x64.exe"),
    public_key: Some("test key"),
};

fn release(tag: &str, prerelease: bool, files: &[&str]) -> GitHubRelease {
    GitHubRelease {
        tag_name: tag.into(),
        body: Some("Changes".into()),
        draft: false,
        prerelease,
        assets: files
            .iter()
            .map(|name| GitHubAsset {
                name: (*name).into(),
                state: "uploaded".into(),
            })
            .collect(),
    }
}

#[test]
fn beta_discovery_compares_numeric_versions_and_requires_a_matching_installer() {
    let installed = Version::parse("1.0.0-beta.6").unwrap();
    let mut draft = release("1.0.0", false, &["app-windows-x64.exe"]);
    draft.draft = true;
    let update = find_release(
        CONFIG,
        &installed,
        vec![
            draft,
            release("1.0.0b11", true, &["app-windows-arm64.exe"]),
            release("1.0.0b10", true, &["app-windows-x64.exe", MANIFEST]),
            release("1.0.0b9", true, &["app-windows-x64.exe"]),
        ],
        true,
    )
    .unwrap();

    assert_eq!(update.info.version, "1.0.0-beta.10");
    assert_eq!(update.info.notes, "Changes");
    assert!(update.info.can_install);
    assert!(update.manifest_url.unwrap().ends_with("/desktop-update.json"));
    assert_eq!(
        update.updater_url.as_deref(),
        Some("https://github.com/example/workbench/releases/download/1.0.0b10/app-windows-x64.exe")
    );
}

#[test]
fn stable_ignores_prereleases_equal_versions_and_downgrades() {
    let installed = Version::parse("1.0.0").unwrap();
    let files = ["app-windows-x64.exe"];
    assert!(
        find_release(
            CONFIG,
            &installed,
            vec![
                release("v2.0.0", true, &files),
                release("v1.5.0-rc.1", false, &files),
                release("v1.0.0+build.2", false, &files),
                release("0.9.9", false, &files),
                release("desktop-update", false, &files),
            ],
            true
        )
        .is_none()
    );
}

#[test]
fn browser_download_is_available_when_the_updater_payload_or_key_is_missing() {
    let installed = Version::parse("1.0.0").unwrap();
    let files = ["app-windows-x64.exe"];
    let offer = find_release(CONFIG, &installed, vec![release("v1.2.0", false, &files)], true).unwrap();
    assert!(!offer.info.can_install);
    assert!(offer.manual_url.ends_with("/v1.2.0/app-windows-x64.exe"));
    let offer = find_release(
        CONFIG,
        &installed,
        vec![release("v1.2.0", false, &[files[0], MANIFEST])],
        false,
    )
    .unwrap();
    assert!(!offer.info.can_install);
}
