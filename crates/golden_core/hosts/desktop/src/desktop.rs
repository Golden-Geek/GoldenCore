use std::env;
use std::io::{Error, ErrorKind, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use tauri::{Runtime, Url};

use crate::desktop_window::{WindowServices, run_tauri};
use crate::extension_development::DevelopmentServer;
use crate::host_config::{DesktopHostConfig, FrontendDevServerConfig, apply_listener_overrides};
use crate::host_services::HostServices;
use crate::native_presentation::NativePresentation;
#[cfg(target_os = "windows")]
use crate::windows_process_job::WindowsProcessJob;
use golden_engine::app::{ProjectLifecycle, create_new_project_engine};
use golden_engine::application::ProductionRuntime;
use golden_engine::engine::Engine;
use golden_engine::extensions::{PackageId, PackageSelection};
use golden_transport_server::{
    ExtensionLaunchOperation, UiAsset, UiPreferencesConfig, UiServerConfig, UiServerShutdown,
    run_with_ui_server_config_and_ready,
};

const UI_STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const UI_PROBE_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Default)]
/// Launch flags understood by the default desktop and headless runtime.
pub struct LaunchArgs {
    /// Runs the built-in UI server without launching the Tauri window.
    pub headless: bool,
    /// Launches against a live frontend dev server instead of bundled UI assets.
    pub dev: bool,
    /// Launches Tauri against an external frontend instead of serving bundled UI assets.
    pub no_frontend: bool,
    /// Forces the process to attach or create a console for stdout/stderr.
    pub show_output: bool,
    /// Forces the built-in UI server to bind to loopback only.
    pub no_remote: bool,
    /// Stops the headless or desktop host when this automation sentinel appears.
    pub automation_shutdown_file: Option<PathBuf>,
    /// Debug Windows builds only: loopback CDP port, requiring an owned shutdown sentinel.
    pub automation_webview_debug_port: Option<NonZeroU16>,
    /// Prints default launch usage instead of starting the app.
    pub show_help: bool,
    /// Writes the offline extension host description and exits before startup.
    pub export_extension_host: Option<PathBuf>,
    /// Writes the authoring SDK directory and exits before startup.
    pub export_extension_sdk: Option<PathBuf>,
    /// Authorizes a local development channel for this package at startup.
    pub extension_development: Option<PackageId>,
    /// Explicit operations requested by the local process owner.
    pub extension_launch: Vec<ExtensionLaunchOperation>,
}

#[derive(Debug, Clone)]
struct UiEndpoint {
    connect_addr: String,
}

pub(super) struct DevFrontendProcess {
    child: Child,
    #[cfg(target_os = "windows")]
    job: Option<WindowsProcessJob>,
}

impl DevFrontendProcess {
    pub(super) fn spawn(command: &mut Command) -> std::io::Result<Self> {
        #[cfg(target_os = "windows")]
        {
            let (child, job) = WindowsProcessJob::spawn(command)?;
            Ok(Self { child, job: Some(job) })
        }

        #[cfg(not(target_os = "windows"))]
        {
            command.spawn().map(|child| Self { child })
        }
    }

