//! Verified, atomic installation of the optional browser helper.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_PACKED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 4 * MAX_PACKED_BYTES;
const MAX_ENTRIES: usize = 16_384;
const RECEIPT: &str = ".golden-runtime-sha256";

/// Trusted metadata for an immutable gzip-compressed ustar archive.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    /// Browser helper pipe protocol version.
    pub protocol: u32,
    /// Exact compressed archive size.
    pub bytes: u64,
    /// Lowercase SHA-256 of the compressed archive.
    pub sha256: String,
    /// Archive-relative path to the executable.
    pub executable: String,
}

/// Steps reported during a first-use installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Compressed bytes received, including zero before opening the download.
    Downloading(u64),
    /// Digest verified and archive extraction in progress.
    Installing,
}

impl Package {
    /// Reject malformed pins and packages that cannot speak this host's protocol.
    pub fn validate(&self) -> io::Result<()> {
        if self.protocol != super::PROTOCOL_VERSION {
            return Err(invalid("Web runtime package protocol does not match this host"));
        }
        if !(1..=MAX_PACKED_BYTES).contains(&self.bytes)
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !valid_path(&self.executable)
            || self.executable == RECEIPT
        {
            return Err(invalid("Invalid Web runtime package metadata"));
        }
        Ok(())
    }

    /// Return a complete cached installation or install a package from the supplied reader.
    /// `download` is called only when the pinned package is missing. Concurrent callers share
    /// the same per-package lock, and the destination is published in a single rename.
    pub fn ensure<T: Read>(
        &self,
        cache: &Path,
        download: impl FnOnce() -> io::Result<T>,
        mut progress: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        self.validate()?;
        let dest = cache.join(&self.sha256);
        if let Some(executable) = self.cached(&dest) {
            return Ok(executable);
        }

        fs::create_dir_all(cache)?;
        let lock = OpenOptions::new()
            .write(true)
            .read(true)
            .create(true)
            .truncate(false)
            .open(cache.join(format!("{}.lock", self.sha256)))?;
        lock.lock()?;
        if let Some(executable) = self.cached(&dest) {
            return Ok(executable);
        }

        let staging = tempfile::Builder::new().prefix("install-").tempdir_in(cache)?;
        let mut packed = tempfile::tempfile_in(staging.path())?;
        progress(Progress::Downloading(0))?;
        self.verify(download()?, &mut packed, &mut progress)?;
        progress(Progress::Installing)?;
        let unpacked = staging.path().join("runtime");
        fs::create_dir(&unpacked)?;
        extract(packed, &unpacked)?;
        let executable = self.executable_at(&unpacked)?;
        check_executable(&executable)?;
        fs::write(unpacked.join(RECEIPT), &self.sha256)?;
        if dest.symlink_metadata().is_ok() {
            fs::rename(&dest, staging.path().join("incomplete"))?;
        }
        fs::rename(unpacked, &dest)?;
        Ok(dest.join(&self.executable))
    }

    fn verify(
        &self,
        download: impl Read,
        packed: &mut File,
        progress: &mut impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut download = download.take(self.bytes + 1);
        let mut hash = Sha256::new();
        let mut received = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = match download.read(&mut buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if count == 0 {
                break;
            }
            received += count as u64;
            if received > self.bytes {
                return Err(invalid("Web runtime download exceeds the pinned size"));
            }
            packed.write_all(&buffer[..count])?;
            hash.update(&buffer[..count]);
            progress(Progress::Downloading(received))?;
        }
        if received != self.bytes || format!("{:x}", hash.finalize()) != self.sha256 {
            return Err(invalid("Web runtime download failed size or SHA-256 verification"));
        }
        packed.rewind()
    }

    fn cached(&self, root: &Path) -> Option<PathBuf> {
        if !root.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let mut receipt = String::new();
        File::open(root.join(RECEIPT))
            .ok()?
            .take(65)
            .read_to_string(&mut receipt)
            .ok()?;
        if receipt != self.sha256 {
            return None;
        }
        let executable = self.executable_at(root).ok()?;
        check_executable(&executable).ok()?;
        Some(executable)
    }

