use std::{io, time::Duration};

use golden_extensions::{
    ContentDigest, Field, Schema, SchemaDocument, WireCounter,
    native_helper::{
        NATIVE_PROTOCOL, NativeCompletion, NativeCredit, NativeDelivery, NativeDirection, NativeFraming, NativeHello,
        NativeHelperFrame, NativeHostFrame, NativeHostHandshake, NativeHostPolicy, NativeIdentity, NativeMessage,
        NativeOutcome, NativePeer, NativeRetirementReason, NativeRoute, NativeRouteKey, NativeRouteKind,
        NativeRouteSchemas, NativeSession, NativeSessionError, NativeWrite, native_schema_digest,
    },
};
use serde_json::{Value, json};

const REPLY: u32 = 512;
const NOW: Duration = Duration::ZERO;

struct Endpoints {
    host: NativeSession,
    helper: NativeSession,
    command: NativeRouteKey,
    reverse: NativeRouteKey,
    event: NativeRouteKey,
}

fn endpoints(frames: u16, bytes: u32) -> Endpoints {
    let route = |member, kind, direction| NativeRouteKey {
        contract: "studio.control.status@1".parse().unwrap(),
        member,
        kind,
        direction,
    };
    let command = route(
        "read".parse().unwrap(),
        NativeRouteKind::Service,
        NativeDirection::HostToHelper,
    );
    let reverse = route(
        "lookup".parse().unwrap(),
        NativeRouteKind::Service,
        NativeDirection::HelperToHost,
    );
    let event = route(
        "changed".parse().unwrap(),
        NativeRouteKind::Event,
        NativeDirection::HelperToHost,
    );
    let record = |fields| SchemaDocument {
        root: Schema::Record { fields },
        definitions: vec![],
    };
    let text = || {
        record(vec![Field {
            name: "value".into(),
            schema: Schema::String { max_bytes: 4096 },
            required: true,
        }])
    };
    let schemas = || {
        vec![
            NativeRouteSchemas {
                key: command.clone(),
                input: record(vec![]),
                output: Some(text()),
            },
            NativeRouteSchemas {
                key: reverse.clone(),
                input: record(vec![]),
                output: Some(text()),
            },
            NativeRouteSchemas {
                key: event.clone(),
                input: text(),
                output: None,
            },
        ]
    };
    let routes: Vec<_> = schemas()
        .into_iter()
        .map(|route| NativeRoute {
            key: route.key,
            schema_digest: native_schema_digest(&route.input, route.output.as_ref()).unwrap(),
        })
        .collect();
    let window = NativeCredit { frames, bytes };
    let hello = NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: vec![],
        routes: routes.clone(),
        max_frame_bytes: 8192,
        receive_credit: window,
    };
    let policy = NativeHostPolicy {
        features: Default::default(),
        routes,
        max_frame_bytes: 8192,
        to_host_credit: window,
        to_helper_credit: window,
    };
    let identity = NativeIdentity {
        package: "studio.control".parse().unwrap(),
        archive_digest: ContentDigest::hash(b"control-session-fixture"),
        variant: "windows-x64".parse().unwrap(),
        generation: WireCounter::new(1),
    };
    let accepted = NativeHostHandshake::new(identity, policy)
        .unwrap()
        .admit(NativeHelperFrame::Hello { offer: hello.clone() }, NOW)
        .unwrap();
    let verified = hello
        .verify_accept(
            NativeHostFrame::Accept {
                session: accepted.clone(),
            },
            NOW,
        )
        .unwrap();
    Endpoints {
        host: NativeSession::new(NativePeer::Host, accepted, schemas()).unwrap(),
        helper: NativeSession::new(NativePeer::Helper, verified, schemas()).unwrap(),
        command,
        reverse,
        event,
    }
}

