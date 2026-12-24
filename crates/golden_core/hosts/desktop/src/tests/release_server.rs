use super::{DownloadLimits, ReleaseSession};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};
use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    time::Duration,
};

// The fixture CA is trusted only by the injected client. Production DNS policy is unchanged.
pub(super) struct Server {
    address: SocketAddr,
    worker: Option<std::thread::JoinHandle<()>>,
    client: reqwest::Client,
}

impl Server {
    pub(super) fn start(routes: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static) -> Self {
        let certs: serde_json::Value = serde_json::from_str(include_str!("fixtures/release-tls.json")).unwrap();
        let der = |key: &str| STANDARD.decode(certs[key].as_str().unwrap()).unwrap();
        let config = Arc::new(
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![CertificateDer::from(der("leaf"))],
                    PrivatePkcs8KeyDer::from(der("key")).into(),
                )
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let client = reqwest::Client::builder()
            .tls_backend_rustls()
            .tls_certs_only([reqwest::Certificate::from_der(&der("ca")).unwrap()])
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve("api.github.com", address)
            .resolve("github.com", address)
            .resolve("code.example.test", address)
            .resolve("catalog.example.test", address)
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let worker = std::thread::spawn(move || {
            for socket in listener.incoming() {
                let socket = socket.unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                // An empty connection wakes the listener at shutdown.
                if socket.peek(&mut [0]).unwrap_or_default() == 0 {
                    break;
                }
                let mut stream = StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), socket);
                let mut lines = BufReader::new(&mut stream).lines();
                let Some(Ok(line)) = lines.next() else { continue };
                let path = line.strip_prefix("GET ").unwrap().strip_suffix(" HTTP/1.1").unwrap();
                for header in lines {
                    if header.unwrap().is_empty() {
                        break;
                    }
                }
                let (status, body) = match routes(path) {
                    Some(bytes) => ("200 OK", bytes),
                    None => ("404 Not Found", Vec::new()),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .and_then(|_| stream.write_all(&body))
                .and_then(|_| stream.flush());
            }
        });
        Self {
            address,
            worker: Some(worker),
            client,
        }
    }

    pub(super) fn session(&self, limits: DownloadLimits) -> ReleaseSession {
        let mut session = ReleaseSession::new(limits).unwrap();
        session.transport.http = self.client.clone();
        session
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(TcpStream::connect(self.address));
        self.worker.take().unwrap().join().unwrap();
    }
}
