use std::{io, time::Duration};

use golden_extensions::{
    ContentDigest, WireCounter,
    native_helper::{
        NATIVE_D3D11_STREAM_FEATURE, NATIVE_D3D11_STREAM_FORMAT, NATIVE_PROTOCOL, NATIVE_SHARED_STREAM_FEATURE,
        NativeAccept, NativeCredit, NativeD3d11Stream, NativeDelivery, NativeFeature, NativeFraming,
        NativeHandshakeError, NativeHello, NativeHelperFrame, NativeHostFrame, NativeHostHandshake, NativeHostPolicy,
        NativeIdentity, NativeMessage, NativePeer, NativeRetirementReason, NativeSession, NativeSessionError,
        NativeStreamDelivery, NativeStreamFrame, NativeStreamLayout, NativeStreamOffer, NativeStreamOverflow,
        NativeStreamSignal, NativeWrite,
    },
};
use serde_json::Value;

const NOW: Duration = Duration::ZERO;
const MIB: u32 = 1024 * 1024;

fn id(value: u64) -> WireCounter {
    WireCounter::new(value)
}

fn hello() -> NativeHello {
    NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: vec![NativeFeature {
            id: NATIVE_SHARED_STREAM_FEATURE.parse().unwrap(),
            required: false,
        }],
        routes: vec![],
        max_frame_bytes: 4096,
        receive_credit: NativeCredit { frames: 4, bytes: 4096 },
    }
}

fn admit(hello: &NativeHello, broker_available: bool) -> Result<NativeAccept, NativeHandshakeError> {
    admit_features(
        hello,
        if broker_available {
            self::hello().features
        } else {
            vec![]
        },
    )
}

fn admit_features(hello: &NativeHello, features: Vec<NativeFeature>) -> Result<NativeAccept, NativeHandshakeError> {
    let handshake = NativeHostHandshake::new(
        NativeIdentity {
            package: "studio.stream".parse().unwrap(),
            archive_digest: ContentDigest::hash(b"stream-fixture"),
            variant: "fixture".parse().unwrap(),
            generation: id(1),
        },
        NativeHostPolicy {
            features,
            routes: vec![],
            max_frame_bytes: 4096,
            to_host_credit: NativeCredit { frames: 4, bytes: 4096 },
            to_helper_credit: NativeCredit { frames: 4, bytes: 4096 },
        },
    )
    .unwrap();
    handshake.admit(NativeHelperFrame::Hello { offer: hello.clone() }, NOW)
}

#[test]
fn d3d11_negotiates_independently_and_releases_crossing_frames_after_adapter_handoff() {
    let feature = NativeFeature {
        id: NATIVE_D3D11_STREAM_FEATURE.parse().unwrap(),
        required: false,
    };
    let mut hello = hello();
    hello.features.push(feature.clone());
    hello.protocol.max_minor = 2;
    let old = admit_features(&hello, vec![feature.clone()]).unwrap();
    assert!(old.features.is_empty());
    hello.protocol = NATIVE_PROTOCOL;
    assert!(admit_features(&hello, vec![]).unwrap().features.is_empty());
    let accepted = admit_features(&hello, vec![feature]).unwrap();
    let helper_accept = hello
        .verify_accept(
            NativeHostFrame::Accept {
                session: accepted.clone(),
            },
            NOW,
        )
        .unwrap();
    let mut host = NativeSession::new(NativePeer::Host, accepted, vec![]).unwrap();
    let mut helper = NativeSession::new(NativePeer::Helper, helper_accept, vec![]).unwrap();
    assert!(host.supports_d3d11_streams() && helper.supports_d3d11_streams());
    assert!(!host.supports_shared_streams());
    let mut texture = offer(1, 1, 4 * 3 * 4, NativeStreamOverflow::Backpressure);
    assert!(matches!(
        host.open_stream(texture.clone()),
        Err(NativeSessionError::StreamUnavailable)
    ));
    texture.layout.format = NATIVE_D3D11_STREAM_FORMAT.parse().unwrap();
    texture.d3d11 = Some(NativeD3d11Stream {
        adapter_low: 7,
        adapter_high: -1,
        width: 4,
        height: 3,
    });
    let mut inconsistent = texture.clone();
    inconsistent.layout.slot_bytes -= 1;
    assert!(matches!(
        host.open_stream(inconsistent),
        Err(NativeSessionError::StreamBounds)
    ));
    let bytes = texture.layout.slot_bytes;
    let stream_id = open(&mut host, &mut helper, texture);
    assert!(matches!(
        helper.publish_stream_frame(stream_id, bytes - 1, |_| panic!("partial GPU image")),
        Err(NativeSessionError::StreamBounds)
    ));
    let frame = helper
        .publish_stream_frame(stream_id, bytes, |_| Ok(()))
        .unwrap()
        .unwrap();
    host.close_stream(stream_id).unwrap();
    assert_eq!(
        exchange(&mut host, &mut helper),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Close { stream_id }))
    );
    assert_eq!(
        exchange(&mut helper, &mut host),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Ready {
            stream_id,
            frame,
            discard: true
        }))
    );
    assert!(!helper.stream_can_detach(stream_id));
    host.release_stream_frame(stream_id, frame).unwrap();
    assert_eq!(exchange(&mut host, &mut helper), None);
    assert!(helper.stream_can_detach(stream_id));
    helper.acknowledge_stream_close(stream_id).unwrap();
    assert_eq!(
        exchange(&mut helper, &mut host),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Closed { stream_id }))
    );
}

