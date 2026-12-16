use std::{
    collections::BTreeSet,
    error::Error,
    fs::File,
    io::{self, Read},
    time::{Duration, Instant},
};

use golden_extensions::{
    ContentDigest, DiagnosticCode, ServiceDescriptor, WireCounter,
    native_helper::{
        NATIVE_PROTOCOL, NativeCredit, NativeDelivery, NativeDirection, NativeFraming, NativeHello, NativeHelperFrame,
        NativeOutcome, NativePeer, NativeRetirementReason, NativeRoute, NativeRouteKey, NativeRouteKind,
        NativeRouteSchemas, NativeSession, NativeSessionError, NativeWrite, native_schema_digest,
    },
};
use golden_io::owned_process::take_inherited_control;
use serde_json::{Value, json};

const PACKAGE: &str = "studio.payload-audit";
const CONTRACT: &str = "studio.payload-audit.checksum@1";
const MAX_FILE_BYTES: usize = 64 * 1024;
const REVISED: bool = cfg!(feature = "revised");

fn service() -> ServiceDescriptor {
    let field = |name, schema| json!({"name":name, "required":true, "schema":schema});
    let integer = |min, max| json!({"kind":"integer", "min":min, "max":max});
    let boolean = json!({"root":{"kind":"boolean"}});
    let reading = json!({"root":{"kind":"record", "fields":[
        field("bytes", integer(0, MAX_FILE_BYTES as i64)),
        field("sha256", json!({"kind":"string", "maxBytes":64})),
        field("pid", integer(1, i64::from(u32::MAX))),
        field("revision", integer(1, 2))
    ]}});
    let method = |id| {
        json!({
            "id":id, "scope":"inspect-payload", "input":boolean, "output":reading,
            "budget":{"maxInputBytes":16, "maxOutputBytes":256, "timeoutMs":2000}
        })
    };
    serde_json::from_value(json!({
        "owner":PACKAGE, "key":CONTRACT, "minor":0,
        "effect":"readOnly", "cancellation":"cancel", "execution":"nativeHelper",
        "methods":[method("audit"), method("wait")],
        "events":[
            {"id":"audited", "scope":"publish-audit", "payload":reading, "maxBytes":256},
            {"id":"waiting", "scope":"publish-audit", "payload":boolean, "maxBytes":16}
        ]
    }))
    .expect("valid package service description")
}

fn author_manifest() -> Value {
    let entry = if cfg!(windows) {
        "payload/audit.exe"
    } else {
        "payload/audit"
    };
    json!({
        "id":PACKAGE, "name":"Payload Audit", "version":if REVISED { "1.1.0" } else { "1.0.0" },
        "permissions":[
            {"kind":"nativeHelper", "scope":"local-target", "required":true},
            {"kind":"service", "scope":"inspect-payload", "required":false},
            {"kind":"event", "scope":"publish-audit", "required":false}
        ],
        "variants":[{"id":"local-target", "os":std::env::consts::OS, "arch":std::env::consts::ARCH,
            "execution":"nativeHelper", "path":entry, "dependencies":["payload/reference.txt"]}],
        "usesServices":[{"owner":PACKAGE, "key":CONTRACT, "methods":["audit", "wait"]}],
        "publishesServices":[service()]
    })
}

fn route(member: &str, kind: NativeRouteKind, direction: NativeDirection) -> NativeRouteKey {
    NativeRouteKey {
        contract: CONTRACT.parse().unwrap(),
        member: member.parse().unwrap(),
        kind,
        direction,
    }
}

fn event(member: &str) -> NativeRouteKey {
    route(member, NativeRouteKind::Event, NativeDirection::HelperToHost)
}

fn routes(descriptor: ServiceDescriptor) -> Vec<NativeRouteSchemas> {
    let methods = descriptor.methods.into_iter().map(|method| NativeRouteSchemas {
        key: route(
            method.id.as_str(),
            NativeRouteKind::Service,
            NativeDirection::HostToHelper,
        ),
        input: method.input,
        output: Some(method.output),
    });
    let events = descriptor.events.into_iter().map(|item| NativeRouteSchemas {
        key: event(item.id.as_str()),
        input: item.payload,
        output: None,
    });
    methods.chain(events).collect()
}

