use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use golden_engine::{
    app::ProjectLifecycle,
    application::ProductionRuntime,
    extensions::{
        ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionChange, ExtensionManagerReply as Reply,
        ExtensionManagerRequest as Request, PermissionKind,
    },
};
use tauri::{Manager, Runtime, Url, WebviewWindow};

use crate::extension_development::DevelopmentServer;

enum Task {
    Manage(Request),
    Install(PathBuf),
    Export(PathBuf),
}

#[derive(Clone)]
pub(super) struct LocalExtensionManager(Arc<dyn Fn(Task) -> ContractResult<Reply> + Send + Sync>);

impl LocalExtensionManager {
    pub fn new<T: ProjectLifecycle>(runtime: ProductionRuntime<T>, development: Option<DevelopmentServer>) -> Self {
        let development = Mutex::new(development);
        Self(Arc::new(move |task| {
            let manager = runtime.extensions();
            let status = |status| Reply::Status {
                status: Box::new(status),
                development: development
                    .lock()
                    .expect("development listener poisoned")
                    .as_ref()
                    .map(|listener| Box::new(listener.status())),
            };
            Ok(match task {
                Task::Install(path) => Reply::Installed {
                    selection: manager.stage_file(&path)?,
                    status: Box::new(manager.status()),
                },
                Task::Export(directory) => {
                    let destination = directory.join("golden-host-sdk");
                    manager.host_sdk()?.write_to(&destination).map_err(|error| {
                        command_error(
                            DiagnosticCode::Unavailable,
                            format!("Could not export the host SDK. {error}"),
                        )
                    })?;
                    Reply::Exported {
                        directory: destination.to_string_lossy().into_owned(),
                    }
                }
                Task::Manage(Request::Status) => status(manager.status()),
                Task::Manage(Request::Registry) => Reply::Registry {
                    report: Box::new(manager.registry_report()?),
                },
                Task::Manage(Request::Review { selection }) => Reply::Review {
                    review: Box::new(manager.review_activation(&selection)?),
                },
                Task::Manage(Request::Approve {
                    selection,
                    epoch,
                    permissions,
                }) => {
                    manager.approve_activation(&selection, epoch, &permissions)?;
                    Reply::Review {
                        review: Box::new(manager.review_activation(&selection)?),
                    }
                }
                Task::Manage(Request::Apply { selection, epoch }) => status(manager.apply_reviewed(&selection, epoch)?),
                Task::Manage(Request::Revoke { selection, permission }) => {
                    status(manager.revoke_grant(&selection, &permission)?)
                }
                Task::Manage(Request::Disable { package }) => {
                    status(manager.apply(ExtensionChange::Disable { package })?)
                }
                Task::Manage(Request::Remove { package }) => status(manager.remove(&package)?),
                Task::Manage(Request::RetryConfirmation) => status(manager.retry_confirmation()?),
                Task::Manage(Request::StartDevelopment { package, permissions }) => {
                    if permissions
                        .iter()
                        .any(|permission| permission.kind == PermissionKind::NativeHelper)
                    {
                        return Err(command_error(
                            DiagnosticCode::Unsupported,
                            "Native helper trust requires separate approval.",
                        ));
                    }
                    let mut current = development.lock().expect("development listener poisoned");
                    if current.is_some() {
                        return Err(command_error(
                            DiagnosticCode::Busy,
                            "Stop the current development session first.",
                        ));
                    }
                    *current = Some(
                        DevelopmentServer::start(runtime.clone(), package, permissions)
                            .map_err(|error| command_error(DiagnosticCode::Unavailable, error.to_string()))?,
                    );
                    drop(current);
                    status(manager.status())
                }
                Task::Manage(Request::StopDevelopment) => {
                    let listener = development.lock().expect("development listener poisoned").take();
                    if let Some(listener) = listener {
                        listener.stop()?;
                    }
                    status(manager.status())
                }
                Task::Manage(Request::Install | Request::ExportHostSdk) => unreachable!("native choice required"),
            })
        }))
    }
}

pub(super) struct ExtensionManagerWindow {
    pub manager: LocalExtensionManager,
    pub workbench: Url,
    pub operation: tokio::sync::Mutex<()>,
}

#[tauri::command]
pub(super) async fn manage_extensions<R: Runtime>(window: WebviewWindow<R>, request: Request) -> ContractResult<Reply> {
    let state = window
        .try_state::<ExtensionManagerWindow>()
        .filter(|state| {
            window.label() == "main" && window.url().is_ok_and(|url| url.origin() == state.workbench.origin())
        })
        .ok_or_else(|| {
            command_error(
                DiagnosticCode::PermissionDenied,
                "Extension management is unavailable in this window.",
            )
        })?;

    let _operation = if matches!(request, Request::Status) {
        None
    } else {
        Some(state.operation.try_lock().map_err(|_| {
            command_error(
                DiagnosticCode::Busy,
                "An extension management operation is in progress.",
            )
        })?)
    };
    let local_development = matches!(state.workbench.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !local_development && matches!(request, Request::StartDevelopment { .. } | Request::StopDevelopment) {
        return Err(command_error(
            DiagnosticCode::PermissionDenied,
            "Development requires the local desktop workbench.",
        ));
    }
    let task = match request {
        Request::Install => {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_parent(&window)
                .set_title("Install Golden extension")
                .add_filter("Golden Extension", &["golden-extension"])
                .pick_file()
                .await
            else {
                return Ok(Reply::Cancelled);
            };
            Task::Install(file.path().to_owned())
        }
        Request::ExportHostSdk => {
            let Some(folder) = rfd::AsyncFileDialog::new()
                .set_parent(&window)
                .set_title("Choose SDK parent folder")
                .pick_folder()
                .await
            else {
                return Ok(Reply::Cancelled);
            };
            Task::Export(folder.path().to_owned())
        }
        request => Task::Manage(request),
    };
    let manager = state.manager.clone();
    let mut reply = tokio::task::spawn_blocking(move || (manager.0)(task))
        .await
        .map_err(|error| command_error(DiagnosticCode::Unavailable, error.to_string()))??;
    if !local_development && let Reply::Status { development, .. } = &mut reply {
        *development = None;
    }
    Ok(reply)
}

fn command_error(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Inspect, code, message))
}