fn peers() -> (NativeSession, NativeSession) {
    let hello = hello();
    let accepted = admit(&hello, true).unwrap();
    let verified = hello
        .verify_accept(
            NativeHostFrame::Accept {
                session: accepted.clone(),
            },
            NOW,
        )
        .unwrap();
    (
        NativeSession::new(NativePeer::Host, accepted, vec![]).unwrap(),
        NativeSession::new(NativePeer::Helper, verified, vec![]).unwrap(),
    )
}

fn offer(key: u64, slots: u8, slot_bytes: u32, overflow: NativeStreamOverflow) -> NativeStreamOffer {
    NativeStreamOffer {
        mapping_key: id(key),
        scope: "test-data".parse().unwrap(),
        layout: NativeStreamLayout {
            format: "opaque-bytes".parse().unwrap(),
            slots,
            slot_bytes,
            overflow,
        },
        d3d11: None,
    }
}

fn exchange(from: &mut NativeSession, to: &mut NativeSession) -> Option<NativeDelivery> {
    let mut wire = Vec::new();
    let write = from.write_next(&mut wire, NOW).unwrap();
    let received = to.read_next(&mut wire.as_slice(), || NOW).unwrap();
    match (write, &received) {
        (
            NativeWrite::StreamOffered(id),
            Some(NativeDelivery::Stream(NativeStreamDelivery::Offer { stream_id, .. })),
        ) => {
            assert_eq!(id, *stream_id);
        }
        (NativeWrite::Sent | NativeWrite::StreamOffered(_), _) => {}
        _ => panic!("expected a complete frame"),
    }
    received
}

fn open(host: &mut NativeSession, helper: &mut NativeSession, offer: NativeStreamOffer) -> WireCounter {
    let stream_id = host.open_stream(offer.clone()).unwrap();
    assert_eq!(
        exchange(host, helper),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Offer {
            stream_id,
            offer,
            discard: false
        }))
    );
    helper.respond_to_stream(stream_id, true).unwrap();
    assert_eq!(
        exchange(helper, host),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Opened {
            stream_id,
            accepted: true
        }))
    );
    stream_id
}

fn forged(peer: &mut NativeSession, from: NativePeer, signal: NativeStreamSignal) -> NativeSessionError {
    let mut wire = Vec::new();
    let message = NativeMessage::SharedStream { signal };
    let codec = NativeFraming::default();
    match from {
        NativePeer::Host => codec.write_host(&mut wire, &NativeHostFrame::Message { message }),
        NativePeer::Helper => codec.write_helper(&mut wire, &NativeHelperFrame::Message { message }),
    }
    .unwrap();
    peer.read_next(&mut wire.as_slice(), || NOW).unwrap_err()
}