    fn executable_at(&self, root: &Path) -> io::Result<PathBuf> {
        let executable = root.join(&self.executable);
        if !executable.symlink_metadata()?.is_file() || !executable.canonicalize()?.starts_with(root.canonicalize()?) {
            return Err(invalid("Web runtime executable must be a regular file in the package"));
        }
        Ok(executable)
    }
}

fn check_executable(_path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if _path.metadata()?.permissions().mode() & 0o100 == 0 {
            return Err(invalid("Web runtime launcher lacks executable permission"));
        }
    }
    Ok(())
}

fn extract(packed: File, dest: &Path) -> io::Result<()> {
    let mut decoder = GzDecoder::new(packed).take(MAX_EXPANDED_BYTES + 1);
    let mut archive = tar::Archive::new(&mut decoder);
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    let mut dirs = Vec::new();
    for entry in archive.entries()?.raw(true) {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let name = entry.path_bytes();
        let name = std::str::from_utf8(&name).map_err(io::Error::other)?;
        let name = if kind.is_dir() {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        let identity = if cfg!(any(windows, target_os = "macos")) {
            name.to_lowercase()
        } else {
            name.to_owned()
        };
        if !valid_path(name) || identity == RECEIPT || !seen.insert(identity) || seen.len() > MAX_ENTRIES {
            return Err(invalid("Invalid or duplicate Web runtime archive entry"));
        }
        let path = dest.join(name);
        let parent = path.parent().expect("validated relative path has a parent");
        let mode = entry.header().mode()?;
        match kind {
            tar::EntryType::Directory if entry.size() == 0 => {
                fs::create_dir_all(&path)?;
                dirs.push((path, mode));
            }
            tar::EntryType::Regular => {
                fs::create_dir_all(parent)?;
                let mut file = OpenOptions::new().write(true).create_new(true).open(&path)?;
                if io::copy(&mut entry, &mut file)? != entry.size() {
                    return Err(invalid("Truncated Web runtime archive entry"));
                }
                set_mode(&path, mode)?;
            }
            tar::EntryType::Symlink if cfg!(unix) && entry.size() == 0 => {
                let target = entry
                    .link_name_bytes()
                    .ok_or_else(|| invalid("Missing archive link target"))?;
                let target = std::str::from_utf8(&target).map_err(io::Error::other)?;
                if !valid_link(name, target) {
                    return Err(invalid("Web runtime archive link escapes the package"));
                }
                fs::create_dir_all(parent)?;
                links.push((path, target.to_owned()));
            }
            _ => return Err(invalid("Unsupported Web runtime archive entry type")),
        }
    }
    io::copy(&mut decoder, &mut io::sink())?;
    if decoder.limit() == 0 {
        return Err(invalid("Expanded Web runtime archive exceeds the size limit"));
    }
    #[cfg(unix)]
    {
        for (path, target) in &links {
            std::os::unix::fs::symlink(target, path)?;
        }
        let root = dest.canonicalize()?;
        for (path, _) in links {
            if !path.canonicalize()?.starts_with(&root) {
                return Err(invalid("Web runtime archive link escapes the package"));
            }
        }
    }
    for (path, mode) in dirs.into_iter().rev() {
        set_mode(&path, mode | 0o700)?;
    }
    Ok(())
}

fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(_path, fs::Permissions::from_mode(_mode & 0o777))?;
    }
    Ok(())
}

fn valid_path(path: &str) -> bool {
    path.split('/').all(valid_component)
}

fn valid_component(component: &str) -> bool {
    if component.is_empty()
        || component.ends_with(['.', ' '])
        || component.chars().any(|ch| ch.is_control() || "\\:<>\"|?*".contains(ch))
    {
        return false;
    }
    let base = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        && !base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

fn valid_link(name: &str, target: &str) -> bool {
    let mut depth = name.matches('/').count();
    for part in target.split('/') {
        match part {
            ".." if depth > 0 => depth -= 1,
            "." => (),
            part if valid_component(part) => depth += 1,
            _ => return false,
        }
    }
    true
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
