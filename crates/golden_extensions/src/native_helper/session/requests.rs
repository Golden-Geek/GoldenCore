use super::{
    Arc, CompiledSchema, Duration, NativeCompletion, NativeDelivery, NativeMessage, NativeOutcome, NativeRouteKey,
    NativeRouteKind, NativeSession, NativeSessionError, QueuedBody, QueuedFrame, Sent, Value, WireCounter, body_bytes,
    next_id, validate,
};
use crate::MAX_INVOCATION_MS;

use super::super::handshake::MIN_SESSION_FRAME_BYTES;

pub(super) struct RequestTerms {
    pub charge: u32,
    pub reply_bytes: u32,
    deadline: Duration,
    output: Arc<CompiledSchema>,
}

pub(super) struct OutboundRequest {
    pub terms: RequestTerms,
    pub sent: bool,
    pub settled: bool,
}

pub(super) struct InboundRequest {
    pub terms: RequestTerms,
    pub cancelled: bool,
    pub response_queued: bool,
}

impl NativeSession {
    /// True while the transport still reserves this outbound request's credit.
    pub fn request_pending(&self, id: WireCounter) -> bool {
        self.outbound.contains_key(&id)
    }

    /// Next request or lifecycle deadline for scheduling a transport wake.
    pub fn next_deadline(&self) -> Option<Duration> {
        let lifecycle = self.lifecycle.next_deadline()?;
        let outbound = self
            .outbound
            .values()
            .filter(|call| !call.settled)
            .map(|call| call.terms.deadline);
        let inbound = self
            .inbound
            .values()
            .filter(|call| !call.cancelled && !call.response_queued)
            .map(|call| call.terms.deadline);
        Some(outbound.chain(inbound).fold(lifecycle, Duration::min))
    }

    /// Validates and queues one call. Credit reserves the request body and the
    /// maximum reply body until the call completes on the wire.
    pub fn send_request(
        &mut self,
        route: &NativeRouteKey,
        input: Value,
        remaining_ms: u32,
        reply_bytes: u32,
        now: Duration,
    ) -> Result<WireCounter, NativeSessionError> {
        self.check_lifecycle_deadline(now)?;
        self.require_active()?;
        let output = self.request_route(route, &input, true)?;
        let deadline = self.deadline(remaining_ms, reply_bytes, now)?;
        let id = next_id(self.last_sent_id)?;
        let message = NativeMessage::Request {
            request_id: id,
            route: route.clone(),
            remaining_ms,
            reply_bytes,
            input,
        };
        let charge = body_bytes(&self.encode(&message)?) + reply_bytes;
        self.tx.reserve(charge)?;
        self.last_sent_id = id.get();
        self.outbound.insert(
            id,
            OutboundRequest {
                terms: RequestTerms {
                    charge,
                    reply_bytes,
                    deadline,
                    output,
                },
                sent: false,
                settled: false,
            },
        );
        self.work.push_back(QueuedFrame {
            body: QueuedBody::Request(message),
            sent: Sent::Request(id),
        });
        Ok(id)
    }

    /// Completes the caller immediately and queues cancellation independently of work credit.
    /// A sent call holds its reservation until its terminal reply or session retirement.
    pub fn cancel_request(&mut self, id: WireCounter) -> Result<Option<NativeDelivery>, NativeSessionError> {
        self.require_open()?;
        self.settle_local(id, NativeCompletion::Cancelled)
    }

    /// Queues a terminal response after the local worker releases this call.
    /// Cancellation wins over a concurrently completed outcome.
    pub fn complete_request(
        &mut self,
        id: WireCounter,
        outcome: NativeOutcome,
        now: Duration,
    ) -> Result<(), NativeSessionError> {
        self.check_lifecycle_deadline(now)?;
        let request = self
            .inbound
            .get(&id)
            .filter(|request| !request.response_queued)
            .ok_or(NativeSessionError::UnknownWork)?;
        let outcome = if request.cancelled || now >= request.terms.deadline {
            NativeOutcome::Cancelled {}
        } else {
            outcome
        };
        check_outcome(&request.terms, &outcome)?;
        let bytes = self.encode(&NativeMessage::Response {
            request_id: id,
            outcome,
        })?;
        if body_bytes(&bytes) > request.terms.reply_bytes {
            return Err(NativeSessionError::Budget);
        }
        self.inbound.get_mut(&id).expect("known request").response_queued = true;
        self.control.push_back(QueuedFrame {
            body: QueuedBody::Encoded(bytes),
            sent: Sent::Response(id),
        });
        Ok(())
    }

    /// Advances lifecycle and call timers on the owner's monotonic clock.
    /// The owner can take the retirement report when the lifecycle deadline elapses.
    pub fn expire(&mut self, now: Duration) -> Result<Vec<NativeDelivery>, NativeSessionError> {
        self.require_open()?;
        if self.check_lifecycle_deadline(now).is_err() {
            return Ok(Vec::new());
        }
        let expired: Vec<_> = self
            .outbound
            .iter()
            .filter_map(|(&id, call)| (!call.settled && now >= call.terms.deadline).then_some(id))
            .collect();
        let mut deliveries = Vec::new();
        for id in expired {
            if let Some(delivery) = self.settle_local(id, NativeCompletion::Deadline)? {
                deliveries.push(delivery);
            }
        }
        for (&id, call) in &mut self.inbound {
            if !call.cancelled && !call.response_queued && now >= call.terms.deadline {
                call.cancelled = true;
                deliveries.push(NativeDelivery::CancelRequest { id });
            }
        }
        Ok(deliveries)
    }

