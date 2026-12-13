use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

use crate::{
    ExtensionPackage, PackageError,
    manifest::valid_namespace,
    package::{at, io_error},
};

#[derive(Clone, Debug, Default)]
pub struct HostCapabilities {
    pub apis: BTreeMap<String, u32>,
    pub extension_points: BTreeSet<String>,
}

impl HostCapabilities {
    pub fn check(&self, package: &ExtensionPackage) -> Result<(), StoreError> {
        let manifest = package.manifest();
        for (api, required) in &manifest.requires {
            let available = self.apis.get(api).copied();
            if available != Some(*required) {
                return Err(StoreError::ApiVersion {
                    api: api.clone(),
                    required: *required,
                    available,
                });
            }
        }
        for contribution in &manifest.contributions {
            if !self.extension_points.contains(&contribution.point) {
                return Err(StoreError::UnknownPoint(contribution.point.clone()));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error(transparent)]
    Package(#[from] PackageError),
    #[error("requires host API `{api}` version {required} (available: {available:?})")]
    ApiVersion {
        api: String,
        required: u32,
        available: Option<u32>,
    },
    #[error("unknown app extension point `{0}`")]
    UnknownPoint(String),
    #[error("extension `{0}` already exists")]
    Duplicate(String),
    #[error("installed folder does not match package ID `{0}`")]
    WrongFolder(String),
    #[error("`{0}` is not an installed extension package")]
    NotInstalled(String),
}

#[derive(Debug)]
pub struct DiscoveryIssue {
    pub source: PathBuf,
    pub package_id: Option<String>,
    pub error: StoreError,
}

/// The immutable active catalog for a host startup.
#[derive(Debug, Default)]
pub struct ExtensionDiscovery {
    packages: BTreeMap<String, ExtensionPackage>,
    pub issues: Vec<DiscoveryIssue>,
}

impl ExtensionDiscovery {
    pub fn get(&self, package_id: &str) -> Option<&ExtensionPackage> {
        self.packages.get(package_id)
    }

    pub fn packages(&self) -> impl Iterator<Item = &ExtensionPackage> {
        self.packages.values()
    }
}

/// Local package store. Apps choose the store path and opt in to developer roots at startup.
#[derive(Debug)]
pub struct ExtensionStore {
    root: PathBuf,
}

impl ExtensionStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Remove an installed package from discovery. Developer folders and project files
    /// are outside the store and cannot be selected by this operation.
    pub fn uninstall(&self, id: &str) -> Result<(), StoreError> {
        if !valid_namespace(id) {
            return Err(StoreError::NotInstalled(id.into()));
        }
        let package = self.root.join(id);
        let metadata = match fs::symlink_metadata(&package) {
            Ok(metadata) if metadata.file_type().is_dir() => metadata,
            Ok(_) => return Err(StoreError::NotInstalled(id.into())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(StoreError::NotInstalled(id.into())),
            Err(error) => return Err(io_error(&package, error).into()),
        };
        // A junction is a directory reparse point on Windows and may name a developer folder.
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(StoreError::NotInstalled(id.into()));
            }
        }
        #[cfg(not(windows))]
        let _ = metadata;
        let trash = at(
            &self.root,
            tempfile::Builder::new().prefix(".uninstall-").tempdir_in(&self.root),
        )?;
        // Publish the removal only when the whole package has moved outside discovery.
        at(&package, fs::rename(&package, trash.path().join(id)))?;
        Ok(())
    }

    /// Validate before publishing. Failed writes leave the active package directory intact.
    pub fn install(&self, archive: &Path, host: &HostCapabilities) -> Result<PathBuf, StoreError> {
        let package = ExtensionPackage::from_archive(archive)?;
        host.check(&package)?;
        let id = &package.manifest().id;
        at(&self.root, fs::create_dir_all(&self.root))?;
        let destination = self.root.join(id);
        match fs::symlink_metadata(&destination) {
            Ok(_) => return Err(StoreError::Duplicate(id.clone())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&destination, error).into()),
        }
        // The dot prefix makes staging invisible to discovery, even across processes.
        let staging = at(
            &self.root,
            tempfile::Builder::new().prefix(".install-").tempdir_in(&self.root),
        )?;
        for (relative, bytes) in package.files() {
            let path = staging.path().join(relative);
            if let Some(parent) = path.parent() {
                at(parent, fs::create_dir_all(parent))?;
            }
            at(&path, fs::write(&path, bytes))?;
        }
        match fs::rename(staging.path(), &destination) {
            Ok(()) => Ok(destination),
            Err(_) if destination.exists() => Err(StoreError::Duplicate(id.clone())),
            Err(error) => Err(io_error(&destination, error).into()),
        }
    }

    /// Installed packages take precedence. Explicit developer roots are visited in supplied order.
    /// A broken package receives its own diagnostic and leaves other packages available.
    pub fn discover(
        &self,
        host: &HostCapabilities,
        developer_roots: &[PathBuf],
    ) -> Result<ExtensionDiscovery, StoreError> {
        let mut discovery = ExtensionDiscovery::default();
        match fs::read_dir(&self.root) {
            Ok(entries) => {
                let mut paths = Vec::new();
                for entry in entries {
                    let entry = at(&self.root, entry)?;
                    if !entry.file_name().to_string_lossy().starts_with('.') {
                        paths.push(entry.path());
                    }
                }
                paths.sort();
                for path in paths {
                    discovery.register(path, host, true);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&self.root, error).into()),
        }
        for path in developer_roots {
            discovery.register(path.clone(), host, false);
        }
        Ok(discovery)
    }
}

impl ExtensionDiscovery {
    fn register(&mut self, source: PathBuf, host: &HostCapabilities, installed: bool) {
        let mut package_id = None;
        let result = (|| {
            let package = ExtensionPackage::from_directory(&source)?;
            let id = package.manifest().id.clone();
            package_id = Some(id.clone());
            if installed && source.file_name().and_then(|name| name.to_str()) != Some(id.as_str()) {
                return Err(StoreError::WrongFolder(id));
            }
            host.check(&package)?;
            match self.packages.entry(id) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(package);
                    Ok(())
                }
                std::collections::btree_map::Entry::Occupied(slot) => Err(StoreError::Duplicate(slot.key().clone())),
            }
        })();
        if let Err(error) = result {
            self.issues.push(DiscoveryIssue {
                source,
                package_id,
                error,
            });
        }
    }
}
