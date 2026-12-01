use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use tauri::{Manager, Runtime, WebviewWindow, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::oneshot;

use super::{CHECK_TIMEOUT, DesktopUpdateConfig, DesktopUpdateProgress, Release};
use crate::window_state::{WindowStatePersistence, save_window_state};

#[cfg(target_os = "macos")]
mod macos;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Installer {
    ready: tokio::sync::Mutex<Option<(Update, Vec<u8>)>>,
    cancellation: Mutex<Option<oneshot::Sender<()>>>,
}

pub(super) fn supports_install(config: DesktopUpdateConfig) -> bool {
    if config.updater_suffix.is_none() || !config.public_key.is_some_and(|key| !key.trim().is_empty()) {
        return false;
    }
    #[cfg(windows)]
    {
        std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|directory| directory.join("uninstall.exe")))
            .is_some_and(|uninstaller| uninstaller.is_file())
    }
    #[cfg(target_os = "macos")]
    macos::app_bundle().is_ok()
}

impl Installer {
    pub(super) async fn download<R: Runtime>(
        &self,
        window: &WebviewWindow<R>,
        release: Release,
        progress: Channel<DesktopUpdateProgress>,
    ) -> Result<bool, String> {
        let mut ready = self.ready.try_lock().map_err(|_| "An update is already in progress.")?;
        let endpoint = release
            .manifest_url
            .ok_or("This release requires a manual installation.")?;
        let expected_url = release
            .updater_url
            .ok_or("This release requires a manual installation.")?;
        let (cancel, cancelled) = oneshot::channel();
        *self.cancellation.lock().unwrap() = Some(cancel);
        *ready = None;

        let transfer = async {
            let mut update = window
                .updater_builder()
                // Tauri's default hook hides the workbench before trying to start NSIS.
                // Keep it usable if Windows rejects the installer launch.
                .on_before_exit(|| {})
                .endpoints(vec![endpoint.parse()?])?
                .timeout(CHECK_TIMEOUT)
                .configure_client(|client| client.https_only(true).read_timeout(Duration::from_secs(30)))
                .build()?
                .check()
                .await?
                .filter(|update| update.version == release.info.version && update.download_url.as_str() == expected_url)
                .ok_or(tauri_plugin_updater::Error::ReleaseNotFound)?;
            update.timeout = Some(DOWNLOAD_TIMEOUT);
            let mut downloaded = 0;
            let mut last_report = None;
            let package = update
                .download(
                    |chunk, total| {
                        downloaded += chunk as u64;
                        let now = Instant::now();
                        if last_report.is_none_or(|last| now.duration_since(last) >= PROGRESS_INTERVAL) {
                            last_report = Some(now);
                            let _ = progress.send(DesktopUpdateProgress::Downloading {
                                bytes: downloaded,
                                total,
                            });
                        }
                    },
                    || {
                        let _ = progress.send(DesktopUpdateProgress::Verifying);
                    },
                )
                .await?;
            Ok::<_, tauri_plugin_updater::Error>((update, package))
        };

        let result = tokio::select! {
            biased;
            _ = cancelled => Ok(false),
            result = transfer => result.map(|package| {
                *ready = Some(package);
                true
            }).map_err(|error| format!("Could not download and verify the update. {error}")),
        };
        self.cancellation.lock().unwrap().take();
        result
    }

    pub(super) fn cancel(&self) {
        if let Some(cancel) = self.cancellation.lock().unwrap().take() {
            let _ = cancel.send(());
        }
    }

    pub(super) async fn install<R: Runtime>(&self, window: &WebviewWindow<R>, release: Release) -> Result<(), String> {
        let mut ready = self.ready.try_lock().map_err(|_| "An update is already in progress.")?;
        let (update, package) = ready.take().ok_or("Download the update before installing it.")?;
        if update.version != release.info.version
            || release.updater_url.as_deref() != Some(update.download_url.as_str())
        {
            return Err("The selected version has changed. Download it again.".into());
        }
        if let Some(persistence) = window.try_state::<WindowStatePersistence>() {
            save_window_state(&window.as_ref().window(), &persistence);
        }
        let (update, package, result) = tauri::async_runtime::spawn_blocking(move || {
            #[cfg(windows)]
            let result = update.install(&package).map_err(|error| error.to_string());
            #[cfg(target_os = "macos")]
            let result = macos::install(&package).map_err(|error| error.to_string());
            (update, package, result)
        })
        .await
        .map_err(|error| error.to_string())?;
        if let Err(error) = result {
            *ready = Some((update, package));
            return Err(format!("Could not install the update. {error}"));
        }
        #[cfg(target_os = "macos")]
        window.app_handle().request_restart();
        Ok(())
    }
}
