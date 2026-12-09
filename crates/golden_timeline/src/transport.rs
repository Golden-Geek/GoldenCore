use std::collections::{BTreeMap, HashMap};

use golden_time::{MonotonicTime, TimeError};
use uuid::Uuid;

/// All authored coordinates are integral nanoseconds from the start of the sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cue {
    pub id: Uuid,
    pub time: u64,
    pub action: CueAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueAction {
    Marker,
    Pause,
    Jump(Uuid),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekPhase {
    Drag,
    Commit,
    Playback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekPolicy {
    Live,
    OnCommit,
    OnPlayback,
}

impl SeekPolicy {
    pub fn applies(self, phase: SeekPhase) -> bool {
        match phase {
            SeekPhase::Playback => true,
            SeekPhase::Commit => self != Self::OnPlayback,
            SeekPhase::Drag => self == Self::Live,
        }
    }
}

/// Immutable scheduling index. Stable sorting preserves sibling precedence at equal times.
#[derive(Debug)]
pub struct Sequence {
    duration: u64,
    pub looping: bool,
    cues: Vec<Cue>,
    targets: HashMap<Uuid, u64>,
    actions: Vec<Cue>,
}

impl Sequence {
    pub fn new(duration: u64, looping: bool, mut cues: Vec<Cue>) -> Result<Self, &'static str> {
        if duration == 0 {
            return Err("sequence duration must be positive");
        }
        cues.sort_by_key(|cue| cue.time);
        let mut targets = HashMap::new();
        for cue in &cues {
            if targets.insert(cue.id, cue.time).is_some() {
                return Err("duplicate cue identity");
            }
        }
        // A missing or out-of-range destination behaves as a marker. Restoring the
        // target or extending the duration re-enables it on the next compilation.
        let actions = cues
            .iter()
            .copied()
            .filter(|cue| {
                cue.time <= duration
                    && match cue.action {
                        CueAction::Pause => true,
                        CueAction::Jump(id) => targets.get(&id).is_some_and(|time| *time <= duration),
                        CueAction::Marker => false,
                    }
            })
            .collect();
        Ok(Self {
            duration,
            looping,
            cues,
            targets,
            actions,
        })
    }

    pub fn duration(&self) -> u64 {
        self.duration
    }

    pub fn previous_cue(&self, position: u64) -> Option<&Cue> {
        let index = self
            .cues
            .partition_point(|cue| cue.time < position && cue.time <= self.duration);
        index.checked_sub(1).map(|previous| &self.cues[previous])
    }

    pub fn next_cue(&self, position: u64) -> Option<&Cue> {
        self.cues
            .get(self.cues.partition_point(|cue| cue.time <= position))
            .filter(|cue| cue.time <= self.duration)
    }

    fn next_action(&self, position: u64, include_start: bool) -> Option<Cue> {
        let index = self
            .actions
            .partition_point(|cue| cue.time < position || (!include_start && cue.time == position));
        self.actions.get(index).copied()
    }
}

/// A forward crossing. Destination seeks never synthesize events in the skipped gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub from: u64,
    pub to: u64,
    pub include_start: bool,
}

impl Span {
    pub fn crosses(&self, time: u64) -> bool {
        time <= self.to && (time > self.from || (self.include_start && time == self.from))
    }
}

/// Repeat this ordered list as a unit. Even a very late observation of a short
/// loop has a bounded representation and retains all crossing multiplicities.
#[derive(Debug, PartialEq, Eq)]
pub struct PlaybackRun {
    pub spans: Vec<Span>,
    pub repetitions: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Advance {
    pub runs: Vec<PlaybackRun>,
    /// Zero-time cue cycle, paused at its first repeated position.
    pub cue_cycle: bool,
}

/// One independent playback instance. All consumers of the instance share the
/// result of a single advance. Its state is transient.
#[derive(Clone, Debug)]
pub struct Transport {
    position: u64,
    playing_since: Option<MonotonicTime>,
    include_start: bool,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            position: 0,
            playing_since: None,
            include_start: true,
        }
    }
}

impl Transport {
    pub fn position(&self) -> u64 {
        self.position
    }
    pub fn is_playing(&self) -> bool {
        self.playing_since.is_some()
    }