#[test]
fn negotiation_requires_v1_2_a_broker_and_room_for_stream_controls() {
    for (minor, max_frame_bytes, broker) in [(0, 4096, true), (1, 4096, true), (2, 128, true), (2, 4096, false)] {
        let mut hello = hello();
        hello.protocol.max_minor = minor;
        hello.max_frame_bytes = max_frame_bytes;
        let accepted = admit(&hello, broker).unwrap();
        assert_eq!(accepted.protocol.minor, minor);
        assert!(accepted.features.is_empty());
        hello
            .verify_accept(
                NativeHostFrame::Accept {
                    session: accepted.clone(),
                },
                NOW,
            )
            .unwrap();
        let mut session = NativeSession::new(NativePeer::Host, accepted, vec![]).unwrap();
        assert!(!session.supports_shared_streams());
        assert!(matches!(
            session.open_stream(offer(1, 2, 64, NativeStreamOverflow::Backpressure)),
            Err(NativeSessionError::StreamUnavailable)
        ));
        hello.features[0].required = true;
        assert_eq!(
            admit(&hello, broker).unwrap_err(),
            NativeHandshakeError::Feature(hello.features[0].id.clone())
        );
    }

    let mut hello = hello();
    let mut accepted = admit(&hello, true).unwrap();
    hello.protocol.max_minor = 0;
    accepted.protocol.minor = 0;
    assert_eq!(
        hello
            .verify_accept(NativeHostFrame::Accept { session: accepted }, NOW)
            .unwrap_err(),
        NativeHandshakeError::Declaration
    );
}

#[test]
fn json_fixture_uses_typed_control_and_decimal_sequences_without_bulk_bytes() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/native-shared-stream-v1.json")).unwrap();
    let codec = NativeFraming::new(512).unwrap();
    let open: NativeHostFrame = serde_json::from_value(fixture["open"].clone()).unwrap();
    let ready: NativeHelperFrame = serde_json::from_value(fixture["ready"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&open).unwrap(), fixture["open"]);
    assert_eq!(serde_json::to_value(&ready).unwrap(), fixture["ready"]);
    let d3d11: NativeHostFrame = serde_json::from_value(fixture["d3d11Open"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&d3d11).unwrap(), fixture["d3d11Open"]);
    let mut wire = Vec::new();
    codec.write_host(&mut wire, &open).unwrap();
    assert_eq!(codec.read_host(&mut wire.as_slice()).unwrap(), Some(open));
    wire.clear();
    codec.write_helper(&mut wire, &ready).unwrap();
    assert_eq!(codec.read_helper(&mut wire.as_slice()).unwrap(), Some(ready));
    wire.clear();
    codec.write_host(&mut wire, &d3d11).unwrap();
    assert_eq!(codec.read_host(&mut wire.as_slice()).unwrap(), Some(d3d11));
    let mut injected = fixture["ready"].clone();
    injected["message"]["signal"]["frame"]["payload"] = Value::String("bulk data".into());
    assert!(serde_json::from_value::<NativeHelperFrame>(injected).is_err());
}

#[test]
fn slot_is_owned_until_release_crosses_the_wire_and_overflow_never_overwrites() {
    let (mut host, mut helper) = peers();
    let offered = offer(1, 2, 4, NativeStreamOverflow::DropNewest);
    let stream_id = open(&mut host, &mut helper, offered.clone());
    let mut mapping = vec![0; offered.layout.capacity_bytes().unwrap() as usize];
    let mut publish = |peer: &mut NativeSession, pixel: u8| {
        peer.publish_stream_frame(stream_id, 4, |frame| {
            let range = offered.layout.slot_range(frame.slot).unwrap();
            mapping[range.start as usize..range.end as usize].fill(pixel);
            Ok(())
        })
        .unwrap()
        .unwrap()
    };
    let first = publish(&mut helper, 11);
    let second = publish(&mut helper, 22);
    assert_eq!(
        (first.slot, first.sequence, second.slot, second.sequence),
        (0, id(1), 1, id(2))
    );
    for frame in [first, second] {
        assert_eq!(
            exchange(&mut helper, &mut host),
            Some(NativeDelivery::Stream(NativeStreamDelivery::Ready {
                stream_id,
                frame,
                discard: false
            }))
        );
    }
    host.release_stream_frame(stream_id, first).unwrap();
    assert!(host.release_stream_frame(stream_id, first).is_err());
    assert_eq!(
        helper
            .publish_stream_frame(stream_id, 4, |_| panic!("would overwrite live mapping"))
            .unwrap(),
        None
    );
    assert_eq!(exchange(&mut host, &mut helper), None);
    let third = publish(&mut helper, 33);
    assert_eq!((third.slot, third.sequence), (first.slot, id(3)));
    assert_eq!(mapping, [33, 33, 33, 33, 22, 22, 22, 22]);
    assert_eq!(
        exchange(&mut helper, &mut host),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Ready {
            stream_id,
            frame: third,
            discard: false,
        }))
    );
    assert!(host.release_stream_frame(stream_id, first).is_err());
}

