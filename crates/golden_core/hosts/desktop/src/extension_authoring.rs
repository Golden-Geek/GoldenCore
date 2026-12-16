use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use golden_engine::extensions::{Diagnostic, HostDescription, PackageId};
use serde::{Deserialize, Serialize};
use tauri::{Manager, Runtime, Url, WebviewWindow};

const TOOLCHAIN: &str = include_str!("../../../../../tools/bootstrap/toolchain.json");

pub(super) struct ExtensionAuthoring {
    host: Arc<HostDescription>,
    workbench: Url,
    tool: tokio::sync::Mutex<Option<AuthorTool>>,
}

impl ExtensionAuthoring {
    pub fn new(host: Arc<HostDescription>, workbench: Url) -> Self {
        Self {
            host,
            workbench,
            tool: tokio::sync::Mutex::new(None),
        }
    }
}

#[derive(Clone)]
struct AuthorTool {
    root: PathBuf,
    node: PathBuf,
    cli: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Toolchain {
    node: String,
    platform: String,
    arch: String,
    bundled_node: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreatedExtension {
    created: String,
    package: PackageId,
    starter: String,
    host_digest: String,
}

#[derive(Deserialize)]
struct ToolFailure {
    diagnostics: Vec<Diagnostic>,
}

#[tauri::command]
pub(super) async fn create_extension<R: Runtime>(
    window: WebviewWindow<R>,
    package: String,
) -> Result<Option<CreatedExtension>, String> {
    let state = window
        .try_state::<ExtensionAuthoring>()
        .filter(|state| {
            window.label() == "main" && window.url().is_ok_and(|url| url.origin() == state.workbench.origin())
        })
        .ok_or_else(|| "Extension authoring is unavailable in this window.".to_owned())?;
    let id: PackageId = package
        .trim()
        .parse()
        .map_err(|error| format!("Enter a package ID such as studio.greeting. {error}"))?;
    for namespace in [&state.host.id, &"golden".parse().expect("valid reserved namespace")] {
        id.check_external(namespace).map_err(|error| error.to_string())?;
    }
    let mut current = state
        .tool
        .try_lock()
        .map_err(|_| "Another extension is being created.".to_owned())?;
    if current.is_none() {
        let configured = std::env::var_os("GOLDEN_EXTENSION_TOOL_ROOT").map(PathBuf::from);
        let supplied = window
            .path()
            .resource_dir()
            .ok()
            .map(|directory| directory.join("golden-author-tool"));
        let tool_root = match configured.or_else(|| supplied.filter(|directory| directory.is_dir())) {
            Some(root) => root,
            None => {
                let Some(folder) = rfd::AsyncFileDialog::new()
                    .set_parent(&window)
                    .set_title("Choose the Golden extension tool bundle")
                    .pick_folder()
                    .await
                else {
                    return Ok(None);
                };
                folder.path().to_owned()
            }
        };
        *current = Some(AuthorTool::open(&tool_root)?);
    }
    let Some(parent) = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_title("Choose extension parent folder")
        .pick_folder()
        .await
    else {
        return Ok(None);
    };
    let destination = parent.path().join(id.as_str());
    let tool = current.as_ref().expect("validated author tool").clone();
    let host = state.host.clone();
    tokio::task::spawn_blocking(move || tool.create(&destination, &id, &host))
        .await
        .map_err(|error| error.to_string())?
        .map(Some)
}

impl AuthorTool {
    fn open(root: &Path) -> Result<Self, String> {
        let root =
            std::path::absolute(root).map_err(|error| format!("Could not open the author tool folder. {error}"))?;
        let resolved_root = root
            .canonicalize()
            .map_err(|error| format!("Could not open the author tool folder. {error}"))?;
        let manifest = bundle_file(&root, &resolved_root, "toolchain.json")?;
        let mut bytes = Vec::new();
        File::open(manifest)
            .and_then(|file| file.take(4097).read_to_end(&mut bytes))
            .map_err(|error| format!("Could not read the author tool manifest. {error}"))?;
        if bytes.len() > 4096 {
            return Err("The author tool manifest is too large.".into());
        }
        let toolchain: Toolchain = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        let pinned: serde_json::Value = serde_json::from_str(TOOLCHAIN).expect("checked workspace toolchain");
        let platform = match std::env::consts::OS {
            "windows" => "win32",
            "macos" => "darwin",
            other => other,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        };
        if !toolchain.bundled_node
            || toolchain.platform != platform
            || toolchain.arch != arch
            || pinned["node"]["version"].as_str() != Some(&toolchain.node)
        {
            return Err("Choose a portable Golden extension tool bundle for this platform and toolchain.".into());
        }
        let node_name = if cfg!(windows) { "bin/node.exe" } else { "bin/node" };
        Ok(Self {
            cli: bundle_file(&root, &resolved_root, "node_modules/@golden/extension-tool/cli.mjs")?,
            node: bundle_file(&root, &resolved_root, node_name)?,
            root,
        })
    }

    fn create(&self, destination: &Path, id: &PackageId, host: &HostDescription) -> Result<CreatedExtension, String> {
        let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
        let sdk = directory.path().join("sdk.json");
        let bytes = host.canonical_bytes().map_err(|error| error.to_string())?;
        fs::write(&sdk, &bytes).map_err(|error| error.to_string())?;
        let mut command = Command::new(&self.node);
        command
            .current_dir(&self.root)
            .arg(&self.cli)
            .arg("create")
            .arg(destination)
            .args(["--id", id.as_str(), "--host"])
            .arg(sdk)
            .arg("--json");
        for key in [
            "NODE_OPTIONS",
            "NODE_PATH",
            "GOLDEN_EXTENSION_ARCHIVE",
            "GOLDEN_EXTENSION_SDK_ARCHIVE",
        ] {
            command.env_remove(key);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW.0);
        }
        let output = command
            .output()
            .map_err(|error| format!("Could not run the extension author tool. {error}"))?;
        if !output.status.success() {
            let failure = serde_json::from_slice::<ToolFailure>(&output.stderr).ok();
            return Err(failure
                .and_then(|failure| failure.diagnostics.into_iter().next())
                .map_or_else(
                    || "The extension author tool could not create the project.".into(),
                    |diagnostic| diagnostic.message,
                ));
        }
        let created: CreatedExtension = serde_json::from_slice(&output.stdout)
            .map_err(|_| "The extension author tool returned an invalid result.".to_owned())?;
        if &created.package != id || Path::new(&created.created) != destination {
            return Err("The extension author tool returned an unexpected destination.".into());
        }
        Ok(created)
    }
}

fn bundle_file(root: &Path, resolved_root: &Path, relative: &str) -> Result<PathBuf, String> {
    let file = root.join(relative);
    let resolved = file
        .canonicalize()
        .map_err(|_| format!("The author tool bundle is missing {relative}."))?;
    if !resolved.starts_with(resolved_root) || !fs::symlink_metadata(&file).is_ok_and(|entry| entry.is_file()) {
        return Err(format!("The author tool bundle has an invalid {relative}."));
    }
    Ok(file)
}
