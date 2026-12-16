#![cfg(windows)]

use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use golden_extensions::{
    ContentDigest, Field, Schema, SchemaDocument, WireCounter,
    native_helper::{
        NATIVE_PROTOCOL, NativeCompletion, NativeCredit, NativeDelivery, NativeDirection, NativeFraming, NativeHello,
        NativeHelperFrame, NativeHostHandshake, NativeHostPolicy, NativeIdentity, NativeOutcome, NativePeer,
        NativeRetirementReason, NativeRoute, NativeRouteKey, NativeRouteKind, NativeRouteSchemas, NativeSession,
        NativeWrite, native_schema_digest,
    },
};
use golden_io::owned_process::{
    CONTROL_HANDLE_ARGUMENT, ControlPipe, OwnedProcess, ProcessSpec, RootProcessState, SuspendedProcess,
    take_inherited_control,
};
use serde_json::json;
use windows::{
    Win32::{
        Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_TIMEOUT},
        System::Threading::{CREATE_NO_WINDOW, CreateEventW, SetEvent, WaitForSingleObject},
    },
    core::PCWSTR,
};

const WAIT: Duration = Duration::from_secs(5);
const NOW: Duration = Duration::ZERO;
const WINDOW: NativeCredit = NativeCredit { frames: 4, bytes: 4096 };

fn schemas() -> NativeRouteSchemas {
    let document = |fields| SchemaDocument {
        root: Schema::Record { fields },
        definitions: vec![],
    };
    NativeRouteSchemas {
        key: NativeRouteKey {
            contract: "studio.fixture.ping@1".parse().unwrap(),
            member: "check".parse().unwrap(),
            kind: NativeRouteKind::Service,
            direction: NativeDirection::HostToHelper,
        },
        input: document(vec![]),
        output: Some(document(vec![Field {
            name: "value".into(),
            required: true,
            schema: Schema::String { max_bytes: 64 },
        }])),
    }
}

fn route() -> NativeRoute {
    let schemas = schemas();
    NativeRoute {
        key: schemas.key,
        schema_digest: native_schema_digest(&schemas.input, schemas.output.as_ref()).unwrap(),
    }
}

fn identity() -> NativeIdentity {
    NativeIdentity {
        package: "studio.fixture".parse().unwrap(),
        archive_digest: ContentDigest::hash(b"owned transport fixture"),
        variant: "windows-test".parse().unwrap(),
        generation: WireCounter::new(1),
    }
}

fn launch(mode: &str, sentinel: Option<&OwnedHandle>) -> (SuspendedProcess, ControlPipe) {
    let mut spec = ProcessSpec::new(std::env::current_exe().unwrap());
    spec.arguments = [
        "--exact",
        "owned_protocol_child",
        "--ignored",
        "--nocapture",
        "--",
        mode,
    ]
    .map(OsString::from)
    .into();
    let sentinel = sentinel.map_or(0, |event| event.as_raw_handle() as usize);
    spec.arguments.push(OsString::from(sentinel.to_string()));
    SuspendedProcess::create_with_control(&spec).unwrap()
}