fn measure() -> io::Result<Value> {
    let mut bytes = Vec::new();
    File::open("reference.txt")?
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(io::Error::other("reference file exceeds its limit"));
    }
    Ok(json!({
        "bytes":bytes.len(), "sha256":ContentDigest::hash(&bytes),
        "pid":std::process::id(), "revision":if REVISED { 2 } else { 1 }
    }))
}

fn send_if_admitted(session: &mut NativeSession, member: &str, value: Value) -> Result<(), NativeSessionError> {
    match session.send_event(&event(member), value) {
        Ok(()) | Err(NativeSessionError::Route | NativeSessionError::Busy) => Ok(()),
        Err(error) => Err(error),
    }
}

fn dispatch(
    session: &mut NativeSession,
    waiting: &mut BTreeSet<WireCounter>,
    delivery: NativeDelivery,
    now: Duration,
) -> Result<(), NativeSessionError> {
    match delivery {
        NativeDelivery::Request { id, route, .. } if route.member.as_str() == "wait" => {
            waiting.insert(id);
            send_if_admitted(session, "waiting", json!(true))?;
        }
        NativeDelivery::Request { id, .. } => {
            let result = match measure() {
                Ok(output) => {
                    send_if_admitted(session, "audited", output.clone())?;
                    NativeOutcome::Ok { output }
                }
                Err(error) => NativeOutcome::Failed {
                    code: DiagnosticCode::Unavailable,
                    message: error.to_string(),
                },
            };
            for waiting_id in std::mem::take(waiting) {
                session.complete_request(waiting_id, result.clone(), now)?;
            }
            session.complete_request(id, result, now)?;
        }
        NativeDelivery::CancelRequest { id } => {
            waiting.remove(&id);
            session.complete_request(id, NativeOutcome::Cancelled {}, now)?;
        }
        NativeDelivery::PeerShutdown { .. } => {
            for id in std::mem::take(waiting) {
                session.complete_request(id, NativeOutcome::Cancelled {}, now)?;
            }
        }
        _ => return Err(NativeSessionError::Protocol),
    }
    Ok(())
}

fn run(mut pipe: File) -> Result<(), Box<dyn Error>> {
    let schemas = routes(service());
    let offer = NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: Vec::new(),
        routes: schemas
            .iter()
            .map(|item| {
                Ok(NativeRoute {
                    key: item.key.clone(),
                    schema_digest: native_schema_digest(&item.input, item.output.as_ref())?,
                })
            })
            .collect::<Result<_, Box<golden_extensions::Diagnostic>>>()?,
        max_frame_bytes: 4096,
        receive_credit: NativeCredit { frames: 8, bytes: 8192 },
    };
    let codec = NativeFraming::default();
    codec.write_helper(&mut pipe, &NativeHelperFrame::Hello { offer: offer.clone() })?;
    let response = codec
        .read_host(&mut pipe)?
        .ok_or_else(|| io::Error::other("host closed during negotiation"))?;
    let mut session = NativeSession::new(
        NativePeer::Helper,
        offer.verify_accept(response, Duration::ZERO)?,
        schemas,
    )?;
    let clock = Instant::now();
    let mut waiting = BTreeSet::new();
    loop {
        if let Some(delivery) = session.read_next(&mut pipe, || clock.elapsed())? {
            dispatch(&mut session, &mut waiting, delivery, clock.elapsed())?;
        }
        if let Some(retired) = session.take_retirement() {
            return if retired.reason == NativeRetirementReason::Disconnected {
                Ok(())
            } else {
                Err(io::Error::other("native session retired unexpectedly").into())
            };
        }
        loop {
            let written = session.write_next(&mut pipe, clock.elapsed())?;
            if let Some(retired) = session.take_retirement() {
                return if retired.reason == NativeRetirementReason::GracefulShutdown {
                    Ok(())
                } else {
                    Err(io::Error::other("native shutdown failed").into())
                };
            }
            if written == NativeWrite::Idle {
                break;
            }
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let argument = args
        .next()
        .ok_or_else(|| io::Error::other("expected an inherited Golden control endpoint"))?;
    if args.next().is_some() {
        return Err(io::Error::other("expected only the inherited control argument").into());
    }
    if argument == "--describe" {
        println!("{}", author_manifest());
        return Ok(());
    }
    // SAFETY: Golden passes the endpoint as its only argument at launch, and this process claims it once.
    run(unsafe { take_inherited_control(&argument)? })
}
