use std::{
    io::{self, Cursor, Read},
    time::Duration,
};

use golden_extensions::native_helper::{
    MAX_NATIVE_FRAME_BYTES, NATIVE_HANDSHAKE_TIMEOUT, NATIVE_PROTOCOL, NativeCredit, NativeFeature, NativeFrameError,
    NativeFraming, NativeHandshakeError, NativeHello, NativeHelperFrame, NativeHostFrame, NativeHostHandshake,
    NativeHostPolicy, NativeIdentity, NativeMessage, native_schema_digest,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/native-control-v1.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn hello() -> NativeHello {
    let NativeHelperFrame::Hello { offer } = serde_json::from_value(fixture()["hello"].clone()).unwrap() else {
        panic!("fixture must open with hello");
    };
    offer
}

fn policy() -> NativeHostPolicy {
    NativeHostPolicy {
        features: vec![NativeFeature {
            id: "device-events".parse().unwrap(),
            required: true,
        }],
        routes: vec![hello().routes[0].clone()],
        max_frame_bytes: 8192,
        to_host_credit: NativeCredit { frames: 3, bytes: 2048 },
        to_helper_credit: NativeCredit { frames: 5, bytes: 8192 },
    }
}

fn identity() -> NativeIdentity {
    serde_json::from_value(fixture()["accept"]["session"]["identity"].clone()).unwrap()
}

fn host() -> NativeHostHandshake {
    NativeHostHandshake::new(identity(), policy()).unwrap()
}

struct NarrowReader<R>(R);
impl<R: Read> Read for NarrowReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let length = buf.len().min(3);
        self.0.read(&mut buf[..length])
    }
}

