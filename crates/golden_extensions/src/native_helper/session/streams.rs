use std::{collections::BTreeMap, io};

use super::{
    NativeDelivery, NativeMessage, NativePeer, NativeSession, NativeSessionError, QueuedBody, QueuedFrame, Sent,
    WireCounter, next_id,
};
use crate::native_helper::{
    NativeStreamDelivery, NativeStreamFrame, NativeStreamOffer, NativeStreamOverflow, NativeStreamReservation,
    NativeStreamSignal,
    stream::{MAX_STREAM_BYTES, MAX_STREAMS},
};

pub(super) struct Streams {
    mappings: bool,
    d3d11: bool,
    last_id: u64,
    last_mapping_key: WireCounter,
    entries: BTreeMap<WireCounter, Stream>,
}

struct Stream {
    offer: NativeStreamOffer,
    capacity: u32,
    phase: Phase,
    close_requested: bool,
    sequence: u64,
    slots: Vec<Slot>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    OfferQueued,
    Offered,
    ReplyQueued,
    Active,
    Closing,
    CloseAckQueued,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Free,
    ReadyQueued,
    Held(WireCounter),
    ReleaseQueued,
}

pub(super) enum StreamWrite {
    Open(WireCounter),
    Opened(WireCounter, bool),
    Ready(WireCounter, NativeStreamFrame),
    Release(WireCounter, u8),
    Close(WireCounter),
    Closed(WireCounter),
}

