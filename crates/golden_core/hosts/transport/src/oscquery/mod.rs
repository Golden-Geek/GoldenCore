//! Worker-side OSCQuery discovery, browsing and OSC delivery for Golden applications.

mod catalog;
mod discovery;
mod listener;

use reqwest::blocking::{Client as HttpClient, Response};
use serde::Deserialize;
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket},
    time::Duration,
};
use url::Url;

pub use catalog::{Catalog, Message, Parameter, Range};
pub use discovery::{Service, ServiceBrowser};
pub use listener::{Feedback, Listener};

pub(crate) const SERVICE_TYPE: &str = "_oscjson._tcp.local.";
const TIMEOUT: Duration = Duration::from_secs(2);
const MAX_BODY: usize = 32 * 1024 * 1024;

/// The transport advertised by an OSCQuery server for incoming OSC messages.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "UPPERCASE")]
pub enum Transport {
    /// An OSC packet per UDP datagram.
    Udp,
    /// OSC 1.0 TCP framing with a big-endian 32-bit packet size.
    Tcp,
}

/// The canonical OSC destination, which may differ from the HTTP query address.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Destination {
    /// The resolved address of the OSC receiver.
    pub address: SocketAddr,
    /// The receiver's OSC transport.
    pub transport: Transport,
}

/// The name and OSC destination returned by an OSCQuery server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostInfo {
    /// The application name, when the server advertises one.
    pub name: Option<String>,
    /// The advertised OSC destination, with OSCQuery defaults applied.
    pub destination: Destination,
    /// WebSocket address when the server advertises OSCQuery LISTEN.
    pub listener: Option<SocketAddr>,
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
struct AdvertisedHost {
    name: Option<String>,
    osc_ip: Option<IpAddr>,
    osc_port: Option<u16>,
    osc_transport: Option<Transport>,
    ws_ip: Option<IpAddr>,
    ws_port: Option<u16>,
    extensions: Option<ListenerExtensions>,
}

#[derive(Deserialize)]
struct ListenerExtensions {
    #[serde(rename = "LISTEN", default)]
    listen: bool,
}

/// Bounded blocking HTTP client. Construct and call it on an I/O worker.
pub struct Client(HttpClient);

impl Client {
    /// Create an HTTP client for explicit OSCQuery socket addresses.
    pub fn new() -> io::Result<Self> {
        HttpClient::builder()
            .connect_timeout(TIMEOUT)
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map(Self)
            .map_err(io::Error::other)
    }

    /// Read the server name and the OSC destination.
    pub fn host_info(&self, query: SocketAddr) -> io::Result<HostInfo> {
        let body = self.read(query, "/", Some("HOST_INFO"), 64 * 1024)?;
        let host: AdvertisedHost = serde_json::from_slice(&body).map_err(io::Error::other)?;
        let ip = host.osc_ip.filter(|ip| !ip.is_unspecified()).unwrap_or(query.ip());
        let port = host.osc_port.unwrap_or(query.port());
        if port == 0 {
            return Err(invalid("OSC destination has no port"));
        }
        let mut address = query;
        if ip != query.ip() {
            address = SocketAddr::new(ip.to_canonical(), port);
        }
        address.set_port(port);
        let listener = host.extensions.filter(|extensions| extensions.listen).and_then(|_| {
            let port = host.ws_port.unwrap_or(query.port());
            if port == 0 {
                return None;
            }
            let mut socket = query;
            if let Some(ip) = host.ws_ip.filter(|ip| !ip.is_unspecified())
                && ip != query.ip()
            {
                socket = SocketAddr::new(ip.to_canonical(), port);
            }
            socket.set_port(port);
            Some(socket)
        });
        Ok(HostInfo {
            name: host.name.filter(|name| !name.is_empty()),
            destination: Destination {
                address,
                transport: host.osc_transport.unwrap_or(Transport::Udp),
            },
            listener,
        })
    }

    /// Browse the complete parameter tree at the HTTP endpoint.
    pub fn catalog(&self, query: SocketAddr) -> io::Result<Catalog> {
        let body = self.read(query, "/", None, MAX_BODY)?;
        Catalog::parse(&body)
    }

    /// Query a parameter's current OSC arguments in the server's JSON representation.
    pub fn value(&self, query: SocketAddr, path: &str) -> io::Result<Vec<Value>> {
        let body = self.read(query, path, Some("VALUE"), 64 * 1024)?;
        let value: CurrentValue = serde_json::from_slice(&body).map_err(io::Error::other)?;
        Ok(value.value)
    }

    fn read(&self, address: SocketAddr, path: &str, attribute: Option<&str>, limit: usize) -> io::Result<Vec<u8>> {
        let mut url = Url::parse(&format!("http://{address}/")).map_err(io::Error::other)?;
        if path != "/" {
            catalog::validate_path(path)?;
            url.path_segments_mut()
                .expect("HTTP URL has path segments")
                .clear()
                .extend(path[1..].split('/'));
        }
        url.set_query(attribute);
        let response = self.0.get(url).send().map_err(io::Error::other)?;
        read_body(response, limit)
    }
}

#[derive(Deserialize)]
struct CurrentValue {
    #[serde(rename = "VALUE")]
    value: Vec<Value>,
}

fn read_body(response: Response, limit: usize) -> io::Result<Vec<u8>> {
    if !response.status().is_success() {
        return Err(io::Error::other(format!("OSCQuery HTTP {}", response.status())));
    }
    if response.content_length().is_some_and(|length| length > limit as u64) {
        return Err(invalid("OSCQuery response exceeds its size limit"));
    }
    let mut body = Vec::new();
    response.take(limit as u64 + 1).read_to_end(&mut body)?;
    if body.len() > limit {
        return Err(invalid("OSCQuery response exceeds its size limit"));
    }
    Ok(body)
}

/// Worker-side OSC sender. Recreate it after an I/O error.
pub struct Sender(Socket);

enum Socket {
    Udp(UdpSocket),
    Tcp(TcpStream),
}

impl Sender {
    /// Connect a bounded-time sender to the destination described by OSCQuery.
    pub fn connect(destination: Destination) -> io::Result<Self> {
        let address = destination.address;
        Ok(Self(match destination.transport {
            Transport::Udp => {
                let local = match address {
                    SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                    SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
                };
                let socket = UdpSocket::bind((local, 0))?;
                socket.connect(address)?;
                socket.set_write_timeout(Some(TIMEOUT))?;
                Socket::Udp(socket)
            }
            Transport::Tcp => {
                let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
                stream.set_write_timeout(Some(TIMEOUT))?;
                stream.set_nodelay(true)?;
                Socket::Tcp(stream)
            }
        }))
    }

    /// Send one OSC message. Successful UDP delivery means the datagram was sent locally.
    pub fn send(&mut self, message: &Message) -> io::Result<()> {
        match &mut self.0 {
            Socket::Udp(socket) => {
                if socket.send(&message.0)? != message.0.len() {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "incomplete OSC datagram"));
                }
                Ok(())
            }
            Socket::Tcp(stream) => {
                stream.write_all(&(message.0.len() as u32).to_be_bytes())?;
                stream.write_all(&message.0)
            }
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
