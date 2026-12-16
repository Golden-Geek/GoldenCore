use std::{
    ffi::{CStr, CString},
    fs::{self, File},
    io::{self, Read},
    os::fd::{AsRawFd, FromRawFd},
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
};

const ROOT: &str = "/sys/fs/cgroup";
static NEXT_GROUP: AtomicU64 = AtomicU64::new(0);

pub(super) struct Cgroup {
    parent: File,
    directory: File,
    name: CString,
}

impl Cgroup {
    fn parent() -> io::Result<File> {
        let membership = fs::read_to_string("/proc/self/cgroup")?;
        let relative = membership
            .lines()
            .find_map(|line| line.strip_prefix("0::/"))
            .filter(|path| {
                !path.is_empty()
                    && Path::new(path)
                        .components()
                        .all(|part| matches!(part, Component::Normal(_)))
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "native ownership needs a delegated cgroup v2 scope",
                )
            })?;
        let parent = File::open(Path::new(ROOT).join(relative))?;
        let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: fstatfs fills info for a valid directory descriptor.
        if unsafe { libc::fstatfs(parent.as_raw_fd(), info.as_mut_ptr()) } == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fstatfs succeeded.
        if unsafe { info.assume_init() }.f_type != libc::CGROUP2_SUPER_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native ownership needs cgroup v2",
            ));
        }
        Ok(parent)
    }

    pub(super) fn has_delegated_scope() -> bool {
        Self::parent().is_ok_and(|parent| {
            // SAFETY: this checks access to the verified cgroup directory.
            let writable = unsafe {
                libc::faccessat(
                    parent.as_raw_fd(),
                    c".".as_ptr(),
                    libc::W_OK | libc::X_OK,
                    libc::AT_EACCESS,
                )
            } == 0;
            writable && open_at(&parent, c"cgroup.kill", libc::O_PATH).is_ok()
        })
    }

    pub(super) fn create() -> io::Result<Self> {
        let parent = Self::parent()?;
        for _ in 0..16 {
            let serial = NEXT_GROUP.fetch_add(1, Ordering::Relaxed);
            let name =
                CString::new(format!("golden-native-{}-{serial}", std::process::id())).expect("ASCII cgroup name");
            // SAFETY: the name is one component relative to the verified cgroup directory.
            if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } == 0 {
                match open_at(&parent, &name, libc::O_RDONLY | libc::O_DIRECTORY) {
                    Ok(directory) => {
                        let group = Self {
                            parent,
                            directory,
                            name,
                        };
                        group.open_kill()?;
                        group.populated()?;
                        return Ok(group);
                    }
                    Err(error) => {
                        remove(&parent, &name);
                        return Err(error);
                    }
                }
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::PermissionDenied {
                return Err(io::Error::new(
                    error.kind(),
                    "native ownership requires write access in the current delegated cgroup v2 scope",
                ));
            }
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not reserve a private native cgroup",
        ))
    }

    pub(super) fn open_attachment(&self) -> io::Result<File> {
        open_at(&self.directory, c"cgroup.procs", libc::O_WRONLY)
    }

    pub(super) fn verify_attachment(&self, pid: libc::pid_t) -> io::Result<()> {
        let process = pid.to_string();
        let mut members = String::new();
        open_at(&self.directory, c"cgroup.procs", libc::O_RDONLY)?
            .take(4096)
            .read_to_string(&mut members)?;
        if !members.lines().any(|entry| entry == process) {
            return Err(io::Error::other("native process cgroup attachment was not verified"));
        }
        Ok(())
    }

    pub(super) fn populated(&self) -> io::Result<bool> {
        let mut events = String::new();
        open_at(&self.directory, c"cgroup.events", libc::O_RDONLY)?
            .take(4096)
            .read_to_string(&mut events)?;
        match events.lines().find_map(|line| line.strip_prefix("populated ")) {
            Some("0") => Ok(false),
            Some("1") => Ok(true),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "native cgroup occupancy is unavailable",
            )),
        }
    }

    pub(super) fn open_kill(&self) -> io::Result<File> {
        open_at(&self.directory, c"cgroup.kill", libc::O_WRONLY)
    }
}

impl Drop for Cgroup {
    fn drop(&mut self) {
        if open_at(&self.parent, &self.name, libc::O_RDONLY | libc::O_DIRECTORY)
            .and_then(|current| same_directory(&self.directory, &current))
            .unwrap_or(false)
        {
            remove(&self.parent, &self.name);
        }
    }
}

fn same_directory(first: &File, second: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let first = first.metadata()?;
    let second = second.metadata()?;
    Ok(first.dev() == second.dev() && first.ino() == second.ino())
}

fn remove(parent: &File, name: &CStr) {
    // SAFETY: this is a single directory component relative to the verified parent.
    // The kernel only removes an unpopulated, childless cgroup.
    unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
}

fn open_at(directory: &File, name: &CStr, flags: i32) -> io::Result<File> {
    // SAFETY: the fixed NUL-terminated name is relative to an open cgroup directory.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}
