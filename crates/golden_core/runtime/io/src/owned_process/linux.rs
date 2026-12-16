use std::{
    io::{self, Read, Write},
    os::fd::OwnedFd,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use super::{CreateError, ProcessSnapshot, ProcessSpec, RootProcessState};

mod cgroup;
mod launch;
use super::unix_control as control;

use super::unix_launch::{Gate, Launch};
use cgroup::Cgroup;
use control::ControlPipe;
use launch::fork_watchdog;

const RETIRE_POLL: Duration = Duration::from_millis(20);
const WATCHDOG_STARTUP: Duration = Duration::from_secs(5);

pub(super) struct Process {
    group: Arc<Cgroup>,
    id: u32,
    gate: Mutex<Option<Gate>>,
    observations: Mutex<Option<Observations>>,
}

pub(super) fn validate(spec: &ProcessSpec) -> io::Result<()> {
    Launch::new(spec, false).map(|_| ())
}

pub(super) fn has_delegated_scope() -> bool {
    Cgroup::has_delegated_scope()
}

impl Process {
    pub(super) fn create(spec: &ProcessSpec) -> Result<Self, CreateError<Self>> {
        Self::start(spec, None, None)
    }

    pub(super) fn create_with_control(spec: &ProcessSpec, control: OwnedFd) -> Result<Self, CreateError<Self>> {
        Self::start(spec, Some(control), None)
    }

    pub(super) fn create_with_image(
        spec: &ProcessSpec,
        control: OwnedFd,
        image: &std::fs::File,
    ) -> Result<Self, CreateError<Self>> {
        if !image.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "native image must be a regular file").into());
        }
        Self::start(spec, Some(control), Some(image))
    }

    fn start(
        spec: &ProcessSpec,
        control: Option<OwnedFd>,
        image: Option<&std::fs::File>,
    ) -> Result<Self, CreateError<Self>> {
        let launch = Launch::new(spec, control.is_some())?;
        let group = Arc::new(Cgroup::create()?);
        let attachment = group.open_attachment()?;
        let watchdog = Watchdog::new(&group)?;
        let (pid, gate) = launch.fork(control.as_ref(), &attachment, image)?;
        let process = Self {
            group,
            id: pid as u32,
            gate: Mutex::new(Some(gate)),
            observations: Mutex::new(Some(Observations {
                root: Child::new(pid),
                watchdog,
            })),
        };
        let ready = process
            .gate
            .lock()
            .expect("native gate poisoned")
            .as_mut()
            .expect("new launch gate")
            .verify_ready();
        if let Err(error) = ready.and_then(|()| process.group.verify_attachment(pid)) {
            return Err(CreateError::with_owner(error, process));
        }
        Ok(process)
    }

    pub(super) fn id(&self) -> u32 {
        self.id
    }

    pub(super) fn resume(&mut self) -> io::Result<()> {
        self.gate
            .get_mut()
            .expect("native gate poisoned")
            .take()
            .ok_or_else(|| io::Error::other("native child execution gate is closed"))?
            .resume()
    }

    pub(super) fn snapshot(&self) -> io::Result<ProcessSnapshot> {
        let mut state = self.observations.lock().expect("native observations poisoned");
        let (root, occupied, complete) = state.as_mut().expect("owned observations").observe(&self.group)?;
        Ok(ProcessSnapshot {
            root_id: self.id,
            root,
            active_processes: u32::from(occupied),
            unobserved_processes: 0,
            pending_observed_processes: 0,
            observation_complete: complete,
        })
    }

    pub(super) fn terminate(&self, _: u32) -> io::Result<()> {
        // On failed attachment, closing the gate still cancels the trusted
        // pre-exec child. Termination never signals a numeric PID.
        self.gate.lock().expect("native gate poisoned").take();
        self.group.open_kill()?.write_all(b"1")
    }

    pub(super) fn request_close(&self) -> io::Result<u32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Linux owned processes require an application close signal",
        ))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.snapshot().is_ok_and(ProcessSnapshot::tree_exited) {
            return;
        }
        let _ = self.terminate(1);
        let mut state = self
            .observations
            .get_mut()
            .expect("native observations poisoned")
            .take()
            .expect("owned observations");
        state.watchdog.close();
        let group = self.group.clone();
        let _ = thread::Builder::new()
            .name("golden-native-linux-reap".into())
            .spawn(move || {
                let deadline = Instant::now() + WATCHDOG_STARTUP;
                while Instant::now() < deadline {
                    if state.observe(&group).is_ok_and(|(_, _, complete)| complete) {
                        return;
                    }
                    thread::sleep(RETIRE_POLL);
                }
            });
    }
}

struct Observations {
    root: Child,
    watchdog: Watchdog,
}

impl Observations {
    fn observe(&mut self, group: &Cgroup) -> io::Result<(RootProcessState, bool, bool)> {
        let root = self.root.poll()?;
        let occupied = group.populated()?;
        if root.is_some() && !occupied {
            self.watchdog.close();
        }
        let watcher_exited = self.watchdog.process.poll()?.is_some();
        let complete = root.is_some() && !occupied && watcher_exited;
        Ok((
            root.map_or(RootProcessState::Running, RootProcessState::Exited),
            occupied,
            complete,
        ))
    }
}

struct Watchdog {
    lifeline: Option<ControlPipe>,
    process: Child,
}

impl Watchdog {
    fn new(group: &Cgroup) -> io::Result<Self> {
        let (lifeline, reader) = UnixStream::pair()?;
        let kill = group.open_kill()?;
        let pid = fork_watchdog(&reader, &kill)?;
        drop(reader);
        let mut watchdog = Self {
            lifeline: Some(ControlPipe::internal(lifeline)),
            process: Child::new(pid),
        };
        let mut ready = [0];
        watchdog
            .lifeline
            .as_mut()
            .expect("new lifeline")
            .until(Instant::now() + WATCHDOG_STARTUP)
            .read_exact(&mut ready)?;
        if ready != [1] {
            return Err(io::Error::other("native cgroup watchdog did not register"));
        }
        Ok(watchdog)
    }

    fn close(&mut self) {
        self.lifeline.take();
    }
}

struct Child {
    pid: libc::pid_t,
    exit: Option<u32>,
}

impl Child {
    fn new(pid: libc::pid_t) -> Self {
        Self { pid, exit: None }
    }

    fn poll(&mut self) -> io::Result<Option<u32>> {
        if self.exit.is_none() {
            self.exit = wait(self.pid, libc::WNOHANG)?;
        }
        Ok(self.exit)
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.exit.is_none() && self.poll().is_ok_and(|exit| exit.is_none()) {
            let pid = self.pid;
            let _ = thread::Builder::new()
                .name("golden-native-linux-wait".into())
                .spawn(move || {
                    let _ = wait(pid, 0);
                });
        }
    }
}

fn wait(pid: libc::pid_t, options: libc::c_int) -> io::Result<Option<u32>> {
    let mut status = 0;
    loop {
        // SAFETY: pid is a child returned by fork and status is writable.
        let result = unsafe { libc::waitpid(pid, &mut status, options) };
        if result == pid {
            return Ok(Some(if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status) as u32
            } else {
                128 + libc::WTERMSIG(status) as u32
            }));
        }
        if result == 0 {
            return Ok(None);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