fn deliver(
    from: &mut NativeSession,
    to: &mut NativeSession,
    now: Duration,
) -> Result<Option<NativeDelivery>, NativeSessionError> {
    let mut pipe = Vec::new();
    assert_eq!(from.write_next(&mut pipe, now).unwrap(), NativeWrite::Sent);
    to.read_next(&mut pipe.as_slice(), || now)
}

fn answer(value: &str) -> NativeOutcome {
    NativeOutcome::Ok {
        output: json!({"value":value}),
    }
}

fn call(session: &mut NativeSession, route: &NativeRouteKey, now: Duration) -> WireCounter {
    session.send_request(route, json!({}), 1000, REPLY, now).unwrap()
}

fn completion(id: WireCounter, outcome: NativeCompletion) -> Option<NativeDelivery> {
    Some(NativeDelivery::Completion { id, outcome })
}

#[test]
fn each_side_reserves_request_and_reply_credit_until_terminal_frames_cross() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        reverse,
        event,
    } = endpoints(1, 1500);
    let request = call(&mut host, &command, NOW);
    let reverse_request = call(&mut helper, &reverse, NOW);
    assert!(matches!(
        host.send_request(&command, json!({}), 1000, REPLY, NOW),
        Err(NativeSessionError::Busy)
    ));
    assert!(matches!(
        helper.send_event(&event, json!({"value":"full"})),
        Err(NativeSessionError::Busy)
    ));
    assert!(host.outstanding().0.bytes > REPLY);
    let host_charge = host.outstanding().0;
    assert!(matches!(
        deliver(&mut host, &mut helper, NOW).unwrap(),
        Some(NativeDelivery::Request { id, .. }) if id == request
    ));
    assert_eq!(helper.outstanding().1, host_charge);
    assert!(matches!(
        deliver(&mut helper, &mut host, NOW).unwrap(),
        Some(NativeDelivery::Request { id, .. }) if id == reverse_request
    ));
    helper.complete_request(request, answer("device"), NOW).unwrap();
    assert_eq!(helper.outstanding().1, host_charge);
    assert_eq!(
        deliver(&mut helper, &mut host, NOW).unwrap(),
        completion(request, NativeCompletion::Response(answer("device")))
    );
    assert_eq!(host.outstanding().0.frames, 0);
    host.complete_request(reverse_request, answer("host"), NOW).unwrap();
    assert_eq!(
        deliver(&mut host, &mut helper, NOW).unwrap(),
        completion(reverse_request, NativeCompletion::Response(answer("host")))
    );
    assert_eq!(helper.outstanding().0.frames, 0);
    assert_eq!(host.outstanding().1.frames, 0);
}

#[test]
fn cancellation_completes_once_and_keeps_credit_through_a_racing_reply() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        ..
    } = endpoints(1, 1500);
    let first = call(&mut host, &command, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    let held = host.outstanding().0;
    assert_eq!(
        host.cancel_request(first).unwrap(),
        completion(first, NativeCompletion::Cancelled)
    );
    assert_eq!(host.cancel_request(first).unwrap(), None);
    assert_eq!(host.outstanding().0, held);
    assert_eq!(
        deliver(&mut host, &mut helper, NOW).unwrap(),
        Some(NativeDelivery::CancelRequest { id: first })
    );
    assert_eq!(helper.outstanding().1, held);
    helper.complete_request(first, answer("cancelled work"), NOW).unwrap();
    assert_eq!(deliver(&mut helper, &mut host, NOW).unwrap(), None);
    assert_eq!(host.outstanding().0.frames, 0);

    let second = call(&mut host, &command, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    helper.complete_request(second, answer("racing success"), NOW).unwrap();
    assert_eq!(
        host.cancel_request(second).unwrap(),
        completion(second, NativeCompletion::Cancelled)
    );
    assert_eq!(deliver(&mut helper, &mut host, NOW).unwrap(), None);
    assert_eq!(host.write_next(&mut Vec::new(), NOW).unwrap(), NativeWrite::Idle);
    assert_eq!(host.outstanding().0.frames, 0);
}

#[test]
fn deadline_drops_unsent_work_and_a_delayed_reply_never_publishes_success() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        ..
    } = endpoints(1, 1500);
    let request = host.send_request(&command, json!({}), 500, REPLY, NOW).unwrap();
    let stalled = Duration::from_secs(1);
    let mut wire = Vec::new();
    assert_eq!(
        host.write_next(&mut wire, Duration::from_millis(500)).unwrap(),
        NativeWrite::Expired(request)
    );
    assert!(wire.is_empty());
    assert_eq!(host.outstanding().0.frames, 0);

    let request = call(&mut host, &command, NOW);
    let sent = Duration::from_millis(975);
    assert!(matches!(
        deliver(&mut host, &mut helper, sent).unwrap(),
        Some(NativeDelivery::Request { deadline, .. }) if deadline == stalled
    ));
    assert_eq!(host.outstanding().0, helper.outstanding().1);
    helper.complete_request(request, answer("finished"), sent).unwrap();
    let mut response = Vec::new();
    assert_eq!(helper.write_next(&mut response, sent).unwrap(), NativeWrite::Sent);
    assert_eq!(
        host.read_next(&mut response.as_slice(), || stalled).unwrap(),
        completion(request, NativeCompletion::Deadline)
    );
    assert!(host.expire(stalled).unwrap().is_empty());
    assert_eq!(host.outstanding().0.frames, 0);
}

