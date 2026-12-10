use golden_time::TimeSnapshot;

const MAX_STEP_NS: u64 = 100_000_000;

/// A state machine for one physical pool. Sampling uses only admitted content timestamps.
#[derive(Clone, Copy, Default)]
pub(super) struct ProcedureClock {
    last: Option<TimeSnapshot>,
    paused: bool,
    reset_revision: u64,
    elapsed_ns: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Work {
    Reset,
    Step(u64),
    Hold,
}

impl ProcedureClock {
    pub(super) fn ready(self) -> bool {
        self.last.is_some()
    }

    pub(super) fn elapsed_ns(self) -> u64 {
        self.elapsed_ns
    }

    pub(super) fn sample(&mut self, time: TimeSnapshot, paused: bool, reset_revision: u64) -> Work {
        let last = self.last;
        let same_epoch = last.is_some_and(|last| last.epoch() == time.epoch());
        if same_epoch && last.is_some_and(|last| time.monotonic() <= last.monotonic()) {
            return Work::Hold;
        }
        self.last = Some(time);
        let was_paused = std::mem::replace(&mut self.paused, paused);
        let revision_changed = std::mem::replace(&mut self.reset_revision, reset_revision) != reset_revision;
        // A new authority/seek fences past positions. Never integrate the discontinuity.
        if !same_epoch || revision_changed {
            self.elapsed_ns = 0;
            return Work::Reset;
        }
        if paused || was_paused {
            return Work::Hold;
        }
        let previous = last
            .expect("matching epoch has a preceding sample")
            .show_position()
            .as_nanos();
        // Zero rate and reverse playback hold this forward-only simulation. A rate/position
        // change uses the host's epoch fence above, rather than backfilling from a seek.
        let delta = time.show_position().as_nanos().saturating_sub(previous).max(0) as u64;
        let delta = delta.min(MAX_STEP_NS);
        if delta == 0 {
            Work::Hold
        } else {
            self.elapsed_ns = self.elapsed_ns.saturating_add(delta);
            Work::Step(delta)
        }
    }
}