    pub fn play(&mut self, now: MonotonicTime, sequence: &Sequence) {
        if self.is_playing() {
            return;
        }
        if self.position >= sequence.duration {
            self.stop();
        }
        self.resume(now);
    }

    /// Resume a suspended clock at its current position, including the end.
    pub(crate) fn resume(&mut self, now: MonotonicTime) {
        self.playing_since = Some(now);
    }

    pub fn pause(&mut self, now: MonotonicTime, sequence: &Sequence) -> Result<Advance, TimeError> {
        let result = self.advance(now, sequence)?;
        self.playing_since = None;
        Ok(result)
    }

    pub fn stop(&mut self) {
        self.position = 0;
        self.playing_since = None;
        self.include_start = true;
    }

    /// Explicit navigation previews the destination. The next playback observation
    /// starts strictly after it, including when it is a pause cue.
    pub fn seek(&mut self, position: u64, now: MonotonicTime, sequence: &Sequence) {
        self.position = position.min(sequence.duration);
        self.playing_since = self.playing_since.map(|_| now);
        self.include_start = false;
    }

    /// Advance an independent sampling cursor. Linear samples between cue or loop
    /// boundaries avoid constructing crossing reports. At a boundary, use the same
    /// traversal as the event-producing transport.
    pub fn sample_at(&mut self, now: MonotonicTime, sequence: &Sequence) -> Result<u64, TimeError> {
        self.position = self.position.min(sequence.duration);
        if let Some(previous) = self.playing_since {
            let elapsed = now.duration_since(previous)?.as_nanos() as u64;
            let boundary = sequence
                .next_action(self.position, self.include_start)
                .map_or(sequence.duration, |cue| cue.time);
            if elapsed < boundary - self.position {
                self.position += elapsed;
                self.playing_since = Some(now);
                self.include_start = false;
            } else {
                self.advance(now, sequence)?;
            }
        }
        Ok(self.position)
    }

    pub fn advance(&mut self, now: MonotonicTime, sequence: &Sequence) -> Result<Advance, TimeError> {
        let Some(previous) = self.playing_since else {
            self.position = self.position.min(sequence.duration);
            return Ok(Advance::default());
        };
        let mut remaining = now.duration_since(previous)?.as_nanos() as u64;
        self.playing_since = Some(now);
        self.position = self.position.min(sequence.duration);
        let mut result = Advance::default();
        let mut spans = Vec::new();
        let mut entries = BTreeMap::new();
        loop {
            if self.include_start {
                if let Some(&(earlier, index)) = entries.get(&self.position) {
                    let length = earlier - remaining;
                    if length == 0 {
                        self.playing_since = None;
                        self.include_start = false;
                        result.cue_cycle = true;
                        break;
                    }
                    let repeats = remaining / length;
                    if repeats > 0 {
                        let cycle = spans.split_off(index);
                        push_run(&mut result, std::mem::take(&mut spans), 1);
                        push_run(&mut result, cycle, repeats + 1);
                        remaining %= length;
                    }
                    entries.clear();
                }
                entries.insert(self.position, (remaining, spans.len()));
            }
            let action = sequence.next_action(self.position, self.include_start);
            let boundary = action.map_or(sequence.duration, |cue| cue.time);
            let step = remaining.min(boundary - self.position);
            let end = self.position + step;
            if step > 0 || self.include_start {
                spans.push(Span {
                    from: self.position,
                    to: end,
                    include_start: self.include_start,
                });
            }
            self.position = end;
            self.include_start = false;
            remaining -= step;
            if end < boundary {
                break;
            }
            match action.map(|cue| cue.action) {
                Some(CueAction::Pause) => {
                    self.playing_since = None;
                    break;
                }
                Some(CueAction::Jump(id)) => self.position = sequence.targets[&id],
                _ if sequence.looping => self.position = 0,
                _ => {
                    self.playing_since = None;
                    break;
                }
            }
            self.include_start = true;
        }
        push_run(&mut result, spans, 1);
        Ok(result)
    }
}

fn push_run(result: &mut Advance, spans: Vec<Span>, repetitions: u64) {
    if !spans.is_empty() {
        result.runs.push(PlaybackRun { spans, repetitions });
    }
}