#[test]
fn timeout_cancels_inflight_work_even_when_all_credit_is_in_use() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        ..
    } = endpoints(1, 1500);
    let request = host.send_request(&command, json!({}), 500, REPLY, NOW).unwrap();
    deliver(&mut host, &mut helper, NOW).unwrap();
    let deadline = Duration::from_millis(500);
    let held = host.outstanding().0;
    assert_eq!(host.next_deadline(), Some(deadline));
    assert_eq!(
        host.expire(deadline).unwrap(),
        vec![completion(request, NativeCompletion::Deadline).unwrap()]
    );
    assert!(host.expire(deadline).unwrap().is_empty());
    assert_eq!(host.next_deadline(), Some(Duration::from_secs(1)));
    assert_eq!(host.outstanding().0, held);
    assert_eq!(
        deliver(&mut host, &mut helper, deadline).unwrap(),
        Some(NativeDelivery::CancelRequest { id: request })
    );
    assert!(helper.expire(deadline).unwrap().is_empty());
    helper.complete_request(request, answer("discard"), deadline).unwrap();
    assert_eq!(deliver(&mut helper, &mut host, deadline).unwrap(), None);
    assert_eq!(host.outstanding().0.frames, 0);
}

#[test]
fn event_credit_returns_only_after_completed_prefix_and_successful_write() {
    let Endpoints {
        mut host,
        mut helper,
        event,
        ..
    } = endpoints(2, 2000);
    for value in ["first", "second"] {
        helper.send_event(&event, json!({"value":value})).unwrap();
    }
    let mut receive_event = || {
        let Some(NativeDelivery::Event { receipt, .. }) = deliver(&mut helper, &mut host, NOW).unwrap() else {
            panic!("expected event");
        };
        receipt
    };
    let first = receive_event();
    let second = receive_event();
    let held = host.outstanding().1;
    assert_eq!(held, helper.outstanding().0);
    host.complete_event(second).unwrap();
    assert_eq!(host.write_next(&mut Vec::new(), NOW).unwrap(), NativeWrite::Idle);
    host.complete_event(first).unwrap();
    assert_eq!(host.outstanding().1, held);
    assert_eq!(deliver(&mut host, &mut helper, NOW).unwrap(), None);
    assert_eq!(host.outstanding().1.frames, 0);
    assert_eq!(helper.outstanding().0.frames, 0);

    helper.send_event(&event, json!({"value":"still queued"})).unwrap();
    let bogus = NativeHostFrame::Message {
        message: NativeMessage::Credit {
            returned: NativeCredit { frames: 1, bytes: 1 },
        },
    };
    let mut forged = Vec::new();
    NativeFraming::default().write_host(&mut forged, &bogus).unwrap();
    assert!(matches!(
        helper.read_next(&mut forged.as_slice(), || NOW),
        Err(NativeSessionError::InvalidCredit)
    ));
    assert_eq!(
        helper.take_retirement().unwrap().reason,
        NativeRetirementReason::Protocol
    );
}

