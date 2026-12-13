use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use golden_engine::{engine::Engine, node::Node};
use golden_extensions::{ExtensionDiscovery, ExtensionStore, HostCapabilities, StoreError};

/// Local extension package sources for one desktop or headless session.
#[derive(Clone, Debug)]
pub struct ExtensionHostConfig {
    store: PathBuf,
    capabilities: HostCapabilities,
    /// Explicit package roots for development. Installed packages take precedence.
    pub developer_directories: Vec<PathBuf>,
}

impl ExtensionHostConfig {
    /// Point Golden at a local package store and the application's extension capabilities.
    pub fn new(store: impl Into<PathBuf>, mut capabilities: HostCapabilities) -> Self {
        capabilities.apis.insert("golden.extensions".into(), 1);
        capabilities.apis.insert("golden.extensions.panels".into(), 1);
        capabilities.apis.insert("golden.extensions.panel-controls".into(), 1);
        capabilities.apis.insert("golden.extensions.records".into(), 1);
        if cfg!(feature = "extension-operations") {
            capabilities.apis.insert("golden.extensions.operations".into(), 1);
        } else {
            capabilities.apis.remove("golden.extensions.operations");
        }
        Self {
            store: store.into(),
            capabilities,
            developer_directories: Vec::new(),
        }
    }

    /// Install a local archive using the same capabilities as host startup.
    pub fn install(&self, archive: &Path) -> Result<PathBuf, StoreError> {
        ExtensionStore::new(&self.store).install(archive, &self.capabilities)
    }

    /// Path to the per-user package store configured by the host.
    pub fn store_path(&self) -> &Path {
        &self.store
    }

    /// Inspect packages on disk independently of the active startup catalog.
    pub fn installed(&self) -> Result<ExtensionDiscovery, StoreError> {
        ExtensionStore::new(&self.store).discover(&self.capabilities, &[])
    }

    /// Remove an installed package for future sessions.
    pub fn uninstall(&self, id: &str) -> Result<(), StoreError> {
        ExtensionStore::new(&self.store).uninstall(id)
    }

    pub(super) fn attach<T: Node>(&self, engine: &mut Engine<T>) {
        let discovery = match ExtensionStore::new(&self.store).discover(&self.capabilities, &self.developer_directories)
        {
            Ok(discovery) => discovery,
            Err(error) => {
                eprintln!("[extensions] {}: {error}", self.store.display());
                ExtensionDiscovery::default()
            }
        };
        for issue in &discovery.issues {
            eprintln!("[extensions] {}: {}", issue.source.display(), issue.error);
        }
        engine.set_extension_discovery(Some(Arc::new(discovery)));
    }
}
