use std::{
    env,
    io::{self, Write},
    num::{NonZeroU32, NonZeroU64},
    time::{Duration, Instant},
};

use golden_extensions::{
    ContentDigest, WireCounter,
    native_helper::{
        NATIVE_PROTOCOL, NATIVE_SHARED_STREAM_FEATURE, NativeCredit, NativeDelivery, NativeFeature, NativeFraming,
        NativeHello, NativeHelperFrame, NativeHostFrame, NativeHostHandshake, NativeHostPolicy, NativeIdentity,
        NativePeer, NativeRetirementReason, NativeSession, NativeStreamDelivery, NativeStreamFrame, NativeStreamLayout,
        NativeStreamOffer, NativeStreamOverflow, NativeWrite,
    },
};
use golden_io::owned_process::{
    ControlPipe, ProcessSpec, RootProcessState, SuspendedProcess,
    shared_mapping::{SharedMappingReader, SharedMappingWriter},
    take_inherited_control,
};

// Every frame exceeds the hard limit of the control channel. The odd size exercises
// non-page-aligned views and slot offsets.
const SLOT_BYTES: u32 = 300_033;
const WAIT: Duration = Duration::from_secs(8);
const NOW: Duration = Duration::ZERO;
const MAPPING_KEY: NonZeroU64 = NonZeroU64::new(1_000).unwrap();

pub(super) fn run() {
    let arguments: Vec<_> = env::args_os().collect();
    if let Some(mode) = arguments
        .get(1)
        .and_then(|mode| mode.to_str())
        .filter(|mode| mode.starts_with("--mapping-"))
    {
        // SAFETY: this fixture phase is reached only as the child of create_with_control.
        let endpoint = unsafe { take_inherited_control(arguments.last().unwrap()) }.unwrap();
        helper(endpoint, mode);
        return;
    }
    #[cfg(target_os = "linux")]
    assert!(
        golden_io::owned_process::has_delegated_native_scope(),
        "run under delegated cgroup v2 ownership"
    );
    #[cfg(target_os = "macos")]
    assert!(
        golden_io::owned_process::has_macos_native_owner(),
        "run with ordinary macOS credentials"
    );

    host("--mapping-graceful");
    host("--mapping-crash");
    host("--mapping-wrong-key");
    host("--mapping-cross-shutdown");
    println!(
        "Native shared mapping verified multi-slot bulk delivery, acknowledged detach, crash retirement and transfer-key rejection"
    );
}

fn window() -> NativeCredit {
    NativeCredit { frames: 4, bytes: 4096 }
}

fn feature() -> NativeFeature {
    NativeFeature {
        id: NATIVE_SHARED_STREAM_FEATURE.parse().unwrap(),
        required: true,
    }
}

fn length(offer: &NativeStreamOffer) -> NonZeroU32 {
    NonZeroU32::new(offer.layout.capacity_bytes().unwrap()).unwrap()
}

fn slot_offset(offer: &NativeStreamOffer, frame: NativeStreamFrame) -> usize {
    offer.layout.slot_range(frame.slot).unwrap().start as usize
}

fn next(pipe: &mut ControlPipe, session: &mut NativeSession) -> Option<NativeDelivery> {
    session
        .read_next(&mut pipe.until(Instant::now() + WAIT), || NOW)
        .unwrap()
}

fn flush(session: &mut NativeSession, pipe: &mut impl Write) {
    while match session.write_next(pipe, NOW).unwrap() {
        NativeWrite::Idle => false,
        NativeWrite::Sent => true,
        other => panic!("unexpected control write {other:?}"),
    } {}
}