    fn terminate(&mut self) {
        #[cfg(target_os = "windows")]
        {
            // Closing a kill-on-close job terminates every descendant even when npm or a shell has
            // reparented it. Waiting afterwards reaps the direct child handle.
            drop(self.job.take());
            let _ = self.child.wait();
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Parses the current process arguments and launches the app through the default host runtime.
pub fn run_default<T, R>(tauri_context: tauri::Context<R>) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    run_default_with_ui_assets::<T, R>(tauri_context, &[])
}

/// Parses the current process arguments and launches the app through the default host runtime with bundled UI assets.
pub fn run_default_with_ui_assets<T, R>(
    tauri_context: tauri::Context<R>,
    ui_assets: &'static [UiAsset],
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    run_default_with_ui_assets_and_dev_server::<T, R>(tauri_context, ui_assets, None)
}

/// Parses the current process arguments and launches the app through the default host runtime with bundled UI assets
/// and an optional frontend dev server.
pub fn run_default_with_ui_assets_and_dev_server<T, R>(
    tauri_context: tauri::Context<R>,
    ui_assets: &'static [UiAsset],
    dev_server: Option<FrontendDevServerConfig>,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    run_default_with_config::<T, R>(
        tauri_context,
        DesktopHostConfig {
            ui_server: UiServerConfig {
                frontend_assets: ui_assets,
                ..Default::default()
            },
            dev_server,
        },
    )
}

/// Parses process arguments and launches the app with its shared host configuration.
pub fn run_default_with_config<T, R>(tauri_context: tauri::Context<R>, config: DesktopHostConfig) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    maybe_enable_output_console_from_env()?;

    let args = parse_launch_args_from_env()?;
    if args.show_help {
        print_usage();
        return Ok(());
    }

    launch_with_config::<T, R>(args, tauri_context, config)
}

/// Launches the shared host with app-owned services for the selected desktop/headless mode.
pub fn run_default_with_services<T, R>(
    tauri_context: tauri::Context<R>,
    config: DesktopHostConfig,
    services: HostServices<T, R>,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    maybe_enable_output_console_from_env()?;
    let args = parse_launch_args_from_env()?;
    if args.show_help {
        print_usage();
        return Ok(());
    }
    launch_with_engine_factory(create_new_project_engine::<T>, args, tauri_context, config, services)
}

/// Parses launch flags from the current process environment.
pub fn parse_launch_args_from_env() -> std::io::Result<LaunchArgs> {
    parse_launch_args(std::env::args().skip(1))
}

/// Parses the default launch flags from an argument iterator.
pub fn parse_launch_args<I, S>(args: I) -> std::io::Result<LaunchArgs>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = LaunchArgs::default();

