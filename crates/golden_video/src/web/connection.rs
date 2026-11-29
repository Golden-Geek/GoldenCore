use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, Command as Spawn, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use golden_io::WorkerNotifier;

use super::{Command, Event, MAX_RECORD_BYTES};

/// One private connection to a bundled browser helper. Spawn and drop on a worker.
pub struct Connection {
    child: Child,
    commands: SyncSender<Command>,
    events: Receiver<io::Result<Event>>,
    #[cfg(all(target_os = "linux", feature = "web-linux"))]
    frames: super::dma_buf::Receiver,
    #[cfg(all(target_os = "macos", feature = "web-macos"))]
    frames: super::io_surface::Receiver,
}

impl Connection {
    /// Spawn a verified executable with an independent absolute browser-profile root.
    /// The caller supplies platform GPU-selection arguments for this helper incarnation.
    pub fn launch(
        executable: &Path,
        profiles: &Path,
        arguments: &[impl AsRef<OsStr>],
        wake: Option<WorkerNotifier>,
    ) -> io::Result<Self> {
        let mut process = Spawn::new(executable);
        process
            .args(arguments)
            .env("GOLDEN_WEB_PROFILE_ROOT", profiles)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        #[cfg(all(target_os = "linux", feature = "web-linux"))]
        let frames = {
            let (sender, receiver) = super::dma_buf::pair()?;
            sender.pass_to_child(&mut process);
            receiver
        };
        #[cfg(all(target_os = "macos", feature = "web-macos"))]
        let frames = super::io_surface::Receiver::bind(&mut process)?;
        let child = process.spawn()?;
        drop(process);
        Self::with_pipes(
            child,
            wake,
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux"),
                all(target_os = "macos", feature = "web-macos")
            ))]
            frames,
        )
    }

    fn with_pipes(
        mut child: Child,
        wake: Option<WorkerNotifier>,
        #[cfg(all(target_os = "linux", feature = "web-linux"))] frames: super::dma_buf::Receiver,
        #[cfg(all(target_os = "macos", feature = "web-macos"))] frames: super::io_surface::Receiver,
    ) -> io::Result<Self> {
        let output = child.stdout.take().expect("piped browser stdout");
        let input = child.stdin.take().expect("piped browser stdin");
        let (command_tx, command_rx) = sync_channel(128);
        let (event_tx, event_rx) = sync_channel(128);
        let state = Self {
            child,
            commands: command_tx,
            events: event_rx,
            #[cfg(any(
                all(target_os = "linux", feature = "web-linux"),
                all(target_os = "macos", feature = "web-macos")
            ))]
            frames,
        };
        let writer_wake = wake.clone();
        let writer_error = event_tx.clone();
        std::thread::Builder::new()
            .name("golden-web-write".into())
            .spawn(move || {
                let mut input = BufWriter::new(input);
                for command in command_rx {
                    let result = serde_json::to_vec(&command)
                        .map_err(io::Error::other)
                        .and_then(|payload| {
                            if payload.len() > MAX_RECORD_BYTES {
                                return Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "browser command is too large",
                                ));
                            }
                            input.write_all(&payload)?;
                            input.write_all(b"\n")?;
                            input.flush()
                        });
                    if let Err(error) = result {
                        notify(&writer_error, &writer_wake, Err(error));
                        break;
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("golden-web-read".into())
            .spawn(move || {
                let mut output = BufReader::new(output);
                let mut record = Vec::new();
                loop {
                    record.clear();
                    let event = read_record(&mut output, &mut record).and_then(|present| {
                        if !present {
                            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "browser helper exited"));
                        }
                        serde_json::from_slice(&record).map_err(io::Error::other)
                    });
                    let end = event.is_err();
                    if !notify(&event_tx, &wake, event) || end {
                        break;
                    }
                }
            })?;
        Ok(state)
    }

    /// Submit a command without blocking the owner. On pressure the original command is returned.
    #[allow(clippy::result_large_err)] // Keep the original command available for retry without allocating.
    pub fn send(&self, command: Command) -> Result<(), TrySendError<Command>> {
        self.commands.try_send(command)
    }

    /// Drain messages admitted on either pipe. An I/O error requires a new connection.
    pub fn events(&self) -> impl Iterator<Item = io::Result<Event>> + '_ {
        self.events.try_iter()
    }

    /// Drain owned Linux DMA-BUFs after a frame notification or another wakeup.
    #[cfg(all(target_os = "linux", feature = "web-linux"))]
    pub fn receive_dma_buf(&self) -> io::Result<Option<super::dma_buf::Frame>> {
        self.frames.try_receive()
    }

    /// Drain authenticated macOS IOSurface offers after a frame notification or another wakeup.
    #[cfg(all(target_os = "macos", feature = "web-macos"))]
    pub fn receive_io_surface(&self) -> io::Result<Option<super::io_surface::Frame>> {
        self.frames.try_receive(self.child.id())
    }

    /// Get the helper's exact process handle for importing offered native resources.
    pub fn child(&self) -> &Child {
        &self.child
    }
}

fn notify(sender: &SyncSender<io::Result<Event>>, wake: &Option<WorkerNotifier>, event: io::Result<Event>) -> bool {
    if sender.send(event).is_ok() {
        if let Some(wake) = wake {
            wake.notify();
        }
        true
    } else {
        false
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.send(Command::Shutdown);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            // Permit the reader to flush the helper's final messages.
            self.events.try_iter().for_each(drop);
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Read one framed browser pipe record, returning false at a clean end of stream.
/// Clear the output buffer before starting each record.
pub fn read_record(source: &mut impl BufRead, row: &mut Vec<u8>) -> io::Result<bool> {
    loop {
        let available = source.fill_buf()?;
        if available.is_empty() {
            return if row.is_empty() {
                Ok(false)
            } else {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated browser record"))
            };
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let length = newline.unwrap_or(available.len());
        if row.len().saturating_add(length) > MAX_RECORD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "browser record is too large",
            ));
        }
        row.extend_from_slice(&available[..length]);
        source.consume(length + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(true);
        }
    }
}
