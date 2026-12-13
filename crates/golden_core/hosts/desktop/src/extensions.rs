use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use golden_transport_server::ExtensionHostConfig;
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub(super) struct ExtensionLibrary {
    host: ExtensionHostConfig,
    origin: String,
    restart_required: Arc<AtomicBool>,
}

impl ExtensionLibrary {
    pub fn new(host: ExtensionHostConfig, origin: String) -> Self {
        Self {
            host,
            origin,
            restart_required: Arc::default(),
        }
    }

    fn snapshot(&self) -> Result<LibrarySnapshot, String> {
        let installed = self.host.installed().map_err(|error| error.to_string())?;
        let packages = installed
            .packages()
            .map(|package| {
                let manifest = package.manifest();
                InstalledPackage {
                    id: manifest.id.clone(),
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                }
            })
            .collect();
        let issues = installed
            .issues
            .into_iter()
            .map(|issue| format!("{} — {}", issue.source.display(), issue.error))
            .collect();
        Ok(LibrarySnapshot {
            folder: self.host.store_path().display().to_string(),
            restart_required: self.restart_required.load(Ordering::Acquire),
            packages,
            issues,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum LibraryAction {
    List,
    Install,
    Uninstall { id: String },
    OpenFolder,
}

#[derive(Serialize)]
pub(super) struct InstalledPackage {
    id: String,
    name: String,
    version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LibrarySnapshot {
    folder: String,
    restart_required: bool,
    packages: Vec<InstalledPackage>,
    issues: Vec<String>,
}

#[tauri::command]
pub(super) async fn extension_library<R: tauri::Runtime>(
    window: tauri::WebviewWindow<R>,
    library: tauri::State<'_, ExtensionLibrary>,
    action: LibraryAction,
) -> Result<Option<LibrarySnapshot>, String> {
    let origin = window
        .url()
        .map_err(|error| error.to_string())?
        .origin()
        .ascii_serialization();
    if window.label() != "main" || origin != library.origin {
        return Err("The extension library is available in the local workbench.".into());
    }
    let host = library.inner().clone();
    let archive = match &action {
        LibraryAction::Install => {
            let picked = rfd::AsyncFileDialog::new()
                .set_parent(&window)
                .set_title("Install Extension")
                .add_filter("Golden Extension", &["golden-extension"])
                .pick_file()
                .await;
            let Some(file) = picked else { return Ok(None) };
            Some(file.path().to_path_buf())
        }
        LibraryAction::Uninstall { id } => {
            let answer = rfd::AsyncMessageDialog::new()
                .set_parent(&window)
                .set_level(rfd::MessageLevel::Warning)
                .set_title("Remove Extension")
                .set_description(format!("Remove {id}? Projects keep their saved extension settings. The change applies when you reopen the app."))
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show()
                .await;
            if answer != rfd::MessageDialogResult::Ok {
                return Ok(None);
            }
            None
        }
        _ => None,
    };
    tauri::async_runtime::spawn_blocking(move || {
        match action {
            LibraryAction::List => {}
            LibraryAction::OpenFolder => {
                std::fs::create_dir_all(host.host.store_path()).map_err(|error| error.to_string())?;
                open::that_detached(host.host.store_path()).map_err(|error| error.to_string())?;
                return Ok(None);
            }
            LibraryAction::Install => {
                host.host
                    .install(&archive.expect("selected archive"))
                    .map_err(|error| error.to_string())?;
                host.restart_required.store(true, Ordering::Release);
            }
            LibraryAction::Uninstall { id } => {
                host.host.uninstall(&id).map_err(|error| error.to_string())?;
                host.restart_required.store(true, Ordering::Release);
            }
        }
        host.snapshot().map(Some)
    })
    .await
    .map_err(|error| error.to_string())?
}