    let mut args = args.into_iter().peekable();
    if args
        .peek()
        .is_some_and(|argument| crate::extension_link::parse(argument.as_ref()).is_some())
    {
        args.next();
        if args.peek().is_none() {
            return Ok(parsed);
        }
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "open extension links separately from command-line flags",
        ));
    }
    while let Some(arg) = args.next() {
        match arg.as_ref() {
            "--headless" => parsed.headless = true,
            "--dev" => parsed.dev = true,
            "--no-frontend" => parsed.no_frontend = true,
            "--show-output" => parsed.show_output = true,
            "--no-remote" => parsed.no_remote = true,
            "--extension-dev" => {
                let package = args
                    .next()
                    .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "--extension-dev requires a package ID"))?;
                if parsed.extension_development.is_some() {
                    return Err(Error::new(ErrorKind::InvalidInput, "choose one development package"));
                }
                parsed.extension_development = Some(package.as_ref().parse().map_err(Error::other)?);
            }
            flag @ ("--install-extension" | "--stage-extension") => {
                let path = args
                    .next()
                    .filter(|value| !value.as_ref().is_empty() && !value.as_ref().starts_with("--"))
                    .ok_or_else(|| Error::new(ErrorKind::InvalidInput, format!("{flag} requires a path")))?;
                let path = PathBuf::from(path.as_ref());
                parsed.extension_launch.push(if flag == "--install-extension" {
                    ExtensionLaunchOperation::Install(path)
                } else {
                    ExtensionLaunchOperation::Stage(path)
                });
            }
            "--export-extension-registry" => {
                let path = args
                    .next()
                    .filter(|value| !value.as_ref().is_empty() && !value.as_ref().starts_with("--"))
                    .ok_or_else(|| {
                        Error::new(
                            ErrorKind::InvalidInput,
                            "--export-extension-registry requires an output path",
                        )
                    })?;
                parsed
                    .extension_launch
                    .push(ExtensionLaunchOperation::ExportRegistry(PathBuf::from(path.as_ref())));
            }
            flag @ ("--enable-extension" | "--update-extension" | "--review-extension-native") => {
                let missing = || Error::new(ErrorKind::InvalidInput, format!("{flag} requires a package and digest"));
                let package = args
                    .next()
                    .ok_or_else(missing)?
                    .as_ref()
                    .parse()
                    .map_err(Error::other)?;
                let digest = args
                    .next()
                    .ok_or_else(missing)?
                    .as_ref()
                    .parse()
                    .map_err(Error::other)?;
                let selection = PackageSelection { package, digest };
                parsed.extension_launch.push(match flag {
                    "--enable-extension" => ExtensionLaunchOperation::Enable(selection),
                    "--update-extension" => ExtensionLaunchOperation::Update(selection),
                    _ => {
                        let output = args
                            .next()
                            .filter(|value| !value.as_ref().is_empty() && !value.as_ref().starts_with("--"))
                            .ok_or_else(|| {
                                Error::new(
                                    ErrorKind::InvalidInput,
                                    "--review-extension-native requires an output path",
                                )
                            })?;
                        ExtensionLaunchOperation::ReviewNative {
                            selection,
                            output: PathBuf::from(output.as_ref()),
                        }
                    }
                });
            }
            "--approve-extension-native" => {
                let missing = || {
                    Error::new(
                        ErrorKind::InvalidInput,
                        "--approve-extension-native requires a review path and executable digest",
                    )
                };
                let review = args
                    .next()
                    .filter(|value| !value.as_ref().is_empty() && !value.as_ref().starts_with("--"))
                    .ok_or_else(missing)?;
                let executable = args
                    .next()
                    .ok_or_else(missing)?
                    .as_ref()
                    .parse()
                    .map_err(Error::other)?;
                parsed.extension_launch.push(ExtensionLaunchOperation::ApproveNative {
                    review: PathBuf::from(review.as_ref()),
                    executable,
                });
            }
            flag @ ("--disable-extension" | "--remove-extension") => {
                let package = args
                    .next()
                    .ok_or_else(|| Error::new(ErrorKind::InvalidInput, format!("{flag} requires a package")))?
                    .as_ref()
                    .parse()
                    .map_err(Error::other)?;
                parsed.extension_launch.push(if flag == "--disable-extension" {
                    ExtensionLaunchOperation::Disable(package)
                } else {
                    ExtensionLaunchOperation::Remove(package)
                });
            }
            "--export-extension-host" => {
                let path = args
                    .next()
                    .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "--export-extension-host requires a path"))?;
                if path.as_ref().is_empty() || parsed.export_extension_host.is_some() {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "--export-extension-host requires one output path",
                    ));
                }
                parsed.export_extension_host = Some(PathBuf::from(path.as_ref()));
            }
            "--export-extension-sdk" => {
                let path = args.next().ok_or_else(|| {
                    Error::new(ErrorKind::InvalidInput, "--export-extension-sdk requires a directory")
                })?;
                if path.as_ref().is_empty() || parsed.export_extension_sdk.is_some() {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "--export-extension-sdk requires one output directory",
                    ));
                }
                parsed.export_extension_sdk = Some(PathBuf::from(path.as_ref()));
            }
            "--automation-shutdown-file" => {
                let path = args
                    .next()
                    .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "--automation-shutdown-file requires a path"))?;
                parsed.automation_shutdown_file = Some(PathBuf::from(path.as_ref()));
            }
            "--automation-webview-debug-port" => {
                let port = args.next().ok_or_else(|| {
                    Error::new(
                        ErrorKind::InvalidInput,
                        "--automation-webview-debug-port requires a port",
                    )
                })?;
                parsed.automation_webview_debug_port =
                    Some(port.as_ref().parse().map_err(|_| {
                        Error::new(ErrorKind::InvalidInput, "automation WebView port must be 1..=65535")
                    })?);
            }
            "--help" | "-h" => parsed.show_help = true,
            other => {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    format!("unknown argument '{other}'. Use --help for supported flags."),
                ));
            }
        }
    }

    parsed.validate_webview_automation()?;
    parsed.validate_extension_export()?;
    Ok(parsed)
}

impl LaunchArgs {
    fn validate_extension_export(&self) -> std::io::Result<()> {
        if self.export_extension_host.is_some() && self.export_extension_sdk.is_some() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "choose one extension export format",
            ));
        }
        if self.extension_development.is_some()
            && (self.export_extension_host.is_some() || self.export_extension_sdk.is_some())
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "offline SDK export and local extension development use separate launches",
            ));
        }
        Ok(())
    }

    fn validate_webview_automation(&self) -> std::io::Result<()> {
        if self.automation_webview_debug_port.is_some()
            && (!cfg!(all(target_os = "windows", debug_assertions))
                || self.headless
                || !self.no_remote
                || !self
                    .automation_shutdown_file
                    .as_ref()
                    .is_some_and(|path| path.is_absolute() && path.parent().is_some()))
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "WebView automation requires a debug Windows desktop build, --no-remote and an absolute --automation-shutdown-file",
            ));
        }
        Ok(())
    }
}

