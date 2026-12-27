use super::parse;
use golden_engine::extensions::InstallTarget;

#[test]
fn repository_links_are_bounded_github_install_requests() {
    let link = "mapgyver://extensions/install?repository=https%3A%2F%2Fgithub.com%2FGolden-Geek%2FSlime&version=1.1.1";
    let Some(InstallTarget::Git {
        url,
        version: Some(version),
    }) = parse(link)
    else {
        panic!("expected a repository release");
    };
    assert_eq!(url.as_str(), "https://github.com/golden-geek/slime");
    assert_eq!(version.to_string(), "1.1.1");
    for invalid in [
        link.replace("github.com", "elsewhere.example"),
        link.replace("github.com", "github.com.evil.example"),
        link.replace("mapgyver:", "https:"),
        link.replace("/install", "/enable"),
        format!("{link}&version=2.0.0"),
        format!("{link}&approve=true"),
        format!("{link}&package=studio.slime"),
        format!("{link}#details"),
    ] {
        assert!(parse(&invalid).is_none(), "{invalid}");
    }
}

#[test]
fn library_links_select_the_exact_catalog_package_and_version() {
    let link = "mapgyver://extensions/install?package=lab.safe-frame&version=1.0.0-alpha.1";
    let Some(InstallTarget::Official {
        package,
        version: Some(version),
    }) = parse(link)
    else {
        panic!("expected an exact official release");
    };
    assert_eq!(package.as_str(), "lab.safe-frame");
    assert_eq!(version.to_string(), "1.0.0-alpha.1");
    assert!(parse(&format!("{link}&package=lab.joint-motion")).is_none());
}
