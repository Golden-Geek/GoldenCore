//! Bounded worker-side OSCQuery LISTEN and IGNORE over the standard binary OSC stream.
use super::{catalog::validate_path, invalid};
use rosc::{OscPacket, OscType};
use serde_json::{Value, json};
use std::{
    io,
    net::{SocketAddr, TcpStream},
    time::Duration,
};
use tokio_tungstenite::tungstenite::{
    Error, Message, WebSocket, client::client_with_config, protocol::WebSocketConfig,
};

const MAX_FRAME: usize = 16 * 1024;
const MAX_SAMPLES: usize = 256;

/// One received OSC address and its arguments, in OSCQuery VALUE form.
#[derive(Debug, PartialEq)]
pub struct Feedback {
    /// Exact address selected with LISTEN.
    pub path: String,
    /// Arguments in packet order.
    pub values: Vec<Value>,
}

/// A persistent OSCQuery feedback connection. Own and poll it on an I/O worker.
pub struct Listener(WebSocket<TcpStream>);

impl Listener {
    /// Connect to the WebSocket server at the address advertised by HOST_INFO.
    pub fn connect(address: SocketAddr, timeout: Duration) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(&address, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME))
            .max_frame_size(Some(MAX_FRAME))
            .write_buffer_size(0)
            .max_write_buffer_size(MAX_FRAME * 4);
        let (socket, _) =
            client_with_config(format!("ws://{address}/"), stream, Some(config)).map_err(io::Error::other)?;
        socket.get_ref().set_nonblocking(true)?;
        Ok(Self(socket))
    }

    /// Ask this server to stream changes to one exact OSC address.
    pub fn listen(&mut self, path: &str) -> io::Result<()> {
        self.command("LISTEN", path)
    }

    /// Cancel feedback for one exact address without closing other subscriptions.
    pub fn ignore(&mut self, path: &str) -> io::Result<()> {
        self.command("IGNORE", path)
    }

    fn command(&mut self, command: &str, path: &str) -> io::Result<()> {
        validate_path(path)?;
        let request = json!({ "COMMAND": command, "DATA": path }).to_string();
        match self.0.send(Message::Text(request.into())) {
            Ok(()) => Ok(()),
            // Tungstenite retains a frame written before the socket became non-writable.
            Err(error) if would_block(&error) => Ok(()),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    /// Flush pending commands and drain available feedback without waiting for input.
    pub fn poll(&mut self) -> io::Result<Vec<Feedback>> {
        if let Err(error) = self.0.flush()
            && !would_block(&error)
        {
            return Err(io::Error::other(error));
        }
        let mut feedback = Vec::new();
        for _ in 0..64 {
            match self.0.read() {
                Ok(Message::Binary(data)) => {
                    if let Ok(([], packet)) = rosc::decoder::decode_udp(&data) {
                        collect(packet, &mut feedback, 0);
                    }
                    if feedback.len() == MAX_SAMPLES {
                        break;
                    }
                }
                Ok(Message::Close(_)) => return Err(invalid("OSCQuery feedback socket closed")),
                Ok(_) => {}
                Err(error) if would_block(&error) => break,
                Err(error) => return Err(io::Error::other(error)),
            }
        }
        Ok(feedback)
    }
}

fn would_block(error: &Error) -> bool {
    matches!(error, Error::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
}

fn collect(packet: OscPacket, output: &mut Vec<Feedback>, depth: usize) {
    if output.len() == MAX_SAMPLES || depth > 8 {
        return;
    }
    match packet {
        OscPacket::Message(message) => {
            if validate_path(&message.addr).is_ok()
                && let Some(values) = message.args.into_iter().map(|value| argument(value, 0)).collect()
            {
                output.push(Feedback {
                    path: message.addr,
                    values,
                });
            }
        }
        OscPacket::Bundle(bundle) => {
            for packet in bundle.content {
                collect(packet, output, depth + 1);
            }
        }
    }
}

fn argument(value: OscType, depth: usize) -> Option<Value> {
    Some(match value {
        OscType::Int(value) => json!(value),
        OscType::Long(value) => json!(value),
        OscType::Float(value) if value.is_finite() => json!(f64::from(value)),
        OscType::Double(value) if value.is_finite() => json!(value),
        OscType::String(value) => json!(value),
        OscType::Char(value) => json!(value),
        OscType::Bool(value) => json!(value),
        OscType::Color(value) => json!([value.red, value.green, value.blue, value.alpha]),
        OscType::Blob(value) => {
            use base64::{Engine, engine::general_purpose::STANDARD};
            json!(STANDARD.encode(value))
        }
        OscType::Nil => Value::Null,
        OscType::Array(value) if depth < 8 => Value::Array(
            value
                .content
                .into_iter()
                .map(|item| argument(item, depth + 1))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}
