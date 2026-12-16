//! Owned executable trees. Create, observe, wait and release these on an IO/background owner.
//! No shell, process-name adoption, elevation fallback, readiness or restart policy is provided.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use std::sync::Arc;
use std::{
    ffi::OsString,
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

mod creation;
pub use creation::CreateError;

#[cfg(windows)]
pub mod shared_handles;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod shared_mapping;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(windows)]
pub use windows::control::{CONTROL_HANDLE_ARGUMENT, ControlPipe, ControlPipeIo, take_inherited_control};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_control;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_launch;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use unix_control::{CONTROL_HANDLE_ARGUMENT, ControlPipe, ControlPipeIo, take_inherited_control};
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod unsupported;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use unsupported as platform;

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn owns_endpoint(process: &OwnedProcess, pipe: &ControlPipe) -> bool {
    process
        .1
        .as_ref()
        .zip(pipe.owner.as_ref())
        .is_some_and(|(process, endpoint)| Arc::ptr_eq(process, endpoint))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessWindow {
    #[default]
    Hidden,
    Normal,
    /// Ask the platform to show the initial window minimized without activating it.
    Minimized,
}

/// Explicit executable launch. Windows arguments follow the CRT/Rust argv convention.
#[derive(Clone, Debug)]
pub struct ProcessSpec {
    pub executable: PathBuf,
    pub arguments: Vec<OsString>,
    pub directory: Option<PathBuf>,
    /// None inherits the environment; Some replaces it, including Some(empty).
    pub environment: Option<Vec<(OsString, OsString)>>,
    pub window: ProcessWindow,
}
impl ProcessSpec {
    /// Validate launch encoding and bounds without creating a process or accessing an executable.
    pub fn validate(&self) -> io::Result<()> {
        platform::validate(self)
    }
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            arguments: vec![],
            directory: None,
            environment: None,
            window: ProcessWindow::Hidden,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootProcessState {
    Running,
    Exited(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessSnapshot {
    pub root_id: u32,
    pub root: RootProcessState,
    /// Windows job count or Linux cgroup occupancy (zero or one).
    pub active_processes: u32,
    /// Job accounting entries not matched to captured process lifetimes. This is conservative:
    /// Windows can count failed associations, so a nonzero value does not identify another PID.
    pub unobserved_processes: u32,
    /// Captured descendant handles that have not signalled completion yet.
    pub pending_observed_processes: u32,
    /// The native lifetime observer has continued its final exit event and stopped.
    pub observation_complete: bool,
}
impl ProcessSnapshot {
    pub fn tree_exited(self) -> bool {
        self.active_processes == 0
            && self.observation_complete
            && self.unobserved_processes == 0
            && self.pending_observed_processes == 0
            && matches!(self.root, RootProcessState::Exited(_))
    }
}

/// A process held before executing the target, with ownership of its descendant tree.
/// Dropping this value cancels execution; resume consumes it and preserves ownership.
pub struct SuspendedProcess(OwnedProcess);

/// A failed resume retains suspended ownership so the caller can prove bounded cleanup.
pub struct ResumeError {
    error: io::Error,
    process: Box<SuspendedProcess>,
}
impl ResumeError {
    pub fn into_parts(self) -> (io::Error, SuspendedProcess) {
        (self.error, *self.process)
    }
}
impl std::fmt::Debug for ResumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::fmt::Display for ResumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for ResumeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}
impl SuspendedProcess {
    pub fn create(spec: &ProcessSpec) -> Result<Self, CreateError> {
        platform::Process::create(spec)
            .map(|process| Self(OwnedProcess::new(process)))
            .map_err(|error| error.map_owner(OwnedProcess::new))
    }

    /// Creates an owned process held before execution with one inherited control endpoint.
    /// The helper receives its endpoint as the last argument.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub fn create_with_control(spec: &ProcessSpec) -> Result<(Self, ControlPipe), CreateError> {
        #[cfg(windows)]
        let (control, child) = windows::control::pair()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let (control, child) = unix_control::pair()?;
        let process =
            platform::Process::create_with_control(spec, child).map_err(|error| error.map_owner(OwnedProcess::new))?;
        Ok(Self::bind_control(process, control))
    }

    /// Holds a native executable before execution, resolving its image from
    /// the verified file handle. The pathname in the spec is used for argv.
    #[cfg(target_os = "linux")]
    pub fn create_with_control_image(
        spec: &ProcessSpec,
        image: &std::fs::File,
    ) -> Result<(Self, ControlPipe), CreateError> {
        let (control, child) = unix_control::pair()?;
        let process = platform::Process::create_with_image(spec, child, image)
            .map_err(|error| error.map_owner(OwnedProcess::new))?;
        Ok(Self::bind_control(process, control))
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    fn bind_control(process: platform::Process, mut control: ControlPipe) -> (Self, ControlPipe) {
        let owner = Arc::new(());
        control.owner = Some(owner.clone());
        (Self(OwnedProcess(process, Some(owner))), control)
    }
    pub fn id(&self) -> u32 {
        self.0.id()
    }
    pub fn snapshot(&self) -> io::Result<ProcessSnapshot> {
        self.0.snapshot()
    }
    pub fn resume(self) -> Result<OwnedProcess, ResumeError> {
        let mut process = self.0;
        if let Err(error) = process.0.resume() {
            return Err(ResumeError {
                error,
                process: Box::new(Self(process)),
            });
        }
        Ok(process)
    }
    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        self.0.terminate(exit_code)
    }
    pub fn wait_tree(&self, timeout: Duration) -> io::Result<bool> {
        self.0.wait_tree(timeout)
    }
}

/// Checks whether this Linux process runs in a writable cgroup v2 scope.
/// Creation still verifies each helper's actual attachment.
#[cfg(target_os = "linux")]
pub fn has_delegated_native_scope() -> bool {
    platform::has_delegated_scope()
}

/// Checks whether the process has ordinary credentials for macOS native ownership.
#[cfg(target_os = "macos")]
pub fn has_macos_native_owner() -> bool {
    platform::available()
}

/// Sole ownership of a launched process tree, not proof that an app/sender is ready.
/// Drop requests tree termination without waiting. Keep the owner and use wait_tree to prove retirement.
pub struct OwnedProcess(
    platform::Process,
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))] Option<Arc<()>>,
);
impl OwnedProcess {
    fn new(process: platform::Process) -> Self {
        Self(
            process,
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            None,
        )
    }

    pub fn id(&self) -> u32 {
        self.0.id()
    }
    pub fn snapshot(&self) -> io::Result<ProcessSnapshot> {
        self.0.snapshot()
    }
    /// Post nonblocking WM_CLOSE requests to owned top-level windows only. The count is requests,
    /// not acknowledgements. Headless/console apps can have no windows and need an app-owned signal.
    pub fn request_close(&self) -> io::Result<u32> {
        self.0.request_close()
    }
    pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
        self.0.terminate(exit_code)
    }
    /// Worker-only bounded wait. A missed transient descendant leaves retirement unverified rather
    /// than converting job accounting into a process-completion barrier. Snapshot exposes that gap.
    pub fn wait_tree(&self, timeout: Duration) -> io::Result<bool> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "process wait deadline overflow"))?;
        loop {
            if self.snapshot()?.tree_exited() {
                return Ok(true);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
        }
    }
}
