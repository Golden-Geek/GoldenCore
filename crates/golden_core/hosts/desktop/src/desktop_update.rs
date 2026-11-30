//! GitHub release discovery and signed desktop updates for the bundled workbench.

use std::time::Duration;

use golden_protocol::desktop_update::{DesktopUpdateProgress, DesktopUpdateRelease};
use semver::Version;
use serde::Deserialize;
use tauri::{Manager, Runtime};

#[cfg(any(windows, target_os = "macos"))]
mod install;

const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
const MANIFEST: &str = "desktop-update.json";

/// A product's release feed and the package names for its current build target.
#[derive(Clone, Copy)]
pub struct DesktopUpdateConfig {
    /// Public GitHub repository in `owner/repository` form.
    pub github_repository: &'static str,
    /// Suffix of the published installer or archive users can download in their browser.
    pub download_suffix: &'static str,
    /// Suffix of the signed updater asset, if the product supports in-app installation.
    pub updater_suffix: Option<&'static str>,
    /// The Tauri updater public key. Builds without a key offer a browser download.
    pub public_key: Option<&'static str>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    state: String,
}

#[derive(Clone)]
struct Release {
    info: DesktopUpdateRelease,
    manual_url: String,
    #[cfg(any(windows, target_os = "macos", test))]
    updater_url: Option<String>,
    #[cfg(any(windows, target_os = "macos", test))]
    manifest_url: Option<String>,
}

struct DesktopUpdates {
    config: DesktopUpdateConfig,
    version: Version,
    workbench_url: tauri::Url,
    current: tokio::sync::Mutex<Option<Release>>,
    #[cfg(any(windows, target_os = "macos"))]
    installer: install::Installer,
}

pub(super) fn attach<R: Runtime>(
    builder: tauri::Builder<R>,
    config: DesktopUpdateConfig,
    context: &mut tauri::Context<R>,
    workbench_url: tauri::Url,
) -> tauri::Builder<R> {
    #[cfg(any(windows, target_os = "macos"))]
    let builder = if let Some(key) = config.public_key.filter(|key| !key.trim().is_empty()) {
        let plugins = &mut context.config_mut().plugins.0;
        plugins.insert(
            "updater".into(),
            serde_json::json!({"pubkey": key.trim(), "requireSignedVersion": true}),
        );
        builder.plugin(tauri_plugin_updater::Builder::new().build())
    } else {
        builder
    };
    builder.manage(DesktopUpdates {
        config,
        version: context.package_info().version.clone(),
        workbench_url,
        current: Default::default(),
        #[cfg(any(windows, target_os = "macos"))]
        installer: Default::default(),
    })
}

fn release_version(tag: &str) -> Option<Version> {
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    Version::parse(tag).ok().or_else(|| {
        // The original Golden product release tags write a beta as `1.2.3b4`.
        let (base, beta) = tag.split_once('b')?;
        if beta.is_empty() || !beta.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Version::parse(&format!("{base}-beta.{beta}")).ok()
    })
}

fn release_url(repository: &str, tag: &str, asset: &str) -> String {
    let mut url = tauri::Url::parse(&format!("https://github.com/{repository}/releases/download"))
        .expect("a configured GitHub release repository");
    url.path_segments_mut()
        .expect("GitHub URLs have paths")
        .extend([tag, asset]);
    url.into()
}

fn find_release(
    config: DesktopUpdateConfig,
    installed: &Version,
    releases: Vec<GitHubRelease>,
    signed_install: bool,
) -> Option<Release> {
    releases
        .into_iter()
        .filter_map(|release| {
            let version = release_version(&release.tag_name)?;
            if release.draft
                || version.cmp_precedence(installed).is_le()
                || (installed.pre.is_empty() && (release.prerelease || !version.pre.is_empty()))
            {
                return None;
            }
            let url = |asset| release_url(config.github_repository, &release.tag_name, asset);
            let package_url = |suffix: &str| {
                release
                    .assets
                    .iter()
                    .find(|asset| asset.state == "uploaded" && asset.name.ends_with(suffix))
                    .map(|asset| url(&asset.name))
            };
            let manual_url = package_url(config.download_suffix)?;
            let manifest_url = signed_install
                .then(|| {
                    release
                        .assets
                        .iter()
                        .find(|asset| asset.state == "uploaded" && asset.name == MANIFEST)
                })
                .flatten()
                .map(|asset| url(&asset.name));
            let updater_url = manifest_url.as_ref().and(config.updater_suffix).and_then(package_url);
            let offer = Release {
                info: DesktopUpdateRelease {
                    version: version.to_string(),
                    notes: release.body.unwrap_or_default().chars().take(48_000).collect(),
                    can_install: updater_url.is_some(),
                },
                manual_url,
                #[cfg(any(windows, target_os = "macos", test))]
                updater_url,
                #[cfg(any(windows, target_os = "macos", test))]
                manifest_url,
            };
            Some((version, offer))
        })
        .max_by(|(a, _), (b, _)| a.cmp_precedence(b))
        .map(|(_, release)| release)
}