fn host(mode: &str) {
    let mut launch = ProcessSpec::new(env::current_exe().unwrap());
    launch.arguments.push(mode.into());
    let (candidate, mut pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
    let process = candidate.resume().unwrap();

    let codec = NativeFraming::default();
    let hello = codec
        .read_helper(&mut pipe.until(Instant::now() + WAIT))
        .unwrap()
        .unwrap();
    let handshake = NativeHostHandshake::new(
        NativeIdentity {
            package: "studio.mapping".parse().unwrap(),
            archive_digest: ContentDigest::hash(b"native-shared-mapping"),
            variant: "fixture".parse().unwrap(),
            generation: WireCounter::new(1),
        },
        NativeHostPolicy {
            features: vec![feature()],
            routes: vec![],
            max_frame_bytes: 4096,
            to_host_credit: window(),
            to_helper_credit: window(),
        },
    )
    .unwrap();
    let accepted = handshake.admit(hello, NOW).unwrap();
    let mut session = NativeSession::new(NativePeer::Host, accepted.clone(), vec![]).unwrap();
    codec
        .write_host(
            &mut pipe.until(Instant::now() + WAIT),
            &NativeHostFrame::Accept { session: accepted },
        )
        .unwrap();

    let offer = NativeStreamOffer {
        mapping_key: WireCounter::new(MAPPING_KEY.get()),
        scope: "test-data".parse().unwrap(),
        layout: NativeStreamLayout {
            format: "opaque-bytes".parse().unwrap(),
            slots: 2,
            slot_bytes: SLOT_BYTES,
            overflow: NativeStreamOverflow::Backpressure,
        },
        d3d11: None,
    };
    let mapping = SharedMappingReader::create(length(&offer)).unwrap();
    assert_eq!(
        mapping
            .read_at(length(&offer).get() as usize, &mut [0])
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let stream = session.open_stream(offer.clone()).unwrap();
    let key = if mode == "--mapping-wrong-key" {
        MAPPING_KEY.checked_add(1).unwrap()
    } else {
        MAPPING_KEY
    };
    if mode == "--mapping-graceful" {
        let (other, mut other_pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
        assert_eq!(
            mapping
                .send_to(&process, &mut other_pipe, key, Instant::now() + WAIT)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        other.terminate(1).unwrap();
        assert!(other.wait_tree(WAIT).unwrap());
    }
    let deadline = Instant::now() + WAIT;
    assert_eq!(
        session.write_next(&mut pipe.until(deadline), NOW).unwrap(),
        NativeWrite::StreamOffered(stream)
    );
    mapping.send_to(&process, &mut pipe, key, deadline).unwrap();

    if mode == "--mapping-cross-shutdown" {
        assert!(matches!(
            next(&mut pipe, &mut session),
            Some(NativeDelivery::PeerShutdown { .. })
        ));
        assert_eq!(
            next(&mut pipe, &mut session),
            Some(NativeDelivery::Stream(NativeStreamDelivery::Opened {
                stream_id: stream,
                accepted: false
            }))
        );
        assert_eq!(
            session.write_next(&mut pipe.until(Instant::now() + WAIT), NOW).unwrap(),
            NativeWrite::Sent
        );
        let report = session.take_retirement().unwrap();
        assert_eq!(report.reason, NativeRetirementReason::GracefulShutdown);
        assert!(report.unresolved_streams.is_empty());
        assert!(process.wait_tree(WAIT).unwrap());
        assert_eq!(process.snapshot().unwrap().root, RootProcessState::Exited(0));
        return;
    }
    if mode == "--mapping-wrong-key" {
        assert_eq!(next(&mut pipe, &mut session), None);
        assert_retired(&process, &mut session, &offer, 14);
        return;
    }
    assert_eq!(
        next(&mut pipe, &mut session),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Opened {
            stream_id: stream,
            accepted: true
        }))
    );
    let read = |pipe: &mut ControlPipe, session: &mut NativeSession, byte: u8, slot: u8, sequence: u64| {
        let Some(NativeDelivery::Stream(NativeStreamDelivery::Ready {
            stream_id,
            frame,
            discard: false,
        })) = next(pipe, session)
        else {
            panic!("missing mapped frame");
        };
        assert_eq!(stream_id, stream);
        assert_eq!(
            (frame.slot, frame.sequence.get(), frame.bytes),
            (slot, sequence, SLOT_BYTES)
        );
        let mut contents = vec![0; frame.bytes as usize];
        mapping.read_at(slot_offset(&offer, frame), &mut contents).unwrap();
        assert_eq!(contents, vec![byte; frame.bytes as usize]);
        frame
    };
    let first = read(&mut pipe, &mut session, 41, 0, 1);
    let second = read(&mut pipe, &mut session, 69, 1, 2);
    if mode == "--mapping-crash" {
        assert_eq!(next(&mut pipe, &mut session), None);
        assert_retired(&process, &mut session, &offer, 13);
        return;
    }

    session.release_stream_frame(stream, first).unwrap();
    flush(&mut session, &mut pipe.until(Instant::now() + WAIT));
    let third = read(&mut pipe, &mut session, 99, 0, 3);
    assert_eq!(second.slot, 1);
    for frame in [second, third] {
        session.release_stream_frame(stream, frame).unwrap();
    }
    session.close_stream(stream).unwrap();
    flush(&mut session, &mut pipe.until(Instant::now() + WAIT));
    assert_eq!(
        next(&mut pipe, &mut session),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Closed {
            stream_id: stream
        }))
    );
    assert!(session.stream_reservations().is_empty());
    drop(mapping);
    session.begin_shutdown(NOW).unwrap();
    flush(&mut session, &mut pipe.until(Instant::now() + WAIT));
    assert_eq!(next(&mut pipe, &mut session), None);
    let retirement = session.take_retirement().unwrap();
    assert_eq!(retirement.reason, NativeRetirementReason::GracefulShutdown);
    assert!(retirement.unresolved_streams.is_empty());
    assert!(process.wait_tree(WAIT).unwrap());
    assert_eq!(process.snapshot().unwrap().root, RootProcessState::Exited(0));
}