/// Creates the app's default new-project engine and launches it through the default host runtime.
pub fn launch_with_args<T, R>(args: LaunchArgs, tauri_context: tauri::Context<R>) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_with_ui_assets::<T, R>(args, tauri_context, &[])
}

/// Creates the app's default new-project engine and launches it through the default host runtime with bundled UI.
pub fn launch_with_ui_assets<T, R>(
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    ui_assets: &'static [UiAsset],
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_with_ui_assets_and_dev_server::<T, R>(args, tauri_context, ui_assets, None)
}

/// Creates the app's default new-project engine and launches it through the default host runtime with bundled UI and
/// an optional frontend dev server.
pub fn launch_with_ui_assets_and_dev_server<T, R>(
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    ui_assets: &'static [UiAsset],
    dev_server: Option<FrontendDevServerConfig>,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_with_config::<T, R>(
        args,
        tauri_context,
        DesktopHostConfig {
            ui_server: UiServerConfig {
                frontend_assets: ui_assets,
                ..Default::default()
            },
            dev_server,
        },
    )
}

/// Creates a new-project engine and launches it with app-provided shared host defaults.
pub fn launch_with_config<T, R>(
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    config: DesktopHostConfig,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_with_engine_factory(
        create_new_project_engine::<T>,
        args,
        tauri_context,
        config,
        HostServices::default(),
    )
}

/// Launches a caller-provided engine through the default desktop or headless host runtime.
pub fn launch_engine_with_args<T, R>(
    engine: Engine<T>,
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_engine_with_ui_assets(engine, args, tauri_context, &[])
}

/// Launches a caller-provided engine through the default desktop or headless host runtime with bundled UI assets.
pub fn launch_engine_with_ui_assets<T, R>(
    engine: Engine<T>,
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    ui_assets: &'static [UiAsset],
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_engine_with_ui_assets_and_dev_server(engine, args, tauri_context, ui_assets, None)
}

/// Launches a caller-provided engine through the default desktop or headless host runtime with bundled UI assets and
/// an optional frontend dev server.
pub fn launch_engine_with_ui_assets_and_dev_server<T, R>(
    engine: Engine<T>,
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    ui_assets: &'static [UiAsset],
    dev_server: Option<FrontendDevServerConfig>,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_engine_with_config(
        engine,
        args,
        tauri_context,
        DesktopHostConfig {
            ui_server: UiServerConfig {
                frontend_assets: ui_assets,
                ..Default::default()
            },
            dev_server,
        },
    )
}

/// Launches a caller-provided engine with app-provided shared host defaults.
pub fn launch_engine_with_config<T, R>(
    engine: Engine<T>,
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    host_config: DesktopHostConfig,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_engine_with_services(engine, args, tauri_context, host_config, HostServices::default())
}

/// Launches a caller-provided engine with a host-owned native presentation lifecycle.
///
/// Preparation runs on the UI thread after the transparent editor window is constructed.
/// The returned task runs on its dedicated worker. Exit waits asynchronously for task
/// retirement, then joins after the event loop returns. Headless mode never prepares the task.
pub fn launch_engine_with_native_presentation<T, R>(
    engine: Engine<T>,
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    host_config: DesktopHostConfig,
    presentation: impl FnOnce(ProductionRuntime<T>) -> std::io::Result<NativePresentation<R>> + Send + 'static,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_engine_with_services(
        engine,
        args,
        tauri_context,
        host_config,
        HostServices::default().with_native_presentation(presentation),
    )
}

/// Launches a provided engine with mode-specific services on the shared authoritative host.
pub fn launch_engine_with_services<T, R>(
    engine: Engine<T>,
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    host_config: DesktopHostConfig,
    services: HostServices<T, R>,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    launch_with_engine_factory(|| Ok(engine), args, tauri_context, host_config, services)
}