fn handshake(pipe: &mut ControlPipe) -> NativeSession {
    let clock = Instant::now();
    let expires = clock + WAIT;
    let codec = NativeFraming::default();
    assert!(pipe.wait_readable(expires).unwrap());
    // An expired reader preserves the peeked prefix byte for the actual handshake.
    let error = pipe.until(Instant::now()).read(&mut [0]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    let offer = codec.read_helper(&mut pipe.until(expires)).unwrap().unwrap();
    let policy = NativeHostPolicy {
        features: Default::default(),
        routes: vec![route()],
        max_frame_bytes: 8192,
        to_host_credit: WINDOW,
        to_helper_credit: WINDOW,
    };
    let accepted = NativeHostHandshake::new(identity(), policy)
        .unwrap()
        .admit(offer, clock.elapsed())
        .unwrap();
    codec
        .write_host(
            &mut pipe.until(expires),
            &golden_extensions::native_helper::NativeHostFrame::Accept {
                session: accepted.clone(),
            },
        )
        .unwrap();
    NativeSession::new(NativePeer::Host, accepted, vec![schemas()]).unwrap()
}

fn finish(pipe: &mut ControlPipe, session: &mut NativeSession) {
    session.begin_shutdown(NOW).unwrap();
    let deadline = Instant::now() + WAIT;
    assert_eq!(
        session.write_next(&mut pipe.until(deadline), NOW).unwrap(),
        NativeWrite::Sent
    );
    assert_eq!(session.read_next(&mut pipe.until(deadline), || NOW).unwrap(), None);
    assert_eq!(
        session.take_retirement().unwrap().reason,
        NativeRetirementReason::GracefulShutdown
    );
}

#[test]
fn owned_transport_uses_one_inherited_endpoint_and_runs_the_real_control_protocol() {
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        bInheritHandle: true.into(),
        ..Default::default()
    };
    let event = unsafe {
        OwnedHandle::from_raw_handle(CreateEventW(Some(&attributes), true, false, PCWSTR::null()).unwrap().0)
    };
    let (suspended, mut pipe) = launch("graceful", Some(&event));
    // A timed-out read before resume must leave the pipe usable for the real hello.
    assert!(!pipe.wait_readable(Instant::now() + Duration::from_millis(25)).unwrap());
    let owned = suspended.resume().unwrap();
    let mut session = handshake(&mut pipe);
    let request = session.send_request(&schemas().key, json!({}), 2000, 512, NOW).unwrap();
    let deadline = Instant::now() + WAIT;
    assert_eq!(
        session.write_next(&mut pipe.until(deadline), NOW).unwrap(),
        NativeWrite::Sent
    );
    assert_eq!(
        session.read_next(&mut pipe.until(deadline), || NOW).unwrap(),
        Some(NativeDelivery::Completion {
            id: request,
            outcome: NativeCompletion::Response(NativeOutcome::Ok {
                output: json!({"value":"inherited endpoint"})
            })
        })
    );
    finish(&mut pipe, &mut session);
    assert!(owned.wait_tree(WAIT).unwrap());
    assert_eq!(owned.snapshot().unwrap().root, RootProcessState::Exited(0));
    // The test child tried to signal this unrelated inheritable parent event.
    assert_eq!(
        unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), 0) },
        WAIT_TIMEOUT
    );
}

#[test]
fn wire_shutdown_does_not_replace_owned_tree_retirement() {
    let (suspended, mut pipe) = launch("keep-tree", None);
    let owned = suspended.resume().unwrap();
    let mut session = handshake(&mut pipe);
    finish(&mut pipe, &mut session);
    assert!(owned.snapshot().unwrap().active_processes >= 2);
    assert!(!owned.wait_tree(Duration::ZERO).unwrap());
    terminate(&owned);
    assert!(pipe.wait_readable(Instant::now() + WAIT).unwrap());
    assert!(
        NativeFraming::default()
            .read_helper(&mut pipe.until(Instant::now() + WAIT))
            .unwrap()
            .is_none()
    );
}

#[test]
fn truncated_wire_closes_on_child_exit_and_still_requires_retirement_proof() {
    let (suspended, mut pipe) = launch("truncated", None);
    let owned = suspended.resume().unwrap();
    let error = NativeFraming::default()
        .read_helper(&mut pipe.until(Instant::now() + WAIT))
        .unwrap_err();
    assert!(matches!(
        error,
        golden_extensions::native_helper::NativeFrameError::Io(error)
            if error.kind() == io::ErrorKind::UnexpectedEof
    ));
    assert!(owned.wait_tree(WAIT).unwrap());
    assert!(owned.snapshot().unwrap().tree_exited());
}

