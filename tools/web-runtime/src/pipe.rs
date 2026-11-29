use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{Receiver, SyncSender, sync_channel},
};
use std::thread::JoinHandle;

use golden_video::web::{Command, Event, read_record};
use uuid::Uuid;

#[derive(Clone)]
pub struct Events {
    output: SyncSender<Event>,
    failed: Arc<AtomicBool>,
}

impl Events {
    pub fn report(&self, event: Event) {
        if !self.offer(event) {
            self.failed.store(true, Ordering::Release);
        }
    }

    pub fn error(&self, page: Option<Uuid>, message: impl Into<String>) {
        self.report(Event::Error {
            page,
            message: message.into(),
        });
    }

    pub fn offer(&self, event: Event) -> bool {
        self.output.try_send(event).is_ok()
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

pub struct Pipe {
    pub commands: Receiver<Command>,
    pub events: Events,
    pub reader: JoinHandle<()>,
    pub writer: JoinHandle<()>,
}

pub fn start() -> Pipe {
    let (output, events) = sync_channel(128);
    let (input, commands) = sync_channel(128);
    let failed = Arc::new(AtomicBool::new(false));
    let writer_failed = failed.clone();
    let writer = std::thread::spawn(move || {
        let mut output = BufWriter::new(io::stdout().lock());
        for event in events {
            if serde_json::to_writer(&mut output, &event)
                .map_err(io::Error::other)
                .and_then(|_| output.write_all(b"\n"))
                .and_then(|_| output.flush())
                .is_err()
            {
                writer_failed.store(true, Ordering::Release);
                break;
            }
        }
    });
    let sender = Events { output, failed };
    let errors = sender.clone();
    let reader = std::thread::spawn(move || {
        if let Err(error) = read_commands(BufReader::new(io::stdin().lock()), input) {
            errors.error(None, format!("Invalid browser command: {error}"));
        }
    });
    Pipe {
        commands,
        events: sender,
        reader,
        writer,
    }
}

fn read_commands(mut source: impl BufRead, output: SyncSender<Command>) -> io::Result<()> {
    let mut row = Vec::new();
    loop {
        row.clear();
        if !read_record(&mut source, &mut row)? {
            return Ok(());
        }
        let command: Command = serde_json::from_slice(&row)?;
        let shutdown = matches!(&command, Command::Shutdown);
        if output.send(command).is_err() || shutdown {
            return Ok(());
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/pipe.rs"]
mod tests;
