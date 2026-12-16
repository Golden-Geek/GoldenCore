use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use wasmtime::Engine;

const TICK: Duration = Duration::from_millis(1);

#[derive(Default)]
struct ClockState {
    stopped: AtomicBool,
    active: AtomicUsize,
}

pub(super) struct EpochClock {
    state: Arc<ClockState>,
    thread: Option<JoinHandle<()>>,
}

impl EpochClock {
    pub(super) fn start(engine: Engine) -> io::Result<Self> {
        let state = Arc::new(ClockState::default());
        let running = state.clone();
        let thread = thread::Builder::new().name("golden-wasm-epoch".into()).spawn(move || {
            while !running.stopped.load(Ordering::Acquire) {
                if running.active.load(Ordering::Acquire) == 0 {
                    thread::park();
                } else {
                    thread::park_timeout(TICK);
                    engine.increment_epoch();
                }
            }
        })?;
        Ok(Self {
            state,
            thread: Some(thread),
        })
    }

    pub(super) fn enter(&self) -> ActiveEpoch<'_> {
        if self.state.active.fetch_add(1, Ordering::AcqRel) == 0 {
            self.thread.as_ref().expect("live epoch clock").thread().unpark();
        }
        ActiveEpoch(&self.state.active)
    }
}

impl Drop for EpochClock {
    fn drop(&mut self) {
        self.state.stopped.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

pub(super) struct ActiveEpoch<'a>(&'a AtomicUsize);

impl Drop for ActiveEpoch<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
