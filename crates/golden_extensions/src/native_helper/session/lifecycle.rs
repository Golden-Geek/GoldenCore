use super::{
    Duration, NativeDelivery, NativeMessage, NativeOutcome, NativePeer, NativeRetirementReason, NativeSession,
    NativeSessionError, Sent, WireCounter, next_id,
};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);
const HEARTBEAT_GRACE: Duration = Duration::from_secs(3);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

pub(super) enum Lifecycle {
    Active(Heartbeat),
    Closing(Shutdown),
    Retired,
}

pub(super) struct Heartbeat {
    probe_at: Duration,
    unhealthy_at: Duration,
    last_sent: u64,
    last_acknowledged: WireCounter,
    last_peer_probe: WireCounter,
    reply: Option<WireCounter>,
    reply_at: Duration,
}

pub(super) struct Shutdown {
    deadline: Duration,
    local: LocalShutdown,
    remote: RemoteShutdown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalShutdown {
    None,
    Queued,
    Sent,
    Acknowledged,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteShutdown {
    None,
    Draining,
    Acknowledged,
}

pub(super) enum LifecycleWrite {
    Probe(WireCounter),
    ProbeReply,
    Shutdown,
    ShutdownAck,
}

impl Lifecycle {
    pub fn active(now: Duration) -> Self {
        let probe_at = now.saturating_add(HEARTBEAT_INTERVAL);
        Self::Active(Heartbeat {
            probe_at,
            unhealthy_at: probe_at.saturating_add(HEARTBEAT_GRACE),
            last_sent: 0,
            last_acknowledged: WireCounter::new(0),
            last_peer_probe: WireCounter::new(0),
            reply: None,
            reply_at: now,
        })
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        match self {
            Self::Active(heartbeat) => {
                let deadline = heartbeat.probe_at.min(heartbeat.unhealthy_at);
                Some(if heartbeat.reply.is_some() {
                    deadline.min(heartbeat.reply_at)
                } else {
                    deadline
                })
            }
            Self::Closing(shutdown) => Some(shutdown.deadline),
            Self::Retired => None,
        }
    }
}

impl NativeSession {
    /// Stops admitting new work and starts the two-second wire shutdown. Returns
    /// immediate cancellation deliveries for calls that had never reached the peer.
    pub fn begin_shutdown(&mut self, now: Duration) -> Result<Vec<NativeDelivery>, NativeSessionError> {
        self.check_lifecycle_deadline(now)?;
        if matches!(self.lifecycle, Lifecycle::Closing(_)) {
            return Ok(Vec::new());
        }
        self.lifecycle = Lifecycle::Closing(Shutdown {
            deadline: now.saturating_add(SHUTDOWN_GRACE),
            local: LocalShutdown::Queued,
            remote: RemoteShutdown::None,
        });
        if self.peer == NativePeer::Host {
            self.streams.request_close_all();
        }
        Ok(self
            .cancel_queued_work()
            .into_iter()
            .map(|id| NativeDelivery::Completion {
                id,
                outcome: super::NativeCompletion::Cancelled,
            })
            .collect())
    }

    pub(super) fn check_lifecycle_deadline(&mut self, now: Duration) -> Result<(), NativeSessionError> {
        let elapsed = match &self.lifecycle {
            Lifecycle::Active(heartbeat) if now >= heartbeat.unhealthy_at => {
                Some(NativeRetirementReason::HeartbeatTimeout)
            }
            Lifecycle::Closing(shutdown) if now >= shutdown.deadline => Some(NativeRetirementReason::ShutdownTimeout),
            _ => None,
        };
        if let Some(reason) = elapsed {
            self.retire(reason);
        }
        self.require_open()
    }

    pub(super) fn shutdown_frame(&self) -> Option<(NativeMessage, LifecycleWrite)> {
        let Lifecycle::Closing(shutdown) = &self.lifecycle else {
            return None;
        };
        if shutdown.local == LocalShutdown::Queued && (self.peer == NativePeer::Helper || self.streams.is_empty()) {
            return Some((NativeMessage::Shutdown {}, LifecycleWrite::Shutdown));
        }
        if shutdown.remote == RemoteShutdown::Draining && self.is_drained() {
            return Some((NativeMessage::ShutdownAck {}, LifecycleWrite::ShutdownAck));
        }
        None
    }

    pub(super) fn heartbeat_frame(
        &self,
        now: Duration,
    ) -> Result<Option<(NativeMessage, LifecycleWrite)>, NativeSessionError> {
        let Lifecycle::Active(heartbeat) = &self.lifecycle else {
            return Ok(None);
        };
        if let Some(sequence) = heartbeat.reply
            && now >= heartbeat.reply_at
        {
            return Ok(Some((
                NativeMessage::Heartbeat { sequence, reply: true },
                LifecycleWrite::ProbeReply,
            )));
        }
        if now >= heartbeat.probe_at {
            let sequence = next_id(heartbeat.last_sent)?;
            return Ok(Some((
                NativeMessage::Heartbeat { sequence, reply: false },
                LifecycleWrite::Probe(sequence),
            )));
        }
        Ok(None)
    }

    pub(super) fn lifecycle_frame_sent(&mut self, sent: LifecycleWrite, now: Duration) {
        match (&mut self.lifecycle, sent) {
            (Lifecycle::Active(heartbeat), LifecycleWrite::Probe(sequence)) => {
                heartbeat.last_sent = sequence.get();
                heartbeat.probe_at = now.saturating_add(HEARTBEAT_INTERVAL);
            }
            (Lifecycle::Active(heartbeat), LifecycleWrite::ProbeReply) => {
                heartbeat.reply = None;
                heartbeat.reply_at = now.saturating_add(HEARTBEAT_INTERVAL);
            }
            (Lifecycle::Closing(shutdown), LifecycleWrite::Shutdown) => shutdown.local = LocalShutdown::Sent,
            (Lifecycle::Closing(shutdown), LifecycleWrite::ShutdownAck) => {
                shutdown.remote = RemoteShutdown::Acknowledged;
                self.finish_shutdown_if_acknowledged();
            }
            _ => unreachable!("lifecycle write is selected and sent in the same session operation"),
        }
    }

    pub(super) fn receive_heartbeat(
        &mut self,
        sequence: WireCounter,
        reply: bool,
        now: Duration,
    ) -> Result<(), NativeSessionError> {
        if sequence.get() == 0 {
            return Err(NativeSessionError::Protocol);
        }
        // Shutdown has its own fixed deadline. Heartbeats already in transit cannot extend it.
        let Lifecycle::Active(heartbeat) = &mut self.lifecycle else {
            return Ok(());
        };
        if reply {
            if sequence.get() > heartbeat.last_sent {
                return Err(NativeSessionError::Protocol);
            }
            if sequence.get() == heartbeat.last_sent && sequence > heartbeat.last_acknowledged {
                heartbeat.last_acknowledged = sequence;
                heartbeat.unhealthy_at = heartbeat.probe_at.max(now).saturating_add(HEARTBEAT_GRACE);
            }
        } else {
            if sequence <= heartbeat.last_peer_probe {
                return Err(NativeSessionError::Protocol);
            }
            heartbeat.last_peer_probe = sequence;
            heartbeat.reply = Some(sequence);
        }
        Ok(())
    }

    pub(super) fn receive_shutdown(&mut self, now: Duration) -> Result<NativeDelivery, NativeSessionError> {
        let cancelled_outbound = match &mut self.lifecycle {
            Lifecycle::Active(_) => {
                self.lifecycle = Lifecycle::Closing(Shutdown {
                    deadline: now.saturating_add(SHUTDOWN_GRACE),
                    local: LocalShutdown::None,
                    remote: RemoteShutdown::Draining,
                });
                self.cancel_queued_work()
            }
            Lifecycle::Closing(shutdown) if shutdown.remote == RemoteShutdown::None => {
                shutdown.remote = RemoteShutdown::Draining;
                Vec::new()
            }
            _ => return Err(NativeSessionError::Protocol),
        };
        if self.peer == NativePeer::Host {
            self.streams.request_close_all();
        }
        Ok(NativeDelivery::PeerShutdown { cancelled_outbound })
    }

    pub(super) fn receive_shutdown_ack(&mut self) -> Result<(), NativeSessionError> {
        if !self.is_drained() {
            return Err(NativeSessionError::Protocol);
        }
        let Lifecycle::Closing(shutdown) = &mut self.lifecycle else {
            return Err(NativeSessionError::Protocol);
        };
        if shutdown.local != LocalShutdown::Sent {
            return Err(NativeSessionError::Protocol);
        }
        shutdown.local = LocalShutdown::Acknowledged;
        self.finish_shutdown_if_acknowledged();
        Ok(())
    }

    /// Before it sees shutdown, the peer can have already sent more work. While
    /// closing we consume that work's protocol obligations without starting handlers.
    pub(super) fn discard_crossing_work(&self) -> Result<bool, NativeSessionError> {
        match &self.lifecycle {
            Lifecycle::Active(_) => Ok(false),
            Lifecycle::Closing(shutdown)
                if shutdown.remote == RemoteShutdown::None && shutdown.local != LocalShutdown::Acknowledged =>
            {
                Ok(true)
            }
            _ => Err(NativeSessionError::Protocol),
        }
    }

    fn cancel_queued_work(&mut self) -> Vec<WireCounter> {
        let mut cancelled = Vec::new();
        while let Some(frame) = self.work.pop_front() {
            match frame.sent {
                Sent::Request(id) => {
                    let request = self.outbound.remove(&id).expect("queued request");
                    self.tx.release_one(request.terms.charge);
                    cancelled.push(id);
                }
                Sent::Event(bytes) => self.tx.release_one(bytes),
                _ => unreachable!("only requests and events are queued as work"),
            }
        }
        cancelled
    }

    fn is_drained(&self) -> bool {
        self.tx.outstanding().frames == 0 && self.rx.outstanding().frames == 0 && self.streams.is_empty()
    }

    fn finish_shutdown_if_acknowledged(&mut self) {
        if let Lifecycle::Closing(shutdown) = &self.lifecycle
            && matches!(shutdown.local, LocalShutdown::None | LocalShutdown::Acknowledged)
            && matches!(shutdown.remote, RemoteShutdown::None | RemoteShutdown::Acknowledged)
        {
            self.retire(NativeRetirementReason::GracefulShutdown);
        }
    }

    pub(super) fn receive_crossing_request(
        &mut self,
        delivery: NativeDelivery,
        discard: bool,
        now: Duration,
    ) -> Result<Option<NativeDelivery>, NativeSessionError> {
        if !discard {
            return Ok(Some(delivery));
        }
        let NativeDelivery::Request { id, .. } = delivery else {
            unreachable!("request delivery")
        };
        self.complete_request(id, NativeOutcome::Cancelled {}, now)?;
        Ok(None)
    }
}