#[test]
fn enforces_byte_credit_route_schema_and_reply_size() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        ..
    } = endpoints(8, 700);
    assert!(matches!(
        host.send_request(&command, json!({"extra":true}), 1000, 128, NOW),
        Err(NativeSessionError::Payload(_))
    ));
    assert!(matches!(
        host.send_request(&command, json!({}), 1000, REPLY, NOW),
        Err(NativeSessionError::Busy)
    ));
    let request = host.send_request(&command, json!({}), 1000, 128, NOW).unwrap();
    deliver(&mut host, &mut helper, NOW).unwrap();
    assert!(matches!(
        helper.complete_request(request, NativeOutcome::Ok { output: Value::Null }, NOW),
        Err(NativeSessionError::Payload(_))
    ));
    assert!(matches!(
        helper.complete_request(request, answer(&"x".repeat(256)), NOW),
        Err(NativeSessionError::Budget)
    ));
    assert_eq!(helper.write_next(&mut Vec::new(), NOW).unwrap(), NativeWrite::Idle);
    helper.complete_request(request, answer("ok"), NOW).unwrap();
    assert_eq!(
        deliver(&mut helper, &mut host, NOW).unwrap(),
        completion(request, NativeCompletion::Response(answer("ok")))
    );
}

#[test]
fn a_peer_exceeding_receive_credit_retires_before_a_second_delivery() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        ..
    } = endpoints(1, 1500);
    let first = call(&mut host, &command, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    let mut bytes = Vec::new();
    NativeFraming::default()
        .write_host(
            &mut bytes,
            &NativeHostFrame::Message {
                message: NativeMessage::Request {
                    request_id: WireCounter::new(2),
                    route: command,
                    remaining_ms: 1000,
                    reply_bytes: REPLY,
                    input: json!({}),
                },
            },
        )
        .unwrap();
    assert!(matches!(
        helper.read_next(&mut bytes.as_slice(), || NOW),
        Err(NativeSessionError::Busy)
    ));
    let retirement = helper.take_retirement().unwrap();
    assert_eq!(retirement.reason, NativeRetirementReason::Protocol);
    assert_eq!(retirement.cancel_inbound, vec![first]);
    assert!(helper.take_retirement().is_none());
}