fn launch_with_engine_factory<T, R>(
    create_engine: impl FnOnce() -> Result<Engine<T>, String>,
    args: LaunchArgs,
    tauri_context: tauri::Context<R>,
    host_config: DesktopHostConfig,
    services: HostServices<T, R>,
) -> std::io::Result<()>
where
    T: ProjectLifecycle + 'static,
    R: Runtime,
{
    args.validate_webview_automation()?;
    args.validate_extension_export()?;
    if let Some(directory) = &args.export_extension_sdk {
        let description = golden_engine::extensions::describe_host::<T>().map_err(Error::other)?;
        return golden_engine::extensions::SdkExport::host(&description)
            .map_err(Error::other)?
            .write_to(directory);
    }
    if let Some(path) = &args.export_extension_host {
        let description = golden_engine::extensions::describe_host::<T>().map_err(Error::other)?;
        let bytes = description.canonical_bytes().map_err(Error::other)?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut candidate = tempfile::NamedTempFile::new_in(parent)?;
        candidate.write_all(&bytes)?;
        candidate.as_file().sync_all()?;
        candidate.persist_noclobber(path).map_err(|error| error.error)?;
        return Ok(());
    }

    let HostServices {
        extension_index,
        presentation,
        headless,
        background,
        desktop_plugins,
        desktop_updates,
    } = services;
    if let Some(path) = args.automation_shutdown_file.as_ref()
        && path.exists()
    {
        return Err(Error::new(
            ErrorKind::AlreadyExists,
            format!("automation shutdown file already exists: {}", path.display()),
        ));
    }

    let engine = create_engine().map_err(Error::other)?;
    let DesktopHostConfig {
        ui_server: mut config,
        dev_server,
    } = host_config;
    let app_data_dir = default_app_data_dir::<T>()?;
    config
        .extension_profile
        .get_or_insert_with(|| app_data_dir.join("extensions"));
    config.extension_launch.extend(args.extension_launch.iter().cloned());
    config.preferences = Some(UiPreferencesConfig {
        file_path: app_data_dir.join(T::preferences_file_name()),
        default_data_folder: app_data_dir.to_string_lossy().to_string(),
    });
    let frontend_assets = if args.no_frontend || args.dev {
        &[]
    } else {
        config.frontend_assets
    };
    apply_listener_overrides(
        &mut config,
        std::env::var("GC_UI_BIND").ok().as_deref(),
        std::env::var("GC_UI_ALLOWED_HOSTS").ok().as_deref(),
        args.no_remote,
    );

    let endpoint = resolve_ui_endpoint(&config.bind_addr);
    config.frontend_assets = frontend_assets;

    let configured_frontend_url = std::env::var("GC_UI_FRONTEND_URL")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let frontend_url = configured_frontend_url
        .clone()
        .unwrap_or_else(|| default_frontend_url(&endpoint, frontend_assets, args.dev, dev_server));
    configure_frontend_origin(&mut config, &args, &frontend_url, configured_frontend_url.is_some())?;
    let development = args.extension_development;

    if args.headless {
        let shutdown = config.shutdown.clone().unwrap_or_default();
        config.shutdown = Some(shutdown.clone());
        let watcher = crate::headless_shutdown::ShutdownFileWatcher::start(args.automation_shutdown_file, shutdown)?;
        let dev_server_process = if args.dev && configured_frontend_url.is_none() {
            spawn_frontend_dev_server(dev_server, &frontend_url, &endpoint.connect_addr, args.show_output)?
        } else {
            None
        };

        // Headless mode renders no frontend. A requested dev server is already gated by
        // `spawn_frontend_dev_server`; bundled assets start with the UI server below.
        let run_result = run_with_ui_server_config_and_ready(engine, config, move |runtime| {
            let development = development
                .map(|package| DevelopmentServer::start(runtime.clone(), package, Default::default()))
                .transpose()?;
            if let Some(listener) = &development {
                listener.print_address()?;
            }
            let shared = background.map(|factory| factory(runtime.clone())).transpose()?;
            let mode = headless.map(|factory| factory(runtime)).transpose()?;
            Ok((development, shared, mode))
        });
        drop(dev_server_process);
        let watched = watcher.map_or(Ok(()), |watcher| watcher.finish());
        return run_result.and(watched);
    }

    let shutdown = config.shutdown.clone().unwrap_or_default();
    config.shutdown = Some(shutdown.clone());
    let _shutdown_on_exit = DesktopServerShutdown(shutdown.clone());
    let (startup_tx, startup_rx) = mpsc::channel::<std::io::Result<()>>();
    let (runtime_tx, runtime_rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let result = run_with_ui_server_config_and_ready(engine, config, move |runtime| {
            let _ = runtime_tx.send(runtime);
            Ok(())
        });
        let _ = startup_tx.send(result);
    });

    match startup_rx.recv_timeout(Duration::from_millis(250)) {
        Ok(result) => return result,
        Err(RecvTimeoutError::Disconnected) => {
            return Err(Error::other("ui server thread exited before startup completed"));
        }
        Err(RecvTimeoutError::Timeout) => {}
    }

    wait_for_ui_server(&endpoint.connect_addr, UI_STARTUP_TIMEOUT)?;

    let runtime = runtime_rx
        .recv_timeout(UI_STARTUP_TIMEOUT)
        .map_err(|error| Error::other(format!("authoritative runtime was not ready: {error}")))?;
    let extension_host = std::sync::Arc::new(runtime.extension_registry().description().clone());
    let development = development
        .map(|package| DevelopmentServer::start(runtime.clone(), package, Default::default()))
        .transpose()?;
    if let Some(listener) = &development {
        listener.print_address()?;
    }
    let ai = crate::ai::GenerationHost::new(runtime.clone());
    let extension_manager = crate::extension_manager::LocalExtensionManager::new(
        runtime.clone(),
        development,
        extension_index.map(|index| index.with_cache_dir(&app_data_dir)),
    );
    let background = background.map(|factory| factory(runtime.clone())).transpose()?;
    let presentation = presentation.map(|factory| factory(runtime)).transpose()?;

    let dev_server_process = if args.dev && configured_frontend_url.is_none() {
        spawn_frontend_dev_server(dev_server, &frontend_url, &endpoint.connect_addr, args.show_output)?
    } else {
        None
    };

    if let Some(connect_addr) = url_connect_addr(&frontend_url)
        && let Err(err) = wait_for_ui_server(&connect_addr, UI_STARTUP_TIMEOUT)
    {
        eprintln!(
            "warning: frontend UI at {frontend_url} was not reachable yet ({err}); continuing and launching Tauri anyway"
        );
    }

    let run_result = run_tauri(
        &frontend_url,
        T::application_display_name().to_string(),
        tauri_context,
        app_data_dir.join("window-state.json"),
        crate::desktop_window::WindowAutomation {
            shutdown_file: args.automation_shutdown_file,
            webview_debug_port: args.automation_webview_debug_port,
        },
        WindowServices {
            ai,
            extension_host,
            extension_manager,
            native_presentation: presentation,
            plugins: desktop_plugins,
            updates: desktop_updates.filter(|_| !frontend_assets.is_empty() && configured_frontend_url.is_none()),
        },
    );
    drop(background);
    drop(dev_server_process);
    shutdown.request();
    let server_result = startup_rx
        .recv_timeout(UI_STARTUP_TIMEOUT)
        .map_err(|error| Error::other(format!("UI server did not finish shutting down: {error}")))
        .and_then(|result| result);
    run_result.and(server_result)
}