#[test]
fn limits_and_write_failure_leave_prior_ownership_unchanged() {
    let (mut host, mut helper) = peers();
    for (slots, slot_bytes) in [(0, 1), (9, 1), (1, 0), (8, u32::MAX)] {
        assert!(matches!(
            host.open_stream(offer(1, slots, slot_bytes, NativeStreamOverflow::Backpressure)),
            Err(NativeSessionError::StreamBounds)
        ));
    }
    let stream_id = open(
        &mut host,
        &mut helper,
        offer(1, 1, 48 * MIB, NativeStreamOverflow::Backpressure),
    );
    assert!(matches!(
        host.open_stream(offer(2, 1, 17 * MIB, NativeStreamOverflow::Backpressure)),
        Err(NativeSessionError::Busy)
    ));
    assert!(matches!(
        helper.publish_stream_frame(stream_id, 48 * MIB + 1, |_| panic!("out of bounds")),
        Err(NativeSessionError::StreamBounds)
    ));
    assert!(matches!(
        helper.publish_stream_frame(stream_id, 1, |_| Err(io::Error::other("mapping unavailable"))),
        Err(NativeSessionError::StreamWrite(_))
    ));
    let first = helper.publish_stream_frame(stream_id, 1, |_| Ok(())).unwrap().unwrap();
    assert_eq!(first.sequence, id(1));
    assert!(matches!(
        helper.publish_stream_frame(stream_id, 1, |_| panic!("no slot available")),
        Err(NativeSessionError::Busy)
    ));
    for key in 2..=4 {
        host.open_stream(offer(key, 1, 1, NativeStreamOverflow::Backpressure))
            .unwrap();
    }
    assert!(matches!(
        host.open_stream(offer(5, 1, 1, NativeStreamOverflow::Backpressure)),
        Err(NativeSessionError::Busy)
    ));
    assert_eq!(host.stream_reservations().len(), 4);
}

#[test]
fn graceful_shutdown_drains_a_held_slot_and_discards_a_crossing_frame() {
    let (mut host, mut helper) = peers();
    let stream_id = open(
        &mut host,
        &mut helper,
        offer(1, 2, 64, NativeStreamOverflow::Backpressure),
    );
    let held = helper.publish_stream_frame(stream_id, 16, |_| Ok(())).unwrap().unwrap();
    exchange(&mut helper, &mut host).unwrap();
    helper.publish_stream_frame(stream_id, 16, |_| Ok(())).unwrap().unwrap();
    host.begin_shutdown(NOW).unwrap();
    assert_eq!(
        exchange(&mut host, &mut helper),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Close { stream_id }))
    );
    assert_eq!(exchange(&mut helper, &mut host), None);
    assert_eq!(exchange(&mut host, &mut helper), None);
    assert!(!helper.stream_can_detach(stream_id));
    assert!(helper.acknowledge_stream_close(stream_id).is_err());
    assert_eq!(host.write_next(&mut Vec::new(), NOW).unwrap(), NativeWrite::Idle);
    host.release_stream_frame(stream_id, held).unwrap();
    assert_eq!(exchange(&mut host, &mut helper), None);
    assert!(helper.stream_can_detach(stream_id));
    helper.acknowledge_stream_close(stream_id).unwrap();
    assert_eq!(host.stream_reservations()[0].capacity_bytes, 128);
    assert_eq!(
        exchange(&mut helper, &mut host),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Closed { stream_id }))
    );
    assert!(host.stream_reservations().is_empty());
    assert!(matches!(
        exchange(&mut host, &mut helper),
        Some(NativeDelivery::PeerShutdown { .. })
    ));
    assert_eq!(exchange(&mut helper, &mut host), None);
    for mut peer in [host, helper] {
        let report = peer.take_retirement().unwrap();
        assert_eq!(report.reason, NativeRetirementReason::GracefulShutdown);
        assert!(report.unresolved_streams.is_empty());
    }
}

#[test]
fn pending_offer_crossing_helper_shutdown_delivers_the_mapping_record_obligation() {
    let (mut host, mut helper) = peers();
    let stream_id = host
        .open_stream(offer(1, 2, 64, NativeStreamOverflow::Backpressure))
        .unwrap();
    helper.begin_shutdown(NOW).unwrap();
    assert!(matches!(
        exchange(&mut helper, &mut host),
        Some(NativeDelivery::PeerShutdown { .. })
    ));
    assert!(
        matches!(exchange(&mut host, &mut helper), Some(NativeDelivery::Stream(NativeStreamDelivery::Offer { stream_id: id, discard: true, .. })) if id == stream_id)
    );
    assert!(matches!(
        helper.respond_to_stream(stream_id, true),
        Err(NativeSessionError::Closing)
    ));
    helper.respond_to_stream(stream_id, false).unwrap();
    assert_eq!(
        exchange(&mut helper, &mut host),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Opened {
            stream_id,
            accepted: false
        }))
    );
    assert_eq!(exchange(&mut host, &mut helper), None);
    assert!(host.is_retired() && helper.is_retired());
}