#[test]
fn receive_credit_counts_the_original_wire_bytes_and_rejects_duplicate_outcomes() {
    let Endpoints {
        mut helper, command, ..
    } = endpoints(1, 1500);
    let request = NativeHostFrame::Message {
        message: NativeMessage::Request {
            request_id: WireCounter::new(1),
            route: command,
            remaining_ms: 1000,
            reply_bytes: REPLY,
            input: json!({}),
        },
    };
    let mut body = serde_json::to_vec(&request).unwrap();
    assert!(body.len() + (REPLY as usize) < 1500);
    body.extend(std::iter::repeat_n(b' ', 1000));
    let mut padded = (body.len() as u32).to_le_bytes().to_vec();
    padded.extend(body);
    assert!(matches!(
        helper.read_next(&mut padded.as_slice(), || NOW),
        Err(NativeSessionError::Busy)
    ));
    assert!(helper.take_retirement().unwrap().cancel_inbound.is_empty());

    let Endpoints {
        mut host,
        mut helper,
        command,
        ..
    } = endpoints(1, 1500);
    let id = call(&mut host, &command, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    helper.complete_request(id, answer("once"), NOW).unwrap();
    let mut packet = Vec::new();
    helper.write_next(&mut packet, NOW).unwrap();
    assert_eq!(
        host.read_next(&mut packet.as_slice(), || NOW).unwrap(),
        completion(id, NativeCompletion::Response(answer("once")))
    );
    assert!(matches!(
        host.read_next(&mut packet.as_slice(), || NOW),
        Err(NativeSessionError::UnknownWork)
    ));
    let retired = host.take_retirement().unwrap();
    assert_eq!(retired.reason, NativeRetirementReason::Protocol);
    assert!(retired.unavailable.is_empty());
}

#[test]
fn truncated_wire_and_failed_writes_report_only_unsettled_outcomes() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        reverse,
        ..
    } = endpoints(2, 3000);
    let cancelled = call(&mut host, &command, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    host.cancel_request(cancelled).unwrap();
    let waiting = call(&mut host, &command, NOW);
    let inbound = call(&mut helper, &reverse, NOW);
    deliver(&mut helper, &mut host, NOW).unwrap();
    assert!(matches!(
        host.read_next(&mut &[7u8, 0, 0][..], || NOW),
        Err(NativeSessionError::Frame(_))
    ));
    let retirement = host.take_retirement().unwrap();
    assert_eq!(retirement.reason, NativeRetirementReason::Protocol);
    assert_eq!(retirement.unavailable, vec![waiting]);
    assert_eq!(retirement.cancel_inbound, vec![inbound]);
    assert_eq!(host.outstanding().0.frames, 2);
    host.disconnect();
    assert!(host.take_retirement().is_none());
    assert!(matches!(
        host.write_next(&mut Vec::new(), NOW),
        Err(NativeSessionError::Closed)
    ));

    struct Broken;
    impl io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let unsent = call(&mut helper, &reverse, NOW);
    assert!(matches!(
        helper.write_next(&mut Broken, NOW),
        Err(NativeSessionError::Frame(_))
    ));
    let broken = helper.take_retirement().unwrap();
    assert_eq!(broken.reason, NativeRetirementReason::Transport);
    assert_eq!(broken.unavailable, vec![inbound, unsent]);
}

#[test]
fn heartbeat_round_trip_uses_reserved_progress_with_both_work_windows_full() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        reverse,
        ..
    } = endpoints(1, 1500);
    let waiting = call(&mut host, &command, NOW);
    call(&mut helper, &reverse, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    deliver(&mut helper, &mut host, NOW).unwrap();
    helper
        .complete_request(waiting, answer("queued response"), NOW)
        .unwrap();

    let at = Duration::from_secs(1);
    let held = host.outstanding();
    assert_eq!((held.0.frames, held.1.frames), (1, 1));
    let mut probe = Vec::new();
    assert_eq!(host.write_next(&mut probe, at).unwrap(), NativeWrite::Sent);
    assert_eq!(
        NativeFraming::default().read_host(&mut probe.as_slice()).unwrap(),
        Some(NativeHostFrame::Message {
            message: NativeMessage::Heartbeat {
                sequence: WireCounter::new(1),
                reply: false
            }
        })
    );
    assert_eq!(helper.read_next(&mut probe.as_slice(), || at).unwrap(), None);
    let mut pong = Vec::new();
    assert_eq!(helper.write_next(&mut pong, at).unwrap(), NativeWrite::Sent);
    assert_eq!(
        NativeFraming::default().read_helper(&mut pong.as_slice()).unwrap(),
        Some(NativeHelperFrame::Message {
            message: NativeMessage::Heartbeat {
                sequence: WireCounter::new(1),
                reply: true
            }
        })
    );
    assert_eq!(host.read_next(&mut pong.as_slice(), || at).unwrap(), None);
    assert_eq!(host.outstanding(), held);
    assert!(host.take_retirement().is_none());
}

fn helper_control(message: NativeMessage) -> Vec<u8> {
    let mut packet = Vec::new();
    NativeFraming::default()
        .write_helper(&mut packet, &NativeHelperFrame::Message { message })
        .unwrap();
    packet
}