fn raw_frame(body: &[u8]) -> Vec<u8> {
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn host_and_helper_negotiate_over_fragmented_in_memory_frames() {
    let expected = fixture();
    let codec = NativeFraming::default();
    let helper_hello: NativeHelperFrame = serde_json::from_value(expected["hello"].clone()).unwrap();
    let mut outbound = Vec::new();
    codec.write_helper(&mut outbound, &helper_hello).unwrap();
    let mut helper_to_host = NarrowReader(Cursor::new(outbound));
    let message = codec.read_helper(&mut helper_to_host).unwrap().unwrap();
    let session = host().admit(message, Duration::from_secs(1)).unwrap();
    assert_eq!(session.identity, identity());
    assert_eq!(codec.read_helper(&mut helper_to_host).unwrap(), None);
    let accept = NativeHostFrame::Accept {
        session: session.clone(),
    };
    assert_eq!(serde_json::to_value(&accept).unwrap(), expected["accept"]);

    let mut outbound = Vec::new();
    codec.write_host(&mut outbound, &accept).unwrap();
    let negotiated = NativeFraming::new(session.max_frame_bytes).unwrap();
    let request = serde_json::from_value(expected["request"].clone()).unwrap();
    negotiated.write_host(&mut outbound, &request).unwrap();
    let mut host_to_helper = NarrowReader(Cursor::new(outbound));
    let accepted = codec.read_host(&mut host_to_helper).unwrap().unwrap();
    assert_eq!(
        hello().verify_accept(accepted, Duration::from_millis(1500)).unwrap(),
        session
    );
    assert_eq!(negotiated.read_host(&mut host_to_helper).unwrap(), Some(request));
    assert_eq!(negotiated.read_host(&mut host_to_helper).unwrap(), None);

    let response: NativeHelperFrame = serde_json::from_value(expected["response"].clone()).unwrap();
    let mut outbound = Vec::new();
    negotiated.write_helper(&mut outbound, &response).unwrap();
    assert_eq!(
        negotiated.read_helper(&mut outbound.as_slice()).unwrap(),
        Some(response)
    );
}

#[test]
fn golden_wire_fixture_measures_length_in_little_endian_bytes() {
    let expected = &fixture()["shutdownFrame"];
    let command = NativeHostFrame::Message {
        message: NativeMessage::Shutdown {},
    };
    let mut written = Vec::new();
    NativeFraming::default().write_host(&mut written, &command).unwrap();
    let prefix = written[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(prefix, expected["prefixHex"].as_str().unwrap());
    assert_eq!(&written[4..], expected["body"].as_str().unwrap().as_bytes());
}

#[test]
fn schema_digest_uses_the_canonical_pair() {
    use golden_extensions::{ContentDigest, Schema, SchemaDocument};

    let input = SchemaDocument {
        root: Schema::Boolean,
        definitions: Vec::new(),
    };
    let event = native_schema_digest(&input, None).unwrap();
    assert_eq!(
        event,
        ContentDigest::hash(br#"[{"definitions":[],"root":{"kind":"boolean"}},null]"#)
    );
    assert_ne!(event, native_schema_digest(&input, Some(&input)).unwrap());
}

#[test]
fn handshake_rejects_wrong_role_deadline_version_schemas_and_capabilities() {
    let challenge = |offer| {
        host()
            .admit(NativeHelperFrame::Hello { offer }, Duration::ZERO)
            .unwrap_err()
    };
    let mut offer = hello();
    offer.protocol.min_minor = NATIVE_PROTOCOL.max_minor + 1;
    offer.protocol.max_minor = offer.protocol.min_minor;
    assert_eq!(challenge(offer), NativeHandshakeError::Version);

    let mut offer = hello();
    offer.features[1].required = true;
    assert_eq!(
        challenge(offer),
        NativeHandshakeError::Feature("shared-stream".parse().unwrap())
    );

    let mut offer = hello();
    offer.features.remove(0);
    assert_eq!(
        challenge(offer),
        NativeHandshakeError::Feature("device-events".parse().unwrap())
    );

    let mut offer = hello();
    offer.features.push(NativeFeature {
        id: offer.features[0].id.clone(),
        required: false,
    });
    assert_eq!(challenge(offer), NativeHandshakeError::Declaration);

    let mut offer = hello();
    offer.routes[0].schema_digest = offer.routes[1].schema_digest;
    assert_eq!(challenge(offer), NativeHandshakeError::Route);

    let mut offer = hello();
    offer.routes.push(offer.routes[0].clone());
    assert_eq!(challenge(offer), NativeHandshakeError::Declaration);

    let mut offer = hello();
    offer.receive_credit.frames = 65;
    assert_eq!(challenge(offer), NativeHandshakeError::Limits);

    let mut overcommitted = policy();
    overcommitted.to_host_credit.frames = 64;
    assert!(matches!(
        NativeHostHandshake::new(identity(), overcommitted),
        Err(NativeHandshakeError::Limits)
    ));

    let mut offer = hello();
    offer.max_frame_bytes = 16;
    assert_eq!(challenge(offer), NativeHandshakeError::Limits);

    let frame = NativeHelperFrame::Hello { offer: hello() };
    assert_eq!(
        host().admit(frame, NATIVE_HANDSHAKE_TIMEOUT).unwrap_err(),
        NativeHandshakeError::Timeout
    );
    let frame = NativeHelperFrame::Message {
        message: NativeMessage::Shutdown {},
    };
    assert_eq!(
        host().admit(frame, Duration::ZERO).unwrap_err(),
        NativeHandshakeError::UnexpectedFrame
    );
}

#[test]
fn helper_rejects_host_acceptance_beyond_the_offer() {
    let NativeHostFrame::Accept { session } = serde_json::from_value(fixture()["accept"].clone()).unwrap() else {
        panic!("fixture needs host acceptance");
    };
    let verify = |session| {
        hello()
            .verify_accept(NativeHostFrame::Accept { session }, Duration::ZERO)
            .unwrap_err()
    };
    let mut inflated = session.clone();
    inflated.to_helper_credit.frames += 1;
    assert_eq!(verify(inflated), NativeHandshakeError::Limits);
    let mut undeclared = session.clone();
    undeclared.features = vec!["another-feature".parse().unwrap()];
    assert_eq!(verify(undeclared), NativeHandshakeError::Declaration);
    let mut missing_required = session.clone();
    missing_required.features.clear();
    assert_eq!(
        verify(missing_required),
        NativeHandshakeError::Feature("device-events".parse().unwrap())
    );
    let mut wrong_schema = session.clone();
    wrong_schema.routes[0].schema_digest = identity().archive_digest;
    assert_eq!(verify(wrong_schema), NativeHandshakeError::Route);
    assert_eq!(
        hello()
            .verify_accept(NativeHostFrame::Accept { session }, NATIVE_HANDSHAKE_TIMEOUT)
            .unwrap_err(),
        NativeHandshakeError::Timeout
    );
}

#[test]
fn invalid_length_is_rejected_before_body_read_and_truncation_is_an_error() {
    let codec = NativeFraming::default();
    for bad_size in [0u32, MAX_NATIVE_FRAME_BYTES + 1, u32::MAX] {
        let mut bytes = bad_size.to_le_bytes().to_vec();
        bytes.extend_from_slice(b"unused");
        let mut input = Cursor::new(bytes);
        assert!(matches!(
            codec.read_helper(&mut input),
            Err(NativeFrameError::Length { .. })
        ));
        assert_eq!(input.position(), 4);
    }
    for body in [&[0u8, 1][..], &[5, 0, 0, 0, b'{'][..]] {
        assert!(matches!(
            codec.read_helper(&mut &body[..]),
            Err(NativeFrameError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof
        ));
    }
}

#[test]
fn malformed_wire_values_and_peer_supplied_authority_are_rejected() {
    let codec = NativeFraming::default();
    let too_deep = format!("{}0{}", "[".repeat(16), "]".repeat(16));
    let mut impossible_hello = fixture()["hello"].clone();
    impossible_hello["offer"]["identity"] = fixture()["accept"]["session"]["identity"].clone();
    let forged = serde_json::to_vec(&impossible_hello).unwrap();
    for body in [
        &b"{\"kind\":\"hello\",\"kind\":\"message\"}"[..],
        &b"{\"kind\":\"message\",\"message\":{\"kind\":\"shutdown\",\"extra\":true}}"[..],
        &b"\"\xff\""[..],
        too_deep.as_bytes(),
        forged.as_slice(),
    ] {
        assert!(matches!(
            codec.read_helper(&mut raw_frame(body).as_slice()),
            Err(NativeFrameError::Json(_))
        ));
    }
}

#[test]
fn dense_helper_messages_follow_the_negotiated_frame_size() {
    let codec = NativeFraming::new(32768).unwrap();
    let mut reply = fixture()["response"].clone();
    reply["message"]["outcome"]["output"] = json!({"samples":vec![0;8192]});
    let message: NativeHelperFrame = serde_json::from_value(reply).unwrap();
    let mut bytes = vec![];
    codec.write_helper(&mut bytes, &message).unwrap();
    assert_eq!(codec.read_helper(&mut bytes.as_slice()).unwrap(), Some(message.clone()));
    let smaller = NativeFraming::new(8192).unwrap();
    assert!(smaller.read_helper(&mut bytes.as_slice()).is_err());
    let mut sink = vec![];
    assert!(smaller.write_helper(&mut sink, &message).is_err());
    assert!(sink.is_empty());
}

#[test]
fn oversized_outbound_frame_leaves_the_writer_untouched() {
    let codec = NativeFraming::new(128).unwrap();
    let frame = NativeHostFrame::Message {
        message: NativeMessage::Error {
            code: golden_extensions::DiagnosticCode::Rejected,
            message: "x".repeat(256),
        },
    };
    let mut output = Vec::new();
    assert!(matches!(
        codec.write_host(&mut output, &frame),
        Err(NativeFrameError::Length { limit: 128 })
    ));
    assert!(output.is_empty());

    let nested = (0..20).fold(json!(true), |value, _| json!([value]));
    let frame = NativeHelperFrame::Message {
        message: NativeMessage::StreamOpen {
            request_id: golden_extensions::WireCounter::new(1),
            transport: "streams".parse().unwrap(),
            descriptor: nested,
        },
    };
    assert!(matches!(
        codec.write_helper(&mut output, &frame),
        Err(NativeFrameError::Payload(_))
    ));
    assert!(output.is_empty());
}
