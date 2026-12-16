use std::collections::VecDeque;

use crate::WireCounter;

use super::{NativeCredit, NativeSessionError};

pub(super) struct CreditWindow {
    limit: NativeCredit,
    outstanding: NativeCredit,
}

impl CreditWindow {
    pub fn new(limit: NativeCredit) -> Self {
        Self {
            limit,
            outstanding: NativeCredit { frames: 0, bytes: 0 },
        }
    }

    pub fn outstanding(&self) -> NativeCredit {
        self.outstanding
    }

    pub fn reserve(&mut self, bytes: u32) -> Result<(), NativeSessionError> {
        if self.outstanding.frames == self.limit.frames || bytes > self.limit.bytes - self.outstanding.bytes {
            return Err(NativeSessionError::Busy);
        }
        self.outstanding.frames += 1;
        self.outstanding.bytes += bytes;
        Ok(())
    }

    pub fn release(&mut self, returned: NativeCredit) {
        self.outstanding.frames -= returned.frames;
        self.outstanding.bytes -= returned.bytes;
    }

    pub fn release_one(&mut self, bytes: u32) {
        self.release(NativeCredit { frames: 1, bytes });
    }

    pub fn release_bytes(&mut self, bytes: u32) {
        self.release(NativeCredit { frames: 0, bytes });
    }
}

#[derive(Default)]
pub(super) struct SentEvents(VecDeque<u32>);

impl SentEvents {
    pub fn sent(&mut self, bytes: u32) {
        self.0.push_back(bytes);
    }

    pub fn returned(&mut self, credit: NativeCredit) -> Result<(), NativeSessionError> {
        let count = usize::from(credit.frames);
        if count == 0 || count > self.0.len() || self.0.iter().take(count).sum::<u32>() != credit.bytes {
            return Err(NativeSessionError::InvalidCredit);
        }
        self.0.drain(..count);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct ReceivedEvents(VecDeque<ReceivedEvent>);

struct ReceivedEvent {
    receipt: WireCounter,
    bytes: u32,
    completed: bool,
}

impl ReceivedEvents {
    pub fn push(&mut self, receipt: WireCounter, bytes: u32) {
        self.0.push_back(ReceivedEvent {
            receipt,
            bytes,
            completed: false,
        });
    }

    pub fn complete(&mut self, receipt: WireCounter) -> Result<(), NativeSessionError> {
        let event = self
            .0
            .iter_mut()
            .find(|event| event.receipt == receipt && !event.completed)
            .ok_or(NativeSessionError::UnknownWork)?;
        event.completed = true;
        Ok(())
    }

    pub fn completed_prefix(&self) -> Option<NativeCredit> {
        let mut returned = NativeCredit { frames: 0, bytes: 0 };
        for event in self.0.iter().take_while(|event| event.completed) {
            returned.frames += 1;
            returned.bytes += event.bytes;
        }
        (returned.frames != 0).then_some(returned)
    }

    pub fn flushed(&mut self, count: u16) {
        self.0.drain(..usize::from(count));
    }
}
