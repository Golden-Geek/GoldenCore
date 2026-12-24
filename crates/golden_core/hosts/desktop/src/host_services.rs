//! App-owned services selected by host mode, separate from engine/project activation.
use crate::{DesktopUpdateConfig, NativePresentation};
use golden_engine::{app::ProjectLifecycle, application::ProductionRuntime};
use std::io;
use tauri::Runtime;

pub(crate) type PresentationFactory<T, R> =
    Box<dyn FnOnce(ProductionRuntime<T>) -> io::Result<NativePresentation<R>> + Send>;
pub(crate) type HeadlessFactory<T> = Box<dyn FnOnce(ProductionRuntime<T>) -> io::Result<Box<dyn Send>> + Send>;

/// Mode-specific services started only for the authoritative host runtime.
/// Factories run once after listener binding, never during project candidate validation.
pub struct HostServices<T: ProjectLifecycle, R: Runtime> {
    pub(crate) presentation: Option<PresentationFactory<T, R>>,
    pub(crate) headless: Option<HeadlessFactory<T>>,
    pub(crate) background: Option<HeadlessFactory<T>>,
    pub(crate) desktop_plugins: Vec<tauri::plugin::TauriPlugin<R>>,
    pub(crate) desktop_updates: Option<DesktopUpdateConfig>,
    pub(crate) extension_index: Option<crate::extension_releases::OfficialCatalog>,
}
impl<T: ProjectLifecycle, R: Runtime> Default for HostServices<T, R> {
    fn default() -> Self {
        Self {
            presentation: None,
            headless: None,
            background: None,
            desktop_plugins: Vec::new(),
            desktop_updates: None,
            extension_index: None,
        }
    }
}
impl<T: ProjectLifecycle, R: Runtime> HostServices<T, R> {
    /// Supply the product's verified catalog for discovery and source resolution.
    pub fn with_extension_index(self, index: crate::extension_releases::OfficialIndex) -> Self {
        self.with_extension_catalog(index.into())
    }

    /// Configure signed updates and a verified seed for the desktop extension manager.
    /// Cached envelopes live under the application's data directory.
    pub fn with_extension_catalog(mut self, catalog: crate::extension_releases::OfficialCatalog) -> Self {
        self.extension_index = Some(catalog);
        self
    }

    /// Enable release checks and signed updates for the bundled desktop workbench.
    pub fn with_desktop_updates(mut self, config: DesktopUpdateConfig) -> Self {
        self.desktop_updates = Some(config);
        self
    }

    /// Register app-owned desktop commands using Tauri's plugin and capability contracts.
    pub fn with_desktop_plugin(mut self, plugin: tauri::plugin::TauriPlugin<R>) -> Self {
        self.desktop_plugins.push(plugin);
        self
    }

    /// Attach native rendering to the desktop window; headless mode never invokes this factory.
    pub fn with_native_presentation(
        mut self,
        factory: impl FnOnce(ProductionRuntime<T>) -> io::Result<NativePresentation<R>> + Send + 'static,
    ) -> Self {
        self.presentation = Some(Box::new(factory));
        self
    }
    /// Start an app service in headless mode, retaining its guard for the server's lifetime.
    /// The factory and guard's Drop must return promptly; the guard owns cancellation and background retirement.
    pub fn with_headless<S: Send + 'static>(
        mut self,
        factory: impl FnOnce(ProductionRuntime<T>) -> io::Result<S> + Send + 'static,
    ) -> Self {
        self.headless = Some(Box::new(move |runtime| {
            factory(runtime).map(|service| Box::new(service) as Box<dyn Send>)
        }));
        self
    }

    /// Start an app service in either host mode after listener binding. The guard is retained
    /// for that host's lifetime and owns cancellation and background retirement.
    pub fn with_background<S: Send + 'static>(
        mut self,
        factory: impl FnOnce(ProductionRuntime<T>) -> io::Result<S> + Send + 'static,
    ) -> Self {
        self.background = Some(Box::new(move |runtime| {
            factory(runtime).map(|service| Box::new(service) as Box<dyn Send>)
        }));
        self
    }
}
