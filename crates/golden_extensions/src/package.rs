use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{ExtensionManifest, MANIFEST_FILE, ManifestError};

const MAX_FILES: usize = 512;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_PACKED_BYTES: usize = MAX_BYTES.div_ceil(3) * 4 + 256 * 1024;
const PACK_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum PackageError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("invalid package JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("package format {0} is unsupported (expected {PACK_FORMAT_VERSION})")]
    Format(u32),
    #[error("invalid portable package path: {0}")]
    Path(String),
    #[error("package entries must be regular files or directories: {0}")]
    FileType(PathBuf),
    #[error("duplicate package path: {0}")]
    DuplicatePath(String),
    #[error("package exceeds the byte or entry limit")]
    Limit,
    #[error("missing package file: {0}")]
    Missing(String),
    #[error("invalid {kind} entry point: {path}")]
    Entry { kind: &'static str, path: String },
    #[error("invalid base64 data for package file: {0}")]
    Encoding(String),
}

pub(crate) fn at<T>(path: &Path, result: io::Result<T>) -> Result<T, PackageError> {
    result.map_err(|source| io_error(path, source))
}

pub(crate) fn io_error(path: &Path, source: io::Error) -> PackageError {
    PackageError::Io {
        path: path.to_owned(),
        source,
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PackedPackage {
    format_version: u32,
    files: Vec<PackedFile>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PackedFile {
    path: String,
    data: String,
}

/// Validated package snapshot. Asset consumers and the installer use the same bytes,
/// even if the original developer folder changes after discovery.
#[derive(Clone, Debug)]
pub struct ExtensionPackage {
    manifest: Arc<ExtensionManifest>,
    files: Arc<BTreeMap<String, Vec<u8>>>,
}

impl ExtensionPackage {
    pub fn from_directory(directory: &Path) -> Result<Self, PackageError> {
        let metadata = at(directory, fs::symlink_metadata(directory))?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(PackageError::FileType(directory.to_owned()));
        }
        let mut files = BTreeMap::new();
        let mut budget = DirectoryBudget {
            bytes: MAX_BYTES,
            entries: MAX_FILES,
        };
        collect(directory, "", &mut files, &mut budget)?;
        Self::from_files(files)
    }

    pub fn from_archive(path: &Path) -> Result<Self, PackageError> {
        if !at(path, fs::metadata(path))?.is_file() {
            return Err(PackageError::FileType(path.to_owned()));
        }
        let bytes = read_bounded(path, MAX_PACKED_BYTES)?;
        let packed: PackedPackage = serde_json::from_slice(&bytes)?;
        if packed.format_version != PACK_FORMAT_VERSION {
            return Err(PackageError::Format(packed.format_version));
        }
        if packed.files.len() > MAX_FILES {
            return Err(PackageError::Limit);
        }
        let mut remaining = MAX_BYTES;
        let mut files = BTreeMap::new();
        for file in packed.files {
            validate_path(&file.path)?;
            let bytes = STANDARD
                .decode(file.data)
                .map_err(|_| PackageError::Encoding(file.path.clone()))?;
            remaining = remaining.checked_sub(bytes.len()).ok_or(PackageError::Limit)?;
            if files.contains_key(&file.path) {
                return Err(PackageError::DuplicatePath(file.path));
            }
            files.insert(file.path, bytes);
        }
        Self::from_files(files)
    }

    /// Writes a deterministic single-file archive for distribution.
    pub fn write_archive(&self, path: &Path) -> Result<(), PackageError> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staging = at(parent, tempfile::NamedTempFile::new_in(parent))?;
        let files = self
            .files
            .iter()
            .map(|(path, bytes)| PackedFile {
                path: path.clone(),
                data: STANDARD.encode(bytes),
            })
            .collect();
        serde_json::to_writer(
            staging.as_file_mut(),
            &PackedPackage {
                format_version: PACK_FORMAT_VERSION,
                files,
            },
        )?;
        at(path, staging.as_file().sync_all())?;
        at(path, staging.persist(path).map_err(|error| error.error))?;
        Ok(())
    }

    pub fn manifest(&self) -> &ExtensionManifest {
        &self.manifest
    }

    pub fn asset(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files.iter().map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
    }

    fn from_files(files: BTreeMap<String, Vec<u8>>) -> Result<Self, PackageError> {
        let mut entries = BTreeSet::new();
        for path in files.keys() {
            entries.insert(path.as_str());
            for (separator, _) in path.match_indices('/') {
                let directory = &path[..separator];
                if files.contains_key(directory) {
                    return Err(PackageError::DuplicatePath(directory.to_owned()));
                }
                entries.insert(directory);
            }
        }
        if entries.len() > MAX_FILES {
            return Err(PackageError::Limit);
        }
        let manifest = files
            .get(MANIFEST_FILE)
            .ok_or_else(|| PackageError::Missing(MANIFEST_FILE.into()))?;
        let manifest: ExtensionManifest = serde_json::from_slice(manifest)?;
        manifest.validate()?;
        validate_path(&manifest.id)?;
        let package = Self {
            manifest: Arc::new(manifest),
            files: Arc::new(files),
        };
        for panel in &package.manifest.panels {
            package.validate_entry(&panel.entry, ".html", |bytes| std::str::from_utf8(bytes).is_ok())?;
        }
        for operation in &package.manifest.operations {
            package.validate_entry(&operation.module, ".wasm", |bytes| {
                bytes.starts_with(b"\0asm\x01\0\0\0")
            })?;
        }
        Ok(package)
    }

    fn validate_entry(
        &self,
        path: &str,
        suffix: &'static str,
        content: impl FnOnce(&[u8]) -> bool,
    ) -> Result<(), PackageError> {
        validate_path(path)?;
        let bytes = self.asset(path).ok_or_else(|| PackageError::Missing(path.into()))?;
        if !path.ends_with(suffix) || !content(bytes) {
            return Err(PackageError::Entry {
                kind: suffix,
                path: path.into(),
            });
        }
        Ok(())
    }
}

struct DirectoryBudget {
    bytes: usize,
    entries: usize,
}

fn collect(
    directory: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    budget: &mut DirectoryBudget,
) -> Result<(), PackageError> {
    for entry in at(directory, fs::read_dir(directory))? {
        budget.entries = budget.entries.checked_sub(1).ok_or(PackageError::Limit)?;
        let entry = at(directory, entry)?;
        let path = entry.path();
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| PackageError::Path(path.display().to_string()))?;
        let relative = format!("{prefix}{name}");
        validate_path(&relative)?;
        let metadata = at(&path, fs::symlink_metadata(&path))?;
        if is_link(&metadata) {
            return Err(PackageError::FileType(path));
        }
        if metadata.is_dir() {
            collect(&path, &format!("{relative}/"), files, budget)?;
        } else if metadata.is_file() {
            let bytes = read_bounded(&path, budget.bytes)?;
            budget.bytes -= bytes.len();
            files.insert(relative, bytes);
        } else {
            return Err(PackageError::FileType(path));
        }
    }
    Ok(())
}

pub(crate) fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also rejects junctions.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, PackageError> {
    let file = at(path, File::open(path))?;
    let mut bytes = Vec::new();
    at(path, file.take(limit as u64 + 1).read_to_end(&mut bytes))?;
    if bytes.len() > limit {
        return Err(PackageError::Limit);
    }
    Ok(bytes)
}

fn validate_path(path: &str) -> Result<(), PackageError> {
    if path.len() > 200 || path.split('/').any(|part| !portable_component(part)) {
        return Err(PackageError::Path(path.into()));
    }
    Ok(())
}

fn portable_component(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or_default();
    let reserved = matches!(stem, "con" | "prn" | "aux" | "nul")
        || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|number| matches!(number.as_bytes(), [b'0'..=b'9']));
    !reserved
        && !part.is_empty()
        && !part.starts_with('.')
        && !part.ends_with('.')
        && part
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.'))
}