async fn discover(state: &DesktopUpdates, signed_install: bool) -> Result<Option<Release>, String> {
    let url = format!(
        "https://api.github.com/repos/{}/releases?per_page=30",
        state.config.github_repository
    );
    let releases = reqwest::Client::builder()
        .user_agent("Golden-Desktop-Updater")
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())?
        .get(url)
        .header("accept", "application/vnd.github+json")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| format!("Could not check for updates. {error}"))?
        .json()
        .await
        .map_err(|error| format!("Could not read the release list. {error}"))?;
    Ok(find_release(state.config, &state.version, releases, signed_install))
}

fn state<R: Runtime>(window: &tauri::WebviewWindow<R>) -> Result<tauri::State<'_, DesktopUpdates>, String> {
    (window.label() == "main")
        .then(|| window.try_state::<DesktopUpdates>())
        .flatten()
        .filter(|state| {
            window
                .url()
                .is_ok_and(|url| url.origin() == state.workbench_url.origin())
        })
        .ok_or_else(|| "Desktop updates are unavailable.".to_owned())
}

#[tauri::command]
pub(super) async fn check_app_update<R: Runtime>(
    window: tauri::WebviewWindow<R>,
) -> Result<Option<DesktopUpdateRelease>, String> {
    let state = state(&window)?;
    #[cfg(any(windows, target_os = "macos"))]
    let signed_install = install::supports_install(state.config);
    #[cfg(not(any(windows, target_os = "macos")))]
    let signed_install = false;
    let mut current = state.current.lock().await;
    *current = discover(&state, signed_install).await?;
    Ok(current.as_ref().map(|release| release.info.clone()))
}

#[tauri::command]
pub(super) async fn open_app_update_download<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    version: Option<String>,
) -> Result<(), String> {
    let state = state(&window)?;
    let url = match version {
        Some(version) => selected_release(&state, &version).await?.manual_url,
        None => format!("https://github.com/{}/releases", state.config.github_repository),
    };
    open::that_detached(url).map_err(|error| format!("Could not open the download in your browser. {error}"))
}

async fn selected_release(state: &DesktopUpdates, version: &str) -> Result<Release, String> {
    state
        .current
        .lock()
        .await
        .as_ref()
        .filter(|release| release.info.version == version)
        .cloned()
        .ok_or_else(|| "This release is no longer selected. Check for updates again.".to_owned())
}

#[tauri::command]
pub(super) async fn download_app_update<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    version: String,
    progress: tauri::ipc::Channel<DesktopUpdateProgress>,
) -> Result<bool, String> {
    let state = state(&window)?;
    let release = selected_release(&state, &version).await?;
    #[cfg(any(windows, target_os = "macos"))]
    {
        state.installer.download(&window, release, progress).await
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (release, progress);
        Err("Use the browser download to update this package.".into())
    }
}

#[tauri::command]
pub(super) fn cancel_app_update_download<R: Runtime>(window: tauri::WebviewWindow<R>) -> Result<(), String> {
    let updates = state(&window)?;
    #[cfg(any(windows, target_os = "macos"))]
    updates.installer.cancel();
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = updates;
    Ok(())
}

#[tauri::command]
pub(super) async fn install_app_update<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    version: String,
) -> Result<(), String> {
    let state = state(&window)?;
    let release = selected_release(&state, &version).await?;
    #[cfg(any(windows, target_os = "macos"))]
    {
        state.installer.install(&window, release).await
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = release;
        Err("Use the browser download to update this package.".into())
    }
}

#[cfg(test)]
#[path = "../tests/unit/desktop_update.rs"]
mod tests;