struct DesktopServerShutdown(UiServerShutdown);

impl Drop for DesktopServerShutdown {
    fn drop(&mut self) {
        self.0.request();
    }
}

fn default_app_data_dir<T: ProjectLifecycle>() -> std::io::Result<PathBuf> {
    let mut dir = environment_data_dir_override()
        .or_else(dirs::data_dir)
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "could not resolve the app data directory"))?;
    let app_dir_name = T::app_data_directory_name().trim();
    if app_dir_name.is_empty() {
        dir.push(T::project_file_spec().normalized_display_name());
    } else {
        dir.push(app_dir_name);
    }
    Ok(dir)
}

fn environment_data_dir_override() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let value = env::var_os("APPDATA");
    #[cfg(not(target_os = "windows"))]
    let value = env::var_os("XDG_DATA_HOME");

    value
        .filter(|value| !value.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
}

fn print_usage() {
    let executable = std::env::args().next().unwrap_or_else(|| "app".to_string());
    let program_name = Path::new(&executable)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("app");

    println!(
        "Usage: {program_name} [--headless] [--dev] [--no-frontend] [--show-output] [--no-remote] [--automation-shutdown-file PATH]"
    );
    println!("  --headless   Run without launching the Tauri desktop window.");
    println!("  --dev   Launch against the frontend dev server instead of bundled UI assets.");
    println!("  --no-frontend  Launch Tauri against an external frontend instead of the bundled UI.");
    println!("  --show-output  Attach or create a console window for stdout/stderr logs.");
    println!("  --no-remote  Bind UI API to loopback only (blocks non-local browser access).");
    println!("  --automation-shutdown-file PATH  Stop the host when PATH appears.");
    println!("  --export-extension-host PATH  Write the supported extension contracts and exit.");
    println!("  --export-extension-sdk DIRECTORY  Write offline contracts, declarations and examples.");
    println!("  --export-extension-registry PATH  Write the live local extension registry at startup.");
    println!("  --extension-dev PACKAGE  Authorize a local development session for one package.");
    println!("  --install-extension PATH  Install and enable a local extension archive with its scoped permissions.");
    println!("  --stage-extension PATH  Import an archive for inspection or native approval without enabling it.");
    println!("  --review-extension-native PACKAGE DIGEST FILE  Write an exact native trust review.");
    println!("  --approve-extension-native FILE EXECUTABLE_DIGEST  Trust the reviewed helper with your OS privileges.");
    println!("  --enable-extension PACKAGE DIGEST  Enable an exact installed extension revision.");
    println!("  --update-extension PACKAGE DIGEST  Replace the enabled revision with an exact installed revision.");
    println!("  --disable-extension PACKAGE  Disable an extension.");
    println!("  --remove-extension PACKAGE  Disable an extension and remove its managed archives.");
    if cfg!(all(target_os = "windows", debug_assertions)) {
        println!(
            "  --automation-webview-debug-port PORT  Owned loopback WebView debugging; requires --no-remote and an absolute shutdown sentinel."
        );
    }
}