    pub(super) fn receive_request(
        &mut self,
        id: WireCounter,
        route: NativeRouteKey,
        remaining_ms: u32,
        reply_bytes: u32,
        input: Value,
        bytes: u32,
        now: Duration,
    ) -> Result<NativeDelivery, NativeSessionError> {
        if id <= self.last_received_id {
            return Err(NativeSessionError::Protocol);
        }
        let deadline = self.deadline(remaining_ms, reply_bytes, now)?;
        let output = self.request_route(&route, &input, false)?;
        let charge = bytes + reply_bytes;
        self.rx.reserve(charge)?;
        self.last_received_id = id;
        self.inbound.insert(
            id,
            InboundRequest {
                terms: RequestTerms {
                    charge,
                    reply_bytes,
                    deadline,
                    output,
                },
                cancelled: false,
                response_queued: false,
            },
        );
        Ok(NativeDelivery::Request {
            id,
            route,
            input,
            deadline,
        })
    }

    pub(super) fn receive_response(
        &mut self,
        id: WireCounter,
        outcome: NativeOutcome,
        bytes: u32,
        now: Duration,
    ) -> Result<Option<NativeDelivery>, NativeSessionError> {
        let request = self
            .outbound
            .get(&id)
            .filter(|request| request.sent)
            .ok_or(NativeSessionError::UnknownWork)?;
        if bytes > request.terms.reply_bytes {
            return Err(NativeSessionError::Budget);
        }
        check_outcome(&request.terms, &outcome)?;
        let delivery = (!request.settled).then(|| NativeDelivery::Completion {
            id,
            outcome: if now >= request.terms.deadline {
                NativeCompletion::Deadline
            } else {
                NativeCompletion::Response(outcome)
            },
        });
        self.tx.release_one(request.terms.charge);
        self.outbound.remove(&id);
        self.control
            .retain(|frame| !matches!(frame.sent, Sent::Cancel(pending) if pending == id));
        Ok(delivery)
    }

    pub(super) fn receive_cancel(&mut self, id: WireCounter) -> Result<Option<NativeDelivery>, NativeSessionError> {
        if id.get() == 0 || id > self.last_received_id {
            return Err(NativeSessionError::Protocol);
        }
        // A terminal response may already be queued or travelling in the opposite direction.
        let Some(request) = self
            .inbound
            .get_mut(&id)
            .filter(|call| !call.response_queued && !call.cancelled)
        else {
            return Ok(None);
        };
        request.cancelled = true;
        Ok(Some(NativeDelivery::CancelRequest { id }))
    }

    pub(super) fn request_for_write(&mut self, message: &mut NativeMessage, now: Duration) -> Option<WireCounter> {
        let NativeMessage::Request {
            request_id,
            remaining_ms,
            ..
        } = message
        else {
            unreachable!("queued request");
        };
        let id = *request_id;
        let call = self.outbound.get(&id).expect("queued request");
        if now >= call.terms.deadline {
            self.tx.release_one(call.terms.charge);
            self.outbound.remove(&id);
            return Some(id);
        }
        *remaining_ms = (call.terms.deadline - now)
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(*remaining_ms)) as u32;
        None
    }

    fn settle_local(
        &mut self,
        id: WireCounter,
        outcome: NativeCompletion,
    ) -> Result<Option<NativeDelivery>, NativeSessionError> {
        let Some(request) = self.outbound.get(&id).filter(|request| !request.settled) else {
            return Ok(None);
        };
        if request.sent {
            let bytes = self.encode(&NativeMessage::Cancel { request_id: id })?;
            self.outbound.get_mut(&id).expect("known request").settled = true;
            self.control.push_back(QueuedFrame {
                body: QueuedBody::Encoded(bytes),
                sent: Sent::Cancel(id),
            });
        } else {
            self.work
                .retain(|frame| !matches!(frame.sent, Sent::Request(pending) if pending == id));
            self.tx.release_one(request.terms.charge);
            self.outbound.remove(&id);
        }
        Ok(Some(NativeDelivery::Completion { id, outcome }))
    }

    fn request_route(
        &self,
        route: &NativeRouteKey,
        input: &Value,
        sending: bool,
    ) -> Result<Arc<CompiledSchema>, NativeSessionError> {
        let route = self.route(route, NativeRouteKind::Service, sending)?;
        validate(&route.input, input)?;
        route.output.clone().ok_or(NativeSessionError::Schema)
    }

    fn deadline(&self, remaining_ms: u32, reply_bytes: u32, now: Duration) -> Result<Duration, NativeSessionError> {
        if !(1..=MAX_INVOCATION_MS).contains(&remaining_ms)
            || !(MIN_SESSION_FRAME_BYTES..=self.max_frame_bytes).contains(&reply_bytes)
        {
            return Err(NativeSessionError::Budget);
        }
        now.checked_add(Duration::from_millis(u64::from(remaining_ms)))
            .ok_or(NativeSessionError::Budget)
    }
}

fn check_outcome(terms: &RequestTerms, outcome: &NativeOutcome) -> Result<(), NativeSessionError> {
    if let NativeOutcome::Ok { output } = outcome {
        validate(&terms.output, output)?;
    }
    Ok(())
}
