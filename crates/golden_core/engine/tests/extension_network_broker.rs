extern crate golden_engine as golden_core;

use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use golden_core::{
    app::{ProjectLifecycle, create_new_project_engine},
    application::ProductionRuntime,
    extensions::{
        ArchiveLimits, DiagnosticCode, ExtensionChange, HttpEndpoint, HttpMethod, PackageArtifact, PackageSelection,
        PackageStore, PermissionKind, PermissionScope, PublishedServiceMethod,
    },
    ui_sync::UiProjectFileSpec,
};
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};
use serde_json::json;

golden_core::define_node_enum!(
    pub enum NetworkApp {}
);
impl ProjectLifecycle for NetworkApp {}

const WAIT: Duration = Duration::from_secs(8);

struct Fixture {
    host: ProductionRuntime<NetworkApp>,
    selection: PackageSelection,
    _profile: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let profile = tempfile::tempdir().unwrap();
        let open_store = || PackageStore::open(profile.path(), ArchiveLimits::default()).unwrap();
        let host = ProductionRuntime::with_extension_store(
            create_new_project_engine::<NetworkApp>().unwrap(),
            UiProjectFileSpec::default(),
            Some(open_store()),
        )
        .unwrap();
        let method = |name| {
            json!({
                "id":"call", "handler":name, "scope":"http-call",
                "input":{"root":{"kind":"record", "fields":[
                    {"name":"scope", "schema":{"kind":"string", "maxBytes":24}, "required":true},
                    {"name":"op", "schema":{"kind":"string", "maxBytes":16}, "required":false},
                    {"name":"body", "schema":{"kind":"list", "maxItems":16, "item":{"kind":"integer","min":0,"max":255}}, "required":false}
                ]}},
                "output":{"root":{"kind":"string", "maxBytes":96}},
                "budget":{"maxInputBytes":2048, "maxOutputBytes":128, "timeoutMs":2000}
            })
        };
        let artifact = PackageArtifact::pack(serde_json::from_value(json!({
            "format":"golden.package/1", "sdkAbi":1, "id":"studio.network", "name":"Network fixture", "version":"1.0.0",
            "behavior":"behavior.js",
            "permissions":[
                {"kind":"service", "scope":"http-call", "required":true},
                {"kind":"network", "scope":"get", "required":true},
                {"kind":"network", "scope":"post", "required":true},
                {"kind":"network", "scope":"unapproved", "required":false}
            ],
            "usesServices":[
                {"owner":"studio.network", "key":"studio.network.read@1", "methods":["call"]},
                {"owner":"studio.network", "key":"studio.network.send@1", "methods":["call"]}
            ],
            "publishesServices":[
                {"owner":"studio.network", "key":"studio.network.read@1", "minor":0,
                    "effect":"readOnly", "cancellation":"cancel", "methods":[method("read")]},
                {"owner":"studio.network", "key":"studio.network.send@1", "minor":0,
                    "effect":"localResource", "cancellation":"cancel", "methods":[method("send")]}
            ]
        })).unwrap(), [("behavior.js".parse().unwrap(), include_bytes!("fixtures/http_service.js").to_vec())].into(), Default::default()).unwrap();
        let manager = host.extensions();
        let selection = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
        let store = open_store();
        for (kind, scope) in [
            (PermissionKind::Service, "http-call"),
            (PermissionKind::Network, "get"),
            (PermissionKind::Network, "post"),
        ] {
            store.set_grant(&artifact, &permission(kind, scope), true).unwrap();
        }
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap();
        Self {
            host,
            selection,
            _profile: profile,
        }
    }

    fn bind(&self, scope: &str, endpoint: HttpEndpoint) {
        self.host
            .extensions()
            .bind_http_endpoint(&self.selection, &scope.parse().unwrap(), endpoint)
            .unwrap();
    }

    fn service(&self, name: &str) -> PublishedServiceMethod {
        let lease = self.host.extension_registry().lease(&self.selection.package).unwrap();
        self.host
            .resolve_published_service_method(
                &lease,
                &format!("studio.network.{name}@1").parse().unwrap(),
                &"call".parse().unwrap(),
            )
            .unwrap()
            .unwrap()
    }

    fn call(&self, name: &str, scope: &str, input: &[u8]) -> serde_json::Value {
        self.host
            .start_published_service_with_resources(&self.service(name), input, &scopes(scope))
            .unwrap()
            .wait()
            .unwrap()
    }
}

