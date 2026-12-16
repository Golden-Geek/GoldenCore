//! File operations relative to a capability captured by a trusted local selector.

use std::{
    fs::File,
    io::{self, Write},
    path::Path,
};

use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use cap_tempfile::TempFile;

/// A pinned directory capability rather than a path that can resolve again later.
pub struct ScopedDirectory(Dir);

impl ScopedDirectory {
    /// Capture the directory selected by the trusted local application.
    pub fn select(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(invalid_path());
        }
        Dir::open_ambient_dir(path, ambient_authority()).map(Self)
    }

    /// Open a regular file beneath the captured directory without following links.
    pub fn open_read(&self, relative: &str) -> io::Result<File> {
        let (parent, name) = self.parent(relative)?;
        regular_file(&parent.symlink_metadata(name)?)?;
        let file = parent.open_with(
            name,
            OpenOptions::new().read(true).nonblock(true).follow(FollowSymlinks::No),
        )?;
        regular_file(&file.metadata()?)?;
        Ok(file.into_std())
    }

    /// Prepare a root-relative replacement target. The parent stays pinned through commit.
    pub fn write_target(&self, relative: &str) -> io::Result<WriteTarget> {
        let (parent, name) = self.parent(relative)?;
        Ok(WriteTarget {
            parent,
            name: name.into(),
        })
    }

    fn parent<'a>(&self, relative: &'a str) -> io::Result<(Dir, &'a str)> {
        if relative.len() > 512 || relative.split('/').count() > 16 || !relative.split('/').all(valid_component) {
            return Err(invalid_path());
        }
        let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        let mut directory = self.0.try_clone()?;
        for component in parent.split('/').filter(|component| !component.is_empty()) {
            directory = directory.open_dir_nofollow(component)?;
        }
        Ok((directory, name))
    }
}

/// A directory-relative target captured before a write begins.
pub struct WriteTarget {
    parent: Dir,
    name: String,
}

impl WriteTarget {
    /// Save a complete draft in the same directory, then check admission immediately
    /// before atomically publishing it. A denied or failed draft is removed on drop.
    pub fn replace(&self, bytes: &[u8], admit: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let mut staged = TempFile::new(&self.parent)?;
        #[cfg(unix)]
        {
            use cap_std::fs::{Permissions, PermissionsExt};
            staged.as_file().set_permissions(Permissions::from_mode(0o600))?;
        }
        staged.as_file_mut().write_all(bytes)?;
        staged.as_file().sync_all()?;
        match self.parent.symlink_metadata(&self.name) {
            Ok(metadata) => {
                regular_file(&metadata)?;
                if metadata.permissions().readonly() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "target file is read-only",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        admit()?;
        staged.replace(&self.name)
    }
}

fn regular_file(metadata: &cap_std::fs::Metadata) -> io::Result<()> {
    if metadata.is_file() && metadata.nlink() == 1 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected an unaliased regular file",
        ))
    }
}

fn valid_component(component: &str) -> bool {
    if component.is_empty()
        || component.len() > 255
        || component.ends_with(['.', ' '])
        || component
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return false;
    }
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_lowercase();
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$") {
        return false;
    }
    !["com", "lpt"].into_iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|tail| {
            matches!(
                tail,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn invalid_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "expected a bounded relative file path")
}
