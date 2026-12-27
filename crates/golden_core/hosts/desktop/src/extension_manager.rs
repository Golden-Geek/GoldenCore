use std::{
    io::Cursor,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_engine::{
    app::ProjectLifecycle,
    application::ProductionRuntime,
    extensions::{
        ContractResult, Diagnostic, DiagnosticCode, DiagnosticPhase, ExtensionActivationReview, ExtensionListing,
        ExtensionManagerReply as Reply, ExtensionManagerRequest as Request, ExtensionRepositoryRelease,
        ExtensionRepositoryUpdate, ExtensionScreenshot, GitRepository, InstallProgress, InstallTarget, PackageArtifact,
        PackageId, PackagePath, PackageSelection, PackageVersion, PermissionKind,
    },
};
use image::{ImageFormat, ImageReader};
use tauri::{Manager, Runtime, Url, WebviewWindow};

use crate::extension_development::DevelopmentServer;

use crate::extension_releases::{OfficialCatalog, ReleaseSession};
pub(crate) mod installation;

#[cfg(test)]
#[path = "tests/installation_commands.rs"]
mod installation_commands;
use installation::{Installations, Observer};

enum Task {
    Manage(Request),
    Install(PathBuf, bool),
    Export(PathBuf),
}

#[derive(Clone)]
pub(super) struct LocalExtensionManager(Arc<dyn Fn(Task, Observer) -> ContractResult<Reply> + Send + Sync>);

impl LocalExtensionManager {
    pub fn new<T: ProjectLifecycle>(
        runtime: ProductionRuntime<T>,
        development: Option<DevelopmentServer>,
        index: Option<OfficialCatalog>,
    ) -> Self {
        let development = Mutex::new(development);
        let plans = Installations::new(index);
        Self(Arc::new(move |task, observer| {
            let manager = runtime.extensions();
            let registry = runtime.extension_registry();
            let status = |status| Reply::Status {
                status: Box::new(status),
                development: development
                    .lock()
                    .expect("development listener poisoned")
                    .as_ref()
                    .map(|listener| Box::new(listener.status())),
            };
            Ok(match task {
                Task::Install(path, offline) => {
                    plans.plan(&runtime, InstallTarget::LocalFile {}, Some(path), offline, observer)?
                }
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
                Task::Manage(Request::OfficialCatalog) => {
                    if let Err(issue) = plans.refresh() {
                        eprintln!("Using the last verified extension catalog. {}", issue.message);
                    }
                    plans.catalog(Some(registry.description()))
                }
                Task::Manage(Request::PlanInstall { target, offline }) => {
                    plans.plan(&runtime, target, None, offline, observer)?
                }
                Task::Manage(Request::ReviseInstall { plan, revision }) => {
                    plans.revise(&runtime, plan, revision, observer)?
                }
                Task::Manage(Request::ReviewPlan { plan }) => Reply::Plan {
                    review: Box::new(manager.review_installation(plan)?),
                },
                Task::Manage(Request::CancelPlan { plan }) => plans.cancel(&runtime, plan)?,
                Task::Manage(Request::CommitPlan {
                    plan,
                    approvals,
                    native,
                }) => {
                    let result = installation::commit(&runtime, plan, approvals, native, observer)?;
                    plans.discard_draft();
                    status(result)
                }
                Task::Manage(Request::PlanRemove {
                    package,
                    disable_only,
                    cascade,
                    remove_orphans,
                }) => Reply::Plan {
                    review: Box::new(manager.plan_removal(&package, disable_only, cascade, remove_orphans)?),
                },
                Task::Manage(Request::InstallFromRepository { url }) => plans.plan(
                    &runtime,
                    InstallTarget::Git {
                        url: parse_repository(&url)?,
                        version: None,
                    },
                    None,
                    false,
                    observer,
                )?,
                Task::Manage(Request::RepositoryReleases { url }) => {
                    let url = parse_repository(&url)?;
                    let releases = tokio::runtime::Handle::current()
                        .block_on(async { ReleaseSession::new(Default::default())?.enumerate(&url).await })?;
                    Reply::RepositoryReleases {
                        releases: releases
                            .iter()
                            .map(|candidate| ExtensionRepositoryRelease {
                                version: candidate.version().clone(),
                                prerelease: candidate.is_prerelease(),
                            })
                            .collect(),
                    }
                }
                Task::Manage(Request::DownloadRepositoryUpdate { package, version }) => plans.plan(
                    &runtime,
                    InstallTarget::Update {
                        package,
                        version: Some(version),
                    },
                    None,
                    false,
                    observer,
                )?,
                Task::Manage(Request::CheckRepositoryUpdates) => {
                    let issue = plans.refresh().err();
                    let current = manager.status();
                    let official = plans.official_updates(&current, Some(registry.description()));
                    let repositories = current
                        .repositories
                        .into_iter()
                        .filter_map(|(package, url)| {
                            if let Some(record) = current.locked.get(&package) {
                                return matches!(
                                    record.provenance,
                                    golden_engine::extensions::PackageProvenance::Git { .. }
                                )
                                .then(|| (package, url, record.version.clone()));
                            }
                            let version = current
                                .installed
                                .get(&package)?
                                .iter()
                                .filter_map(|digest| {
                                    let selection = PackageSelection {
                                        package: package.clone(),
                                        digest: *digest,
                                    };
                                    let artifact = manager.installed_artifact(&selection).ok()?;
                                    Some(artifact.manifest().version.clone())
                                })
                                .max_by(|left, right| left.version().cmp_precedence(right.version()))?;
                            Some((package, url, version))
                        })
                        .collect();
                    tokio::runtime::Handle::current().block_on(check_repository_updates(
                        repositories,
                        official,
                        issue,
                    ))?
                }
                Task::Manage(Request::Catalog) => {
                    let mut listings: Vec<_> = manager
                        .status()
                        .installed
                        .into_iter()
                        .flat_map(|(package, digests)| {
                            digests.into_iter().map(move |digest| PackageSelection {
                                package: package.clone(),
                                digest,
                            })
                        })
                        .filter_map(|selection| {
                            let artifact = manager.installed_artifact(&selection).ok()?;
                            let manifest = artifact.manifest();
                            let icon = manifest
                                .presentation
                                .as_ref()
                                .and_then(|details| details.icon.as_ref())
                                .and_then(|path| image_url(&artifact, path, 512));
                            Some(ExtensionListing {
                                selection,
                                name: manifest.name.clone(),
                                version: manifest.version.clone(),
                                description: manifest.description.clone(),
                                presentation: manifest.presentation.clone(),
                                icon,
                            })
                        })
                        .collect();
                    listings.sort_by(|left, right| right.version.version().cmp_precedence(left.version.version()));
                    Reply::Catalog { listings }
                }
                Task::Manage(Request::Registry) => Reply::Registry {
                    report: Box::new(manager.registry_report()?),
                },
                Task::Manage(Request::Review { selection }) => review_reply(manager.review_installed(&selection)?),
                Task::Manage(Request::OpenWebsite { selection }) => {
                    let archive = manager.installed_artifact(&selection)?;
                    let url = archive
                        .manifest()
                        .presentation
                        .as_ref()
                        .and_then(|details| details.website_url())
                        .ok_or_else(|| {
                            command_error(DiagnosticCode::Unavailable, "This extension has no project website.")
                        })?;
                    open::that_detached(url.as_str()).map_err(|error| {
                        command_error(
                            DiagnosticCode::Unavailable,
                            format!("Could not open the project website. {error}"),
                        )
                    })?;
                    Reply::WebsiteOpened
                }
                Task::Manage(Request::Activate { selection, epoch }) => {
                    status(manager.activate_local(&selection, epoch)?)
                }
                Task::Manage(Request::Revoke { selection, permission }) => {
                    status(manager.revoke_grant(&selection, &permission)?)
                }
                Task::Manage(Request::Disable { package }) => Reply::Plan {
                    review: Box::new(manager.plan_removal(&package, true, false, false)?),
                },
                Task::Manage(Request::Remove { package }) => Reply::Plan {
                    review: Box::new(manager.plan_removal(&package, false, false, false)?),
                },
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

fn parse_repository(url: &str) -> ContractResult<GitRepository> {
    url.trim().parse().map_err(|_| {
        command_error(
            DiagnosticCode::Rejected,
            "Enter a public HTTPS Git repository URL without credentials, query or fragment.",
        )
    })
}

async fn check_repository_updates(
    repositories: Vec<(PackageId, String, PackageVersion)>,
    mut updates: Vec<ExtensionRepositoryUpdate>,
    catalog_issue: Option<Box<Diagnostic>>,
) -> ContractResult<Reply> {
    let mut diagnostics: Vec<_> = catalog_issue.into_iter().map(|issue| *issue).collect();
    for batch in repositories.chunks(4) {
        let mut requests = tokio::task::JoinSet::new();
        for (package, url, current) in batch.iter().cloned() {
            requests.spawn(async move {
                let result: ContractResult<_> = async {
                    let list = ReleaseSession::new(Default::default())?
                        .enumerate(&parse_repository(&url)?)
                        .await?;
                    Ok(list.into_iter().find(|candidate| !candidate.is_prerelease()))
                }
                .await;
                (package, current, result)
            });
        }
        while let Some(result) = requests.join_next().await {
            let (package, current, result) = result.map_err(|_| {
                command_error(
                    DiagnosticCode::Unavailable,
                    "The repository update check was interrupted.",
                )
            })?;
            match result {
                Ok(Some(release)) if release.version().version().cmp_precedence(current.version()).is_gt() => {
                    updates.push(ExtensionRepositoryUpdate {
                        package,
                        version: release.version().clone(),
                    });
                }
                Err(mut issue) => {
                    issue.package = Some(package);
                    diagnostics.push(*issue);
                }
                _ => {}
            }
        }
    }
    updates.sort_by(|left, right| left.package.cmp(&right.package));
    golden_engine::extensions::sort_diagnostics(&mut diagnostics);
    Ok(Reply::RepositoryUpdates { updates, diagnostics })
}

fn review_reply((review, archive): (ExtensionActivationReview, PackageArtifact)) -> Reply {
    let screenshots = archive
        .manifest()
        .presentation
        .as_ref()
        .into_iter()
        .flat_map(|details| &details.screenshots)
        .filter_map(|screenshot| {
            Some(ExtensionScreenshot {
                image: image_url(&archive, &screenshot.path, 2560)?,
                caption: screenshot.caption.clone(),
            })
        })
        .collect();
    Reply::Review {
        review: Box::new(review),
        screenshots,
    }
}

fn image_url(archive: &PackageArtifact, path: &PackagePath, max_dimension: u32) -> Option<String> {
    let bytes = archive.file(path.as_str())?;
    let format = ImageFormat::from_path(path.as_str()).ok()?;
    if image::guess_format(bytes).ok()? != format {
        return None;
    }
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .ok()?;
    if width == 0 || height == 0 || width.max(height) > max_dimension {
        return None;
    }
    Some(format!(
        "data:{};base64,{}",
        format.to_mime_type(),
        STANDARD.encode(bytes)
    ))
}

pub(super) struct ExtensionManagerWindow {
    pub manager: LocalExtensionManager,
    pub workbench: Url,
    pub operation: tokio::sync::Mutex<()>,
}

#[tauri::command]
pub(super) async fn manage_extensions<R: Runtime>(
    window: WebviewWindow<R>,
    request: Request,
    progress: Option<tauri::ipc::JavaScriptChannelId>,
) -> ContractResult<Reply> {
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

    let _operation = if matches!(
        request,
        Request::Status
            | Request::Catalog
            | Request::OfficialCatalog
            | Request::RepositoryReleases { .. }
            | Request::CheckRepositoryUpdates
            | Request::CancelPlan { .. }
    ) {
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
        Request::Install
        | Request::PlanInstall {
            target: InstallTarget::LocalFile {},
            ..
        } => {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_parent(&window)
                .set_title("Review Golden extension")
                .add_filter("Golden Extension", &["golden-extension"])
                .pick_file()
                .await
            else {
                return Ok(Reply::Cancelled);
            };
            Task::Install(
                file.path().to_owned(),
                matches!(request, Request::PlanInstall { offline: true, .. }),
            )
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
    let progress = progress.map(|id| id.channel_on::<R, InstallProgress>(window.as_ref().clone()));
    let observer: Observer = Arc::new(move |event| {
        if let Some(channel) = &progress {
            let _ = channel.send(event);
        }
    });
    let mut reply = tokio::task::spawn_blocking(move || (manager.0)(task, observer))
        .await
        .map_err(|error| command_error(DiagnosticCode::Unavailable, error.to_string()))??;
    if !local_development && let Reply::Status { development, .. } = &mut reply {
        *development = None;
    }
    Ok(reply)
}

pub(crate) fn command_error(code: DiagnosticCode, message: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::new(DiagnosticPhase::Inspect, code, message))
}