impl Streams {
    pub(super) fn new(mappings: bool, d3d11: bool) -> Self {
        Self {
            mappings,
            d3d11,
            last_id: 0,
            last_mapping_key: WireCounter::new(0),
            entries: BTreeMap::new(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn reservations(&self) -> Vec<NativeStreamReservation> {
        self.entries
            .iter()
            .map(|(&stream_id, stream)| NativeStreamReservation {
                stream_id,
                mapping_key: stream.offer.mapping_key,
                capacity_bytes: stream.capacity,
            })
            .collect()
    }

    fn prepare(&self, id: WireCounter, offer: NativeStreamOffer, phase: Phase) -> Result<Stream, NativeSessionError> {
        let negotiated = if offer.d3d11.is_some() {
            self.d3d11
        } else {
            self.mappings
        };
        if !negotiated {
            return Err(NativeSessionError::StreamUnavailable);
        }
        if id != next_id(self.last_id)? || offer.mapping_key <= self.last_mapping_key {
            return Err(NativeSessionError::Protocol);
        }
        let capacity = offer.capacity_bytes().ok_or(NativeSessionError::StreamBounds)?;
        let charged = self.entries.values().map(|entry| entry.capacity).sum::<u32>();
        if self.entries.len() >= MAX_STREAMS || charged + capacity > MAX_STREAM_BYTES {
            return Err(NativeSessionError::Busy);
        }
        Ok(Stream {
            slots: vec![Slot::Free; usize::from(offer.layout.slots)],
            offer,
            capacity,
            phase,
            close_requested: false,
            sequence: 0,
        })
    }

    fn insert(&mut self, id: WireCounter, stream: Stream) {
        self.last_id = id.get();
        self.last_mapping_key = stream.offer.mapping_key;
        self.entries.insert(id, stream);
    }

    fn get(&self, id: WireCounter) -> Result<&Stream, NativeSessionError> {
        self.entries.get(&id).ok_or(NativeSessionError::UnknownWork)
    }

    pub(super) fn request_close_all(&mut self) {
        for stream in self.entries.values_mut() {
            stream.close_requested = true;
        }
    }

    pub(super) fn written(&mut self, sent: StreamWrite) {
        match sent {
            StreamWrite::Open(id) => self.entry(id).phase = Phase::Offered,
            StreamWrite::Opened(id, true) => self.entry(id).phase = Phase::Active,
            StreamWrite::Opened(id, false) | StreamWrite::Closed(id) => {
                self.entries.remove(&id);
            }
            StreamWrite::Ready(id, frame) => self.entry(id).slots[usize::from(frame.slot)] = Slot::Held(frame.sequence),
            StreamWrite::Release(id, slot) => self.entry(id).slots[usize::from(slot)] = Slot::Free,
            StreamWrite::Close(id) => self.entry(id).phase = Phase::Closing,
        }
    }

    fn entry(&mut self, id: WireCounter) -> &mut Stream {
        self.entries.get_mut(&id).expect("validated stream")
    }
}

impl NativeSession {
    /// True when the host and helper negotiated bounded helper-to-host mapped streams.
    pub fn supports_shared_streams(&self) -> bool {
        self.streams.mappings
    }

    /// True when the host and helper negotiated D3D11 NT texture slots.
    pub fn supports_d3d11_streams(&self) -> bool {
        self.streams.d3d11
    }

    /// Mappings and bytes still charged to this session, including pending close.
    pub fn stream_reservations(&self) -> Vec<NativeStreamReservation> {
        self.streams.reservations()
    }

    /// Offers a mapping already reserved and granted to this helper by the host broker.
    pub fn open_stream(&mut self, offer: NativeStreamOffer) -> Result<WireCounter, NativeSessionError> {
        self.require_active()?;
        self.check_stream_peer(NativePeer::Host)?;
        let id = next_id(self.streams.last_id)?;
        let stream = self.streams.prepare(id, offer.clone(), Phase::OfferQueued)?;
        self.queue_stream(NativeStreamSignal::Open { stream_id: id, offer }, StreamWrite::Open(id))?;
        self.streams.insert(id, stream);
        Ok(id)
    }

    /// Accept after attaching and checking the mapping and format. Decline after releasing
    /// any provisional attachment. An accepted producer can write after the reply is sent.
    pub fn respond_to_stream(&mut self, id: WireCounter, accepted: bool) -> Result<(), NativeSessionError> {
        if accepted {
            self.require_active()?;
        } else {
            self.require_open()?;
        }
        self.check_stream_peer(NativePeer::Helper)?;
        if self.streams.get(id)?.phase != Phase::Offered {
            return Err(NativeSessionError::Protocol);
        }
        self.queue_stream(
            NativeStreamSignal::Opened {
                stream_id: id,
                accepted,
            },
            StreamWrite::Opened(id, accepted),
        )?;
        self.streams.entry(id).phase = Phase::ReplyQueued;
        Ok(())
    }

    /// Writes only to a free slot and publishes its size and sequence on success.
    /// Drop-newest returns `None` without calling `write`. Backpressure returns `Busy`.
    pub fn publish_stream_frame(
        &mut self,
        id: WireCounter,
        bytes: u32,
        write: impl FnOnce(NativeStreamFrame) -> io::Result<()>,
    ) -> Result<Option<NativeStreamFrame>, NativeSessionError> {
        self.require_active()?;
        self.check_stream_peer(NativePeer::Helper)?;
        let stream = self.streams.get(id)?;
        if stream.phase != Phase::Active {
            return Err(NativeSessionError::StreamUnavailable);
        }
        if !stream.offer.permits_frame_bytes(bytes) {
            return Err(NativeSessionError::StreamBounds);
        }
        let Some(slot) = stream.slots.iter().position(|&slot| slot == Slot::Free) else {
            return match stream.offer.layout.overflow {
                NativeStreamOverflow::DropNewest => Ok(None),
                NativeStreamOverflow::Backpressure => Err(NativeSessionError::Busy),
            };
        };
        let frame = NativeStreamFrame {
            slot: slot as u8,
            sequence: next_id(stream.sequence)?,
            bytes,
        };
        let queued = self.stream_frame(
            NativeStreamSignal::Ready { stream_id: id, frame },
            StreamWrite::Ready(id, frame),
        )?;
        write(frame).map_err(NativeSessionError::StreamWrite)?;
        let stream = self.streams.entry(id);
        stream.slots[slot] = Slot::ReadyQueued;
        stream.sequence = frame.sequence.get();
        self.control.push_back(queued);
        Ok(Some(frame))
    }

    /// Returns a slot after the consumer has finished all reads from that frame.
    pub fn release_stream_frame(
        &mut self,
        id: WireCounter,
        frame: NativeStreamFrame,
    ) -> Result<(), NativeSessionError> {
        self.require_open()?;
        self.check_stream_peer(NativePeer::Host)?;
        if self.streams.get(id)?.slots.get(usize::from(frame.slot)) != Some(&Slot::Held(frame.sequence)) {
            return Err(NativeSessionError::UnknownWork);
        }
        self.queue_stream(
            NativeStreamSignal::Release {
                stream_id: id,
                slot: frame.slot,
                sequence: frame.sequence,
            },
            StreamWrite::Release(id, frame.slot),
        )?;
        self.streams.entry(id).slots[usize::from(frame.slot)] = Slot::ReleaseQueued;
        Ok(())
    }

    /// Stops admitting frames and requests close once the offer is answered. Any frames
    /// already held by the consumer must still be released before the helper can close.
    pub fn close_stream(&mut self, id: WireCounter) -> Result<(), NativeSessionError> {
        self.require_open()?;
        self.check_stream_peer(NativePeer::Host)?;
        self.streams.get(id)?;
        self.streams.entry(id).close_requested = true;
        Ok(())
    }

    /// True once the helper has received close and every published slot back.
    pub fn stream_can_detach(&self, id: WireCounter) -> bool {
        self.peer == NativePeer::Helper
            && !self.is_retired()
            && self.streams.get(id).is_ok_and(|stream| {
                stream.phase == Phase::Closing && stream.slots.iter().all(|&slot| slot == Slot::Free)
            })
    }

    /// Acknowledges close after the helper has unmapped and closed the platform backing.
    pub fn acknowledge_stream_close(&mut self, id: WireCounter) -> Result<(), NativeSessionError> {
        self.require_open()?;
        self.check_stream_peer(NativePeer::Helper)?;
        if !self.stream_can_detach(id) {
            return Err(NativeSessionError::Busy);
        }
        self.queue_stream(NativeStreamSignal::Closed { stream_id: id }, StreamWrite::Closed(id))?;
        self.streams.entry(id).phase = Phase::CloseAckQueued;
        Ok(())
    }

    pub(super) fn next_stream_close(&self) -> Result<Option<QueuedFrame>, NativeSessionError> {
        let wanted = self
            .streams
            .entries
            .iter()
            .find(|(_, stream)| stream.close_requested && stream.phase == Phase::Active);
        wanted
            .map(|(&id, _)| self.stream_frame(NativeStreamSignal::Close { stream_id: id }, StreamWrite::Close(id)))
            .transpose()
    }

    pub(super) fn receive_stream(
        &mut self,
        signal: NativeStreamSignal,
    ) -> Result<Option<NativeDelivery>, NativeSessionError> {
        let delivery = match signal {
            NativeStreamSignal::Open { stream_id, offer } => {
                self.check_stream_peer(NativePeer::Helper)?;
                let discard = self.discard_crossing_work()?;
                let stream = self.streams.prepare(stream_id, offer.clone(), Phase::Offered)?;
                self.streams.insert(stream_id, stream);
                NativeStreamDelivery::Offer {
                    stream_id,
                    offer,
                    discard,
                }
            }
            NativeStreamSignal::Opened { stream_id, accepted } => {
                self.check_stream_peer(NativePeer::Host)?;
                if self.streams.get(stream_id)?.phase != Phase::Offered {
                    return Err(NativeSessionError::Protocol);
                }
                if accepted {
                    self.streams.entry(stream_id).phase = Phase::Active;
                } else {
                    self.streams.entries.remove(&stream_id);
                }
                NativeStreamDelivery::Opened { stream_id, accepted }
            }
            NativeStreamSignal::Ready { stream_id, frame } => return self.receive_stream_frame(stream_id, frame),
            NativeStreamSignal::Release {
                stream_id,
                slot,
                sequence,
            } => {
                self.check_stream_peer(NativePeer::Helper)?;
                if self.streams.get(stream_id)?.slots.get(usize::from(slot)) != Some(&Slot::Held(sequence)) {
                    return Err(NativeSessionError::Protocol);
                }
                self.streams.entry(stream_id).slots[usize::from(slot)] = Slot::Free;
                return Ok(None);
            }
            NativeStreamSignal::Close { stream_id } => {
                self.check_stream_peer(NativePeer::Helper)?;
                if self.streams.get(stream_id)?.phase != Phase::Active {
                    return Err(NativeSessionError::Protocol);
                }
                self.streams.entry(stream_id).phase = Phase::Closing;
                NativeStreamDelivery::Close { stream_id }
            }
            NativeStreamSignal::Closed { stream_id } => {
                self.check_stream_peer(NativePeer::Host)?;
                let stream = self.streams.get(stream_id)?;
                if stream.phase != Phase::Closing || stream.slots.iter().any(|&slot| slot != Slot::Free) {
                    return Err(NativeSessionError::Protocol);
                }
                self.streams.entries.remove(&stream_id);
                NativeStreamDelivery::Closed { stream_id }
            }
        };
        Ok(Some(NativeDelivery::Stream(delivery)))
    }

    fn receive_stream_frame(
        &mut self,
        id: WireCounter,
        frame: NativeStreamFrame,
    ) -> Result<Option<NativeDelivery>, NativeSessionError> {
        self.check_stream_peer(NativePeer::Host)?;
        let stream = self.streams.get(id)?;
        let slot = usize::from(frame.slot);
        if !matches!(stream.phase, Phase::Active | Phase::Closing)
            || stream.slots.get(slot) != Some(&Slot::Free)
            || frame.sequence != next_id(stream.sequence)?
        {
            return Err(NativeSessionError::Protocol);
        }
        if !stream.offer.permits_frame_bytes(frame.bytes) {
            return Err(NativeSessionError::StreamBounds);
        }
        let stream = self.streams.entry(id);
        stream.sequence = frame.sequence.get();
        stream.slots[slot] = Slot::Held(frame.sequence);
        let discard = stream.close_requested;
        if discard && stream.offer.d3d11.is_none() {
            self.release_stream_frame(id, frame)?;
            return Ok(None);
        }
        Ok(Some(NativeDelivery::Stream(NativeStreamDelivery::Ready {
            stream_id: id,
            frame,
            discard,
        })))
    }

    fn check_stream_peer(&self, expected: NativePeer) -> Result<(), NativeSessionError> {
        if (self.streams.mappings || self.streams.d3d11) && self.peer == expected {
            Ok(())
        } else {
            Err(NativeSessionError::StreamUnavailable)
        }
    }

    fn queue_stream(&mut self, signal: NativeStreamSignal, sent: StreamWrite) -> Result<(), NativeSessionError> {
        let queued = self.stream_frame(signal, sent)?;
        self.control.push_back(queued);
        Ok(())
    }

    fn stream_frame(&self, signal: NativeStreamSignal, sent: StreamWrite) -> Result<QueuedFrame, NativeSessionError> {
        let bytes = self.encode(&NativeMessage::SharedStream { signal })?;
        Ok(QueuedFrame {
            body: QueuedBody::Encoded(bytes),
            sent: Sent::Stream(sent),
        })
    }
}