fn permission(kind: PermissionKind, id: &str) -> PermissionScope {
    PermissionScope {
        kind,
        scope: id.parse().unwrap(),
    }
}
fn scopes(id: &str) -> BTreeSet<PermissionScope> {
    BTreeSet::from([permission(PermissionKind::Network, id)])
}

fn listen() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

fn endpoint(peer: SocketAddr, method: HttpMethod) -> HttpEndpoint {
    HttpEndpoint::new(
        &format!("http://media.fixture.invalid:{}/fixed?host-selected=1", peer.port()),
        peer,
        method,
    )
    .unwrap()
}

fn serve(listener: TcpListener, run: impl FnOnce(TcpStream) + Send + 'static) -> JoinHandle<()> {
    thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + WAIT;
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "network fixture did not receive a request"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("could not accept fixture request: {error}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        socket.set_write_timeout(Some(WAIT)).unwrap();
        run(socket);
    })
}

fn read_request(stream: &mut impl Read) -> (String, Vec<u8>) {
    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        headers.push_str(&line);
        if line == "\r\n" {
            break;
        }
    }
    let length = headers
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (headers, body)
}

fn respond(stream: &mut impl Write, status: &str, bytes: &[u8]) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )
    .unwrap();
    stream.write_all(bytes).unwrap();
    stream.flush().unwrap();
}

