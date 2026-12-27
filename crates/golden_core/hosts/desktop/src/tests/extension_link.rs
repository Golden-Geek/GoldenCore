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
        format!("{link}#details"),
    ] {
        assert!(parse(&invalid).is_none(), "{invalid}");
    }
}