#[cfg(target_os = "windows")]
fn maybe_enable_output_console_from_env() -> std::io::Result<()> {
    let should_show_output = std::env::args_os().skip(1).any(|arg| {
        let arg = arg.to_string_lossy();
        arg == "--show-output" || arg == "--help" || arg == "-h"
    });

    if should_show_output {
        ensure_console_attached()?;
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn maybe_enable_output_console_from_env() -> std::io::Result<()> {
    Ok(())
}

#[cfg(target_os = "windows")]
fn ensure_console_attached() -> std::io::Result<()> {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const ERROR_ACCESS_DENIED: i32 = 5;

    unsafe extern "system" {
        fn AllocConsole() -> i32;
        fn AttachConsole(dw_process_id: u32) -> i32;
    }

    // Prefer the parent terminal when one exists so `cargo run -- --show-output`
    // stays in the same console instead of opening a second window.
    let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    if attached != 0 {
        return Ok(());
    }

    let attach_error = Error::last_os_error();
    if attach_error.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
        return Ok(());
    }

    let allocated = unsafe { AllocConsole() };
    if allocated != 0 {
        return Ok(());
    }

    let alloc_error = Error::last_os_error();
    if alloc_error.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
        return Ok(());
    }

    Err(alloc_error)
}

pub(super) fn force_loopback_bind_addr(bind_addr: &str) -> String {
    if let Ok(socket_addr) = bind_addr.parse::<SocketAddr>() {
        let loopback_ip = match socket_addr.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        };
        return SocketAddr::new(loopback_ip, socket_addr.port()).to_string();
    }

    bind_addr.to_string()
}

fn resolve_ui_endpoint(bind_addr: &str) -> UiEndpoint {
    if let Ok(socket_addr) = bind_addr.parse::<SocketAddr>() {
        let connect_ip = match socket_addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };

        let connect_addr = SocketAddr::new(connect_ip, socket_addr.port()).to_string();
        return UiEndpoint { connect_addr };
    }

    UiEndpoint {
        connect_addr: bind_addr.to_string(),
    }
}

fn wait_for_ui_server(connect_addr: &str, timeout: Duration) -> std::io::Result<()> {
    let started_at = Instant::now();
    let mut last_error = None::<std::io::Error>;

    while started_at.elapsed() < timeout {
        match TcpStream::connect(connect_addr) {
            Ok(stream) => {
                drop(stream);
                return Ok(());
            }
            Err(err) => last_error = Some(err),
        }
        thread::sleep(UI_PROBE_INTERVAL);
    }

    let details = last_error.map(|err| format!(": {err}")).unwrap_or_default();
    Err(Error::new(
        ErrorKind::TimedOut,
        format!(
            "ui server did not become reachable at {connect_addr} within {}ms{details}",
            timeout.as_millis()
        ),
    ))
}