#[test]
fn heartbeat_replies_coalesce_and_cannot_fill_the_control_lane() {
    let Endpoints { mut host, .. } = endpoints(1, 1500);
    for sequence in 1..=3 {
        let packet = helper_control(NativeMessage::Heartbeat {
            sequence: WireCounter::new(sequence),
            reply: false,
        });
        host.read_next(&mut packet.as_slice(), || NOW).unwrap();
    }
    let mut reply = Vec::new();
    assert_eq!(host.write_next(&mut reply, NOW).unwrap(), NativeWrite::Sent);
    assert_eq!(
        NativeFraming::default().read_host(&mut reply.as_slice()).unwrap(),
        Some(NativeHostFrame::Message {
            message: NativeMessage::Heartbeat {
                sequence: WireCounter::new(3),
                reply: true
            }
        })
    );
    let early = Duration::from_millis(100);
    let repeated = helper_control(NativeMessage::Heartbeat {
        sequence: WireCounter::new(4),
        reply: false,
    });
    host.read_next(&mut repeated.as_slice(), || early).unwrap();
    assert_eq!(host.write_next(&mut Vec::new(), early).unwrap(), NativeWrite::Idle);
    reply.clear();
    assert_eq!(
        host.write_next(&mut reply, Duration::from_secs(1)).unwrap(),
        NativeWrite::Sent
    );
    assert_eq!(
        NativeFraming::default().read_host(&mut reply.as_slice()).unwrap(),
        Some(NativeHostFrame::Message {
            message: NativeMessage::Heartbeat {
                sequence: WireCounter::new(4),
                reply: true
            }
        })
    );
}

#[test]
fn three_missed_heartbeats_retire_once_and_an_old_reply_does_not_extend_health() {
    let Endpoints { mut host, .. } = endpoints(1, 1500);
    let mut packet = Vec::new();
    assert_eq!(host.next_deadline(), Some(Duration::from_secs(1)));
    assert_eq!(host.write_next(&mut packet, NOW).unwrap(), NativeWrite::Idle);
    for sequence in 1..=3 {
        packet.clear();
        let at = Duration::from_secs(sequence);
        assert_eq!(host.write_next(&mut packet, at).unwrap(), NativeWrite::Sent);
        assert_eq!(host.write_next(&mut Vec::new(), at).unwrap(), NativeWrite::Idle);
        assert_eq!(
            NativeFraming::default().read_host(&mut packet.as_slice()).unwrap(),
            Some(NativeHostFrame::Message {
                message: NativeMessage::Heartbeat {
                    sequence: WireCounter::new(sequence),
                    reply: false
                }
            })
        );
    }

    let older = helper_control(NativeMessage::Heartbeat {
        sequence: WireCounter::new(1),
        reply: true,
    });
    let before_cutoff = Duration::from_millis(3999);
    assert_eq!(host.read_next(&mut older.as_slice(), || before_cutoff).unwrap(), None);
    assert!(host.expire(before_cutoff).unwrap().is_empty());
    assert!(host.take_retirement().is_none());
    assert_eq!(host.next_deadline(), Some(Duration::from_secs(4)));
    assert!(host.expire(Duration::from_secs(4)).unwrap().is_empty());
    assert_eq!(
        host.take_retirement().unwrap().reason,
        NativeRetirementReason::HeartbeatTimeout
    );
    assert_eq!(host.next_deadline(), None);
    let current = helper_control(NativeMessage::Heartbeat {
        sequence: WireCounter::new(3),
        reply: true,
    });
    assert!(matches!(
        host.read_next(&mut current.as_slice(), || Duration::from_secs(4)),
        Err(NativeSessionError::Closed)
    ));
    host.disconnect();
    assert!(host.take_retirement().is_none());
}