#[test]
fn blocked_write_expires_while_the_process_is_suspended() {
    let (suspended, mut pipe) = launch("graceful", None);
    let deadline = Instant::now() + Duration::from_millis(50);
    let error = pipe.until(deadline).write_all(&vec![0; 2 * 1024 * 1024]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    suspended.terminate(74).unwrap();
    assert!(suspended.wait_tree(WAIT).unwrap());
    assert_eq!(suspended.snapshot().unwrap().root, RootProcessState::Exited(74));
}

fn terminate(owned: &OwnedProcess) {
    owned.terminate(73).unwrap();
    assert!(owned.wait_tree(WAIT).unwrap());
    let snapshot = owned.snapshot().unwrap();
    assert!(snapshot.tree_exited(), "{snapshot:?}");
    assert_eq!(snapshot.root, RootProcessState::Exited(73));
}

#[test]
#[ignore = "fixture entry point for the Windows owned-process transport tests"]
fn owned_protocol_child() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let Some(argument) = args
        .last()
        .filter(|arg| arg.to_string_lossy().starts_with(CONTROL_HANDLE_ARGUMENT))
    else {
        return;
    };
    let mode = args[args.len() - 3].to_str().unwrap();
    let sentinel = args[args.len() - 2].to_str().unwrap().parse::<usize>().unwrap();
    // SAFETY: this fixture takes the endpoint from its actual Golden-owned launch once.
    let mut pipe = unsafe { take_inherited_control(argument).unwrap() };
    let mut flags = 0;
    unsafe { GetHandleInformation(HANDLE(pipe.as_raw_handle()), &mut flags).unwrap() };
    assert_eq!(flags & HANDLE_FLAG_INHERIT.0, 0);
    if sentinel != 0 {
        let _ = unsafe { SetEvent(HANDLE(sentinel as _)) };
    }
    if mode == "truncated" {
        pipe.write_all(&[8, 0, 0, 0, b'{']).unwrap();
        return;
    }
    let mut descendant = if mode == "keep-tree" {
        Some(
            Command::new(PathBuf::from(&args[0]))
                .args(["--exact", "owned_protocol_leaf", "--ignored"])
                .creation_flags(CREATE_NO_WINDOW.0)
                .spawn()
                .unwrap(),
        )
    } else {
        None
    };
    let hello = NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: vec![],
        routes: vec![route()],
        max_frame_bytes: 8192,
        receive_credit: WINDOW,
    };
    let codec = NativeFraming::default();
    codec
        .write_helper(&mut pipe, &NativeHelperFrame::Hello { offer: hello.clone() })
        .unwrap();
    let frame = codec.read_host(&mut pipe).unwrap().unwrap();
    let accepted = hello.verify_accept(frame, NOW).unwrap();
    let mut session = NativeSession::new(NativePeer::Helper, accepted, vec![schemas()]).unwrap();
    if mode == "graceful" {
        let Some(NativeDelivery::Request { id, .. }) = session.read_next(&mut pipe, || NOW).unwrap() else {
            panic!("expected fixture request");
        };
        session
            .complete_request(
                id,
                NativeOutcome::Ok {
                    output: json!({"value":"inherited endpoint"}),
                },
                NOW,
            )
            .unwrap();
        assert_eq!(session.write_next(&mut pipe, NOW).unwrap(), NativeWrite::Sent);
    }
    assert!(matches!(
        session.read_next(&mut pipe, || NOW).unwrap(),
        Some(NativeDelivery::PeerShutdown { .. })
    ));
    assert_eq!(session.write_next(&mut pipe, NOW).unwrap(), NativeWrite::Sent);
    drop(pipe);
    if let Some(descendant) = &mut descendant {
        let _ = descendant.wait();
    }
}

#[test]
#[ignore = "finite descendant used to verify Windows job retirement"]
fn owned_protocol_leaf() {
    std::thread::sleep(Duration::from_secs(8));
}