fn url_connect_addr(url: &str) -> Option<String> {
    let parsed: Url = url.parse().ok()?;
    let host = parsed.host_str()?;
    let port = parsed.port_or_known_default()?;

    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };

    Some(format!("{host}:{port}"))
}

fn default_frontend_url(
    endpoint: &UiEndpoint,
    ui_assets: &[UiAsset],
    use_dev_server: bool,
    dev_server: Option<FrontendDevServerConfig>,
) -> String {
    if !use_dev_server && !ui_assets.is_empty() {
        return format!("http://{}/", endpoint.connect_addr);
    }

    dev_server
        .map(|config| config.url.to_string())
        .unwrap_or_else(detect_or_default_frontend_url)
}

fn configure_frontend_origin(
    config: &mut UiServerConfig,
    args: &LaunchArgs,
    frontend_url: &str,
    has_frontend_override: bool,
) -> std::io::Result<()> {
    if args.dev || args.no_frontend || has_frontend_override {
        let frontend: Url = frontend_url
            .parse()
            .map_err(|error| Error::new(ErrorKind::InvalidInput, error))?;
        config.allowed_origins.push(frontend.origin().ascii_serialization());
    }
    Ok(())
}

#[cfg(test)]
mod tests;

fn spawn_frontend_dev_server(
    dev_server: Option<FrontendDevServerConfig>,
    frontend_url: &str,
    backend_connect_addr: &str,
    show_output: bool,
) -> std::io::Result<Option<DevFrontendProcess>> {
    let Some(connect_addr) = url_connect_addr(frontend_url) else {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("invalid frontend dev server url '{frontend_url}'"),
        ));
    };

    if wait_for_ui_server(&connect_addr, Duration::from_millis(250)).is_ok() {
        return Ok(None);
    }

    let Some(dev_server) = dev_server else {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "no frontend dev server configuration was provided by the app shell",
        ));
    };

    let mut command = Command::new(npm_command_name());
    let backend: Url = format!("http://{backend_connect_addr}")
        .parse()
        .map_err(|error| Error::new(ErrorKind::InvalidInput, error))?;
    let backend_port = backend
        .port_or_known_default()
        .filter(|port| *port > 0)
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "invalid UI backend port"))?;
    command
        .arg("run")
        .arg(dev_server.npm_script)
        .env("VITE_GC_UI_BACKEND_PORT", backend_port.to_string())
        .current_dir(dev_server.working_dir);

    if show_output {
        command.stdin(Stdio::inherit());
        command.stdout(Stdio::inherit());
        command.stderr(Stdio::inherit());
    } else {
        command.stdin(Stdio::null());
        command.stdout(Stdio::null());
        command.stderr(Stdio::null());
    }

    let process = DevFrontendProcess::spawn(&mut command).map_err(|err| {
        Error::new(
            err.kind(),
            format!(
                "failed to start frontend dev server with '{} run {}' in {}: {err}",
                npm_command_name(),
                dev_server.npm_script,
                dev_server.working_dir
            ),
        )
    })?;

    match wait_for_ui_server(&connect_addr, UI_STARTUP_TIMEOUT) {
        Ok(()) => Ok(Some(process)),
        Err(err) => {
            drop(process);
            Err(Error::new(
                err.kind(),
                format!("frontend dev server at {frontend_url} did not become ready: {err}"),
            ))
        }
    }
}

fn npm_command_name() -> &'static str {
    if cfg!(windows) { "npm.cmd" } else { "npm" }
}

impl Drop for DevFrontendProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn detect_or_default_frontend_url() -> String {
    let candidates = [5173u16, 5174, 5175, 5176, 4173];
    for port in candidates {
        let connect_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port).to_string();
        if wait_for_ui_server(&connect_addr, Duration::from_millis(150)).is_ok() {
            return format!("http://localhost:{port}");
        }
    }

    "http://localhost:5173".to_string()
}