fn assert_retired(
    process: &golden_io::owned_process::OwnedProcess,
    session: &mut NativeSession,
    offer: &NativeStreamOffer,
    code: u32,
) {
    let retirement = session.take_retirement().unwrap();
    assert_eq!(retirement.reason, NativeRetirementReason::Disconnected);
    let reservation = &retirement.unresolved_streams[0];
    assert_eq!(reservation.mapping_key, offer.mapping_key);
    assert_eq!(reservation.capacity_bytes, length(offer).get());
    assert!(process.wait_tree(WAIT).unwrap());
    assert_eq!(process.snapshot().unwrap().root, RootProcessState::Exited(code));
}

fn helper(mut pipe: std::fs::File, mode: &str) {
    let codec = NativeFraming::default();
    let hello = NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: vec![feature()],
        routes: vec![],
        max_frame_bytes: 4096,
        receive_credit: window(),
    };
    codec
        .write_helper(&mut pipe, &NativeHelperFrame::Hello { offer: hello.clone() })
        .unwrap();
    let response = codec.read_host(&mut pipe).unwrap().unwrap();
    let accepted = hello.verify_accept(response, NOW).unwrap();
    let mut session = NativeSession::new(NativePeer::Helper, accepted, vec![]).unwrap();
    let crossing = mode == "--mapping-cross-shutdown";
    if crossing {
        session.begin_shutdown(NOW).unwrap();
        assert_eq!(session.write_next(&mut pipe, NOW).unwrap(), NativeWrite::Sent);
    }
    let Some(NativeDelivery::Stream(NativeStreamDelivery::Offer {
        stream_id,
        offer,
        discard,
    })) = session.read_next(&mut pipe, || NOW).unwrap()
    else {
        panic!("missing offer immediately before the mapping record");
    };
    assert_eq!(discard, crossing);
    let key = NonZeroU64::new(offer.mapping_key.get()).unwrap();
    // SAFETY: the inherited private endpoint is exclusively owned by this fixture following its offer.
    let mapping = unsafe { SharedMappingWriter::receive(&mut pipe, key, length(&offer)) };
    if mode == "--mapping-wrong-key" {
        assert!(matches!(mapping, Err(error) if error.kind() == io::ErrorKind::InvalidData));
        std::process::exit(14);
    }
    let mut mapping = mapping.unwrap();
    if discard {
        drop(mapping);
        session.respond_to_stream(stream_id, false).unwrap();
        assert_eq!(session.write_next(&mut pipe, NOW).unwrap(), NativeWrite::Sent);
        assert_eq!(session.read_next(&mut pipe, || NOW).unwrap(), None);
        assert_eq!(
            session.take_retirement().unwrap().reason,
            NativeRetirementReason::GracefulShutdown
        );
        return;
    }
    assert_eq!(
        mapping
            .write_at(length(&offer).get() as usize, &[0])
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    session.respond_to_stream(stream_id, true).unwrap();
    flush(&mut session, &mut pipe);
    publish(&mut session, &offer, &mut mapping, stream_id, 41);
    publish(&mut session, &offer, &mut mapping, stream_id, 69);
    flush(&mut session, &mut pipe);
    if mode == "--mapping-crash" {
        std::process::exit(13);
    }
    assert!(matches!(
        session.publish_stream_frame(stream_id, 1, |_| panic!("slot still owned by host")),
        Err(golden_extensions::native_helper::NativeSessionError::Busy)
    ));
    assert!(session.read_next(&mut pipe, || NOW).unwrap().is_none());
    let third = publish(&mut session, &offer, &mut mapping, stream_id, 99);
    assert_eq!(third.slot, 0);
    flush(&mut session, &mut pipe);
    loop {
        if let Some(delivery) = session.read_next(&mut pipe, || NOW).unwrap() {
            assert_eq!(
                delivery,
                NativeDelivery::Stream(NativeStreamDelivery::Close { stream_id })
            );
        } else {
            assert!(!session.is_retired(), "host left without confirming retirement");
        }
        if session.stream_can_detach(stream_id) {
            break;
        }
    }
    drop(mapping);
    session.acknowledge_stream_close(stream_id).unwrap();
    flush(&mut session, &mut pipe);
    assert!(matches!(
        session.read_next(&mut pipe, || NOW).unwrap(),
        Some(NativeDelivery::PeerShutdown { .. })
    ));
    assert_eq!(session.write_next(&mut pipe, NOW).unwrap(), NativeWrite::Sent);
    assert!(session.is_retired());
}

fn publish(
    session: &mut NativeSession,
    offer: &NativeStreamOffer,
    mapping: &mut SharedMappingWriter,
    stream: WireCounter,
    byte: u8,
) -> NativeStreamFrame {
    session
        .publish_stream_frame(stream, SLOT_BYTES, |frame| {
            mapping.write_at(slot_offset(offer, frame), &vec![byte; SLOT_BYTES as usize])
        })
        .unwrap()
        .unwrap()
}