#[test]
fn a_declined_offer_releases_capacity_and_its_mapping_key_cannot_be_replayed() {
    let (mut host, mut helper) = peers();
    let original = offer(1, 1, 64 * MIB, NativeStreamOverflow::Backpressure);
    let stream_id = host.open_stream(original.clone()).unwrap();
    exchange(&mut host, &mut helper).unwrap();
    helper.respond_to_stream(stream_id, false).unwrap();
    assert_eq!(
        exchange(&mut helper, &mut host),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Opened {
            stream_id,
            accepted: false
        }))
    );
    assert!(host.stream_reservations().is_empty() && helper.stream_reservations().is_empty());
    assert!(matches!(host.open_stream(original), Err(NativeSessionError::Protocol)));
    let replacement = open(
        &mut host,
        &mut helper,
        offer(2, 1, 64 * MIB, NativeStreamOverflow::Backpressure),
    );
    assert_eq!(replacement, id(2));
}

#[test]
fn shutdown_timeout_preserves_mapping_after_the_peer_stops_responding() {
    let (mut host, mut helper) = peers();
    let stream_id = open(
        &mut host,
        &mut helper,
        offer(1, 1, 64, NativeStreamOverflow::Backpressure),
    );
    host.begin_shutdown(NOW).unwrap();
    assert_eq!(
        exchange(&mut host, &mut helper),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Close { stream_id }))
    );
    let mut wire = Vec::new();
    assert!(matches!(
        host.write_next(&mut wire, Duration::from_secs(2)),
        Err(NativeSessionError::Closed)
    ));
    assert!(wire.is_empty());
    let report = host.take_retirement().unwrap();
    assert_eq!(report.reason, NativeRetirementReason::ShutdownTimeout);
    assert_eq!(report.unresolved_streams[0].stream_id, stream_id);
    assert_eq!(report.unresolved_streams[0].capacity_bytes, 64);
}

#[test]
fn false_acknowledgement_and_disconnection_keep_unresolved_mappings_in_retirement() {
    let (mut host, mut helper) = peers();
    let stream_id = open(
        &mut host,
        &mut helper,
        offer(1, 2, 1024, NativeStreamOverflow::Backpressure),
    );
    helper.publish_stream_frame(stream_id, 16, |_| Ok(())).unwrap().unwrap();
    exchange(&mut helper, &mut host).unwrap();
    host.close_stream(stream_id).unwrap();
    exchange(&mut host, &mut helper).unwrap();
    let reservation = host.stream_reservations();
    assert!(matches!(
        forged(&mut host, NativePeer::Helper, NativeStreamSignal::Closed { stream_id }),
        NativeSessionError::Protocol
    ));
    helper.disconnect();
    for (mut peer, reason) in [
        (host, NativeRetirementReason::Protocol),
        (helper, NativeRetirementReason::Disconnected),
    ] {
        let report = peer.take_retirement().unwrap();
        assert_eq!(report.reason, reason);
        assert_eq!(report.unresolved_streams, reservation);
        assert_eq!(report.unresolved_streams[0].capacity_bytes, 2048);
        assert!(peer.take_retirement().is_none());
    }
}

#[test]
fn bad_sequence_slot_and_byte_counts_fail_closed() {
    for (slot, sequence, bytes) in [(9, 1, 1), (0, 0, 1), (0, 2, 1), (0, 1, 65), (0, 1, 0)] {
        let (mut host, mut helper) = peers();
        let stream_id = open(
            &mut host,
            &mut helper,
            offer(1, 2, 64, NativeStreamOverflow::Backpressure),
        );
        let signal = NativeStreamSignal::Ready {
            stream_id,
            frame: NativeStreamFrame {
                slot,
                sequence: id(sequence),
                bytes,
            },
        };
        assert!(matches!(
            forged(&mut host, NativePeer::Helper, signal),
            NativeSessionError::Protocol | NativeSessionError::StreamBounds
        ));
        assert_eq!(host.take_retirement().unwrap().unresolved_streams.len(), 1);
    }
}