#[test]
fn binds_peer_method_and_path_and_does_not_follow_redirects() {
    let fixture = Fixture::new();
    let (listener, peer) = listen();
    let (redirect, other) = listen();
    fixture.bind("get", endpoint(peer, HttpMethod::Get));
    redirect.set_nonblocking(true).unwrap();
    let handle = serve(listener, move |mut stream| {
        let (headers, body) = read_request(&mut stream);
        assert!(headers.starts_with("GET /fixed?host-selected=1 HTTP/1.1\r\n"));
        assert!(
            headers
                .to_ascii_lowercase()
                .contains(&format!("host: media.fixture.invalid:{}", peer.port()))
        );
        assert!(body.is_empty());
        write!(&mut stream, "HTTP/1.1 302 Found\r\nLocation: http://{other}/unapproved\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    assert_eq!(
        fixture
            .host
            .invoke_published_service_method(&fixture.service("read"), br#"{"scope":"get"}"#)
            .unwrap(),
        "permission_denied"
    );
    assert_eq!(
        fixture
            .host
            .start_published_service_with_resources(
                &fixture.service("read"),
                br#"{"scope":"get"}"#,
                &scopes("unapproved")
            )
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    assert_eq!(fixture.call("read", "get", br#"{"scope":"get"}"#), "302:0:0");
    handle.join().unwrap();
    assert_eq!(redirect.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(
        HttpEndpoint::new(&format!("http://127.0.0.2:{}/", peer.port()), peer, HttpMethod::Get)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Rejected
    );
    assert_eq!(
        fixture.call("read", "get", br#"{"scope":"get","op":"close"}"#),
        "stale_target"
    );
}

#[test]
fn sends_binary_post_only_for_local_effects_and_bounds_chunked_replies() {
    let fixture = Fixture::new();
    let (listener, peer) = listen();
    fixture.bind("post", endpoint(peer, HttpMethod::Post));
    listener.set_nonblocking(true).unwrap();
    let payload = br#"{"scope":"post","body":[1,128,255]}"#;
    assert_eq!(fixture.call("read", "post", payload), "permission_denied");
    assert_eq!(
        fixture
            .host
            .invoke_published_service_method(&fixture.service("send"), payload)
            .unwrap_err()
            .code,
        DiagnosticCode::PermissionDenied
    );
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    let server = serve(listener, |mut stream| {
        let (headers, body) = read_request(&mut stream);
        assert!(headers.starts_with("POST /fixed?host-selected=1 HTTP/1.1\r\n"));
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("content-type: application/octet-stream")
        );
        assert_eq!(body, [1, 128, 255]);
        respond(&mut stream, "201 Created", &[249, 0, 10]);
    });
    assert_eq!(fixture.call("send", "post", payload), "201:3:249");
    server.join().unwrap();

    let (listener, peer) = listen();
    fixture.bind("post", endpoint(peer, HttpMethod::Post));
    let server = serve(listener, |mut stream| {
        let (_, body) = read_request(&mut stream);
        assert_eq!(body, vec![213; 64 * 1024]);
        respond(&mut stream, "200 OK", &body);
    });
    assert_eq!(
        fixture.call("send", "post", br#"{"scope":"post","op":"large"}"#),
        "200:65536:213"
    );
    server.join().unwrap();

    let (listener, peer) = listen();
    fixture.bind("get", endpoint(peer, HttpMethod::Get));
    let server = serve(listener, |mut stream| {
        read_request(&mut stream);
        write!(
            &mut stream,
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        for _ in 0..17 {
            write!(&mut stream, "1000\r\n").unwrap();
            if stream
                .write_all(&[255; 4096])
                .and_then(|()| stream.write_all(b"\r\n"))
                .is_err()
            {
                break;
            }
        }
        let _ = stream.write_all(b"0\r\n\r\n");
    });
    assert_eq!(fixture.call("read", "get", br#"{"scope":"get"}"#), "invalid_payload");
    server.join().unwrap();
}

#[test]
fn cancels_live_sockets_on_abandonment_withdrawal_and_deadline() {
    let fixture = Fixture::new();
    for reason in ["abandon", "withdraw", "deadline"] {
        let (listener, peer) = listen();
        fixture.bind("get", endpoint(peer, HttpMethod::Get));
        let (arrived, accepted) = mpsc::sync_channel(1);
        let server = serve(listener, move |mut stream| {
            read_request(&mut stream);
            arrived.send(()).unwrap();
            let timeout = if reason == "deadline" { 4 } else { 1 };
            stream.set_read_timeout(Some(Duration::from_secs(timeout))).unwrap();
            match stream.read(&mut [0]) {
                Ok(0) => {}
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                result => panic!("{reason} must close the peer socket: {result:?}"),
            }
        });
        let pending = fixture
            .host
            .start_published_service_with_resources(&fixture.service("read"), br#"{"scope":"get"}"#, &scopes("get"))
            .unwrap();
        accepted.recv_timeout(WAIT).unwrap();
        match reason {
            "withdraw" => {
                fixture
                    .host
                    .extensions()
                    .unbind_http_endpoint(&fixture.selection, &"get".parse().unwrap());
                assert_eq!(pending.wait().unwrap(), "stale_target");
            }
            "deadline" => assert_eq!(pending.wait().unwrap_err().code, DiagnosticCode::Timeout),
            _ => drop(pending),
        }
        server.join().unwrap();
    }
    let (listener, peer) = listen();
    fixture.bind("get", endpoint(peer, HttpMethod::Get));
    let server = serve(listener, |mut stream| {
        read_request(&mut stream);
        respond(&mut stream, "200 OK", &[7]);
    });
    assert_eq!(fixture.call("read", "get", br#"{"scope":"get"}"#), "200:1:7");
    server.join().unwrap();
}

#[test]
fn verifies_https_name_even_with_a_locally_approved_ca() {
    // The test key is public, dedicated to this loopback fixture and never installed in a real trust store.
    let root = include_bytes!("fixtures/http_tls/ca.der");
    let certificate = CertificateDer::from(include_bytes!("fixtures/http_tls/server.der").to_vec());
    let key = PrivatePkcs8KeyDer::from(include_bytes!("fixtures/http_tls/fixture-key.der").to_vec()).into();
    let config = Arc::new(
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .unwrap(),
    );
    let fixture = Fixture::new();
    for (host, trust_local_ca, valid) in [
        ("media.fixture.invalid", true, true),
        ("other.fixture.invalid", true, false),
        ("media.fixture.invalid", false, false),
    ] {
        let (listener, peer) = listen();
        let url = format!("https://{host}:{}/fixed", peer.port());
        let selected = if trust_local_ca {
            HttpEndpoint::with_local_ca(&url, peer, HttpMethod::Get, root)
        } else {
            HttpEndpoint::new(&url, peer, HttpMethod::Get)
        };
        fixture.bind("get", selected.unwrap());
        let config = config.clone();
        let server = serve(listener, move |socket| {
            let mut connection = ServerConnection::new(config).unwrap();
            let mut socket = socket;
            if valid {
                connection.complete_io(&mut socket).unwrap();
                assert_eq!(connection.server_name(), Some("media.fixture.invalid"));
                let mut stream = StreamOwned::new(connection, socket);
                read_request(&mut stream);
                respond(&mut stream, "200 OK", &[32]);
            } else {
                // A hostname mismatch must stop the exchange before an HTTP request is sent.
                assert!(connection.complete_io(&mut socket).is_err());
            }
        });
        assert_eq!(
            fixture.call("read", "get", br#"{"scope":"get"}"#),
            if valid { "200:1:32" } else { "unavailable" }
        );
        server.join().unwrap();
    }
}