#[test]
fn current_reply_extends_health_and_future_reply_is_a_protocol_fault() {
    let Endpoints { mut host, .. } = endpoints(1, 1500);
    host.write_next(&mut Vec::new(), Duration::from_secs(1)).unwrap();
    let reply = helper_control(NativeMessage::Heartbeat {
        sequence: WireCounter::new(1),
        reply: true,
    });
    host.read_next(&mut reply.as_slice(), || Duration::from_secs(1))
        .unwrap();
    assert!(host.expire(Duration::from_secs(4)).unwrap().is_empty());
    assert!(host.take_retirement().is_none());
    assert!(host.expire(Duration::from_secs(5)).unwrap().is_empty());
    assert_eq!(
        host.take_retirement().unwrap().reason,
        NativeRetirementReason::HeartbeatTimeout
    );

    let Endpoints { mut host, .. } = endpoints(1, 1500);
    let ahead = helper_control(NativeMessage::Heartbeat {
        sequence: WireCounter::new(2),
        reply: true,
    });
    assert!(matches!(
        host.read_next(&mut ahead.as_slice(), || NOW),
        Err(NativeSessionError::Protocol)
    ));
    assert_eq!(host.take_retirement().unwrap().reason, NativeRetirementReason::Protocol);
}

#[test]
fn shutdown_ack_waits_for_terminal_replies_and_event_credit() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        reverse,
        event,
    } = endpoints(2, 3000);
    let running = call(&mut host, &command, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    let queued_host = call(&mut host, &command, NOW);
    helper.send_event(&event, json!({"value":"in flight"})).unwrap();
    let Some(NativeDelivery::Event { receipt, .. }) = deliver(&mut helper, &mut host, NOW).unwrap() else {
        panic!("expected event before shutdown");
    };
    let queued_helper = call(&mut helper, &reverse, NOW);

    assert_eq!(
        host.begin_shutdown(NOW).unwrap(),
        vec![completion(queued_host, NativeCompletion::Cancelled).unwrap()]
    );
    assert!(matches!(
        host.send_request(&command, json!({}), 1000, REPLY, NOW),
        Err(NativeSessionError::Closing)
    ));
    assert_eq!(
        deliver(&mut host, &mut helper, NOW).unwrap(),
        Some(NativeDelivery::PeerShutdown {
            cancelled_outbound: vec![queued_helper]
        })
    );
    assert_eq!(helper.write_next(&mut Vec::new(), NOW).unwrap(), NativeWrite::Idle);
    helper.complete_request(running, answer("finished"), NOW).unwrap();
    assert_eq!(
        deliver(&mut helper, &mut host, NOW).unwrap(),
        completion(running, NativeCompletion::Response(answer("finished")))
    );
    assert_eq!(helper.write_next(&mut Vec::new(), NOW).unwrap(), NativeWrite::Idle);
    host.complete_event(receipt).unwrap();
    assert_eq!(deliver(&mut host, &mut helper, NOW).unwrap(), None);
    assert!(helper.take_retirement().is_none());
    assert_eq!(deliver(&mut helper, &mut host, NOW).unwrap(), None);
    for session in [&mut host, &mut helper] {
        let retired = session.take_retirement().unwrap();
        assert_eq!(retired.reason, NativeRetirementReason::GracefulShutdown);
        assert!(retired.unavailable.is_empty());
        assert!(retired.cancel_inbound.is_empty());
        assert_eq!(session.outstanding().0.frames, 0);
        assert_eq!(session.outstanding().1.frames, 0);
    }
}

#[test]
fn crossed_shutdowns_settle_work_already_on_the_wire_before_both_acknowledge() {
    let Endpoints {
        mut host,
        mut helper,
        reverse,
        ..
    } = endpoints(1, 1500);
    let crossing = call(&mut helper, &reverse, NOW);
    let mut crossing_packet = Vec::new();
    assert_eq!(helper.write_next(&mut crossing_packet, NOW).unwrap(), NativeWrite::Sent);
    host.begin_shutdown(NOW).unwrap();
    assert_eq!(host.read_next(&mut crossing_packet.as_slice(), || NOW).unwrap(), None);
    helper.begin_shutdown(NOW).unwrap();

    assert_eq!(
        deliver(&mut host, &mut helper, NOW).unwrap(),
        Some(NativeDelivery::PeerShutdown {
            cancelled_outbound: vec![]
        })
    );
    assert_eq!(
        deliver(&mut helper, &mut host, NOW).unwrap(),
        Some(NativeDelivery::PeerShutdown {
            cancelled_outbound: vec![]
        })
    );
    assert_eq!(
        deliver(&mut host, &mut helper, NOW).unwrap(),
        completion(crossing, NativeCompletion::Response(NativeOutcome::Cancelled {}))
    );
    assert_eq!(deliver(&mut host, &mut helper, NOW).unwrap(), None);
    assert!(host.take_retirement().is_none());
    assert!(helper.take_retirement().is_none());
    assert_eq!(deliver(&mut helper, &mut host, NOW).unwrap(), None);
    assert_eq!(
        helper.take_retirement().unwrap().reason,
        NativeRetirementReason::GracefulShutdown
    );
    assert_eq!(
        host.take_retirement().unwrap().reason,
        NativeRetirementReason::GracefulShutdown
    );
}

#[test]
fn grace_deadline_preserves_unretired_charges_and_acknowledgement_cannot_reopen() {
    let Endpoints {
        mut host,
        mut helper,
        command,
        reverse,
        ..
    } = endpoints(1, 1500);
    let outbound = host.send_request(&command, json!({}), 2000, REPLY, NOW).unwrap();
    let inbound = helper.send_request(&reverse, json!({}), 2000, REPLY, NOW).unwrap();
    deliver(&mut host, &mut helper, NOW).unwrap();
    deliver(&mut helper, &mut host, NOW).unwrap();
    let held = host.outstanding();
    host.begin_shutdown(NOW).unwrap();
    deliver(&mut host, &mut helper, NOW).unwrap();
    assert_eq!(
        host.write_next(&mut Vec::new(), Duration::from_millis(1999)).unwrap(),
        NativeWrite::Idle
    );
    assert!(host.take_retirement().is_none());
    let deadline = Duration::from_secs(2);
    assert!(host.expire(deadline).unwrap().is_empty());
    let report = host.take_retirement().unwrap();
    assert_eq!(report.reason, NativeRetirementReason::ShutdownTimeout);
    assert_eq!(report.unavailable, vec![outbound]);
    assert_eq!(report.cancel_inbound, vec![inbound]);
    assert_eq!(host.outstanding(), held);

    let ack = helper_control(NativeMessage::ShutdownAck {});
    assert!(matches!(
        host.read_next(&mut ack.as_slice(), || deadline),
        Err(NativeSessionError::Closed)
    ));
    assert!(host.take_retirement().is_none());
}

#[test]
fn unsolicited_or_premature_shutdown_ack_is_a_protocol_fault() {
    let ack = helper_control(NativeMessage::ShutdownAck {});
    let Endpoints { mut host, .. } = endpoints(1, 1500);
    assert!(matches!(
        host.read_next(&mut ack.as_slice(), || NOW),
        Err(NativeSessionError::Protocol)
    ));
    assert_eq!(host.take_retirement().unwrap().reason, NativeRetirementReason::Protocol);

    let Endpoints {
        mut host,
        mut helper,
        command,
        ..
    } = endpoints(1, 1500);
    let waiting = call(&mut host, &command, NOW);
    deliver(&mut host, &mut helper, NOW).unwrap();
    host.begin_shutdown(NOW).unwrap();
    deliver(&mut host, &mut helper, NOW).unwrap();
    assert!(matches!(
        host.read_next(&mut ack.as_slice(), || NOW),
        Err(NativeSessionError::Protocol)
    ));
    let report = host.take_retirement().unwrap();
    assert_eq!(report.reason, NativeRetirementReason::Protocol);
    assert_eq!(report.unavailable, vec![waiting]);
}
