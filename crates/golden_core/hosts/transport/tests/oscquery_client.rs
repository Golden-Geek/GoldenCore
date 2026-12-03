use golden_transport_server::oscquery::{Client, Destination, Feedback, Listener, Sender, Transport};
use rosc::{OscBundle, OscMessage, OscPacket, OscType, decoder, encoder};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, UdpSocket},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::{Message, accept};

#[test]
fn discovers_parameters_and_sends_advertised_udp_types() {
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let port = udp.local_addr().unwrap().port();
    let root = json!({
        "FULL_PATH": "/", "CONTENTS": {
            "Mixer": {"CONTENTS": {
                "position": {"FULL_PATH": "/Mixer/position", "TYPE": ",fd", "ACCESS": 3,
                    "VALUE": [0.25, 0.5],
                    "RANGE": [{"MIN": 0, "MAX": 1}, null]},
                "name": {"TYPE": "s", "ACCESS": 1, "VALUE": ["host"]},
                "unknown": {"TYPE": "[ii]", "ACCESS": 3},
                "bypass": {"TYPE": "F"},
                "Pre Roll": {"TYPE": "i", "ACCESS": 3}
            }},
            "AppControl": {"CONTENTS": {
                "status": {"TYPE": "s", "ACCESS": 3, "RANGE": [{"VALS": ["idle", "loading"]}]},
                "reloadState": {"TYPE": "I", "ACCESS": 2},
                "reset": {"TYPE": "", "ACCESS": 2}
            }}
        }
    });
    let (query, http) = http_fixture(vec![
        (
            "/?HOST_INFO",
            json!({"NAME": "Fixture", "OSC_IP": "0.0.0.0", "OSC_PORT": port}),
        ),
        ("/", root),
        ("/Mixer/Pre%20Roll?VALUE", json!({"VALUE": [3]})),
    ]);
    let client = Client::new().unwrap();
    let host = client.host_info(query).unwrap();
    assert_eq!(host.name.as_deref(), Some("Fixture"));
    assert_eq!(host.destination.address, udp.local_addr().unwrap());
    assert_eq!(host.destination.transport, Transport::Udp);
    assert_eq!(host.listener, None);
    let catalog = client.catalog(query).unwrap();
    assert_eq!(catalog.parameters().count(), 8);
    assert!(catalog.has_container("/AppControl"));
    assert!(!catalog.has_container("/AppControl/status"));
    assert_eq!(client.value(query, "/Mixer/Pre Roll").unwrap(), [json!(3)]);
    assert!(!catalog.parameter("/Mixer/name").unwrap().supports_write());
    assert!(!catalog.parameter("/Mixer/unknown").unwrap().supports_write());
    assert!(catalog.parameter("/Mixer/bypass").unwrap().supports_write());

    let mut sender = Sender::connect(host.destination).unwrap();
    let cases: [(&str, Vec<Value>, Vec<OscType>); 5] = [
        (
            "/Mixer/position",
            vec![json!(0.75), json!(20.25)],
            vec![OscType::Float(0.75), OscType::Double(20.25)],
        ),
        ("/Mixer/bypass", vec![json!(true)], vec![OscType::Bool(true)]),
        (
            "/AppControl/status",
            vec![json!("idle")],
            vec![OscType::String("idle".to_owned())],
        ),
        ("/AppControl/reloadState", vec![], vec![OscType::Inf]),
        ("/AppControl/reset", vec![], vec![]),
    ];
    for (path, values, args) in cases {
        let message = catalog.parameter(path).unwrap().message(&values).unwrap();
        sender.send(&message).unwrap();
        let mut datagram = [0; 256];
        let size = udp.recv(&mut datagram).unwrap();
        let (remainder, actual) = decoder::decode_udp(&datagram[..size]).unwrap();
        assert!(remainder.is_empty());
        assert_eq!(
            actual,
            OscPacket::Message(OscMessage {
                addr: path.into(),
                args
            })
        );
    }
    assert!(catalog.parameter("/Mixer/position").unwrap().is_numeric());
    assert!(
        catalog
            .parameter("/Mixer/position")
            .unwrap()
            .message(&[json!(2), json!(0.25)])
            .is_err()
    );
    assert!(
        catalog
            .parameter("/AppControl/status")
            .unwrap()
            .message(&[json!("ready")])
            .is_err()
    );
    http.join().unwrap();
}

#[test]
fn advertised_feedback_stream_handles_listen_binary_bundles_and_ignore() {
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = tcp.local_addr().unwrap();
    let (query, http) = http_fixture(vec![(
        "/?HOST_INFO",
        json!({"WS_PORT": address.port(), "WS_IP": "0.0.0.0", "EXTENSIONS": {"LISTEN": true}}),
    )]);
    assert_eq!(Client::new().unwrap().host_info(query).unwrap().listener, Some(address));
    http.join().unwrap();
    let worker = thread::spawn(move || {
        let (stream, _) = tcp.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut ws = accept(stream).unwrap();
        let listen: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(listen, json!({"COMMAND": "LISTEN", "DATA": "/Mixer/Gain"}));
        ws.send(Message::Text(r#"{"COMMAND":"RESULT","DATA":{"ok":true}}"#.into()))
            .unwrap();
        let packet = OscPacket::Bundle(OscBundle {
            timetag: (0, 1).into(),
            content: vec![OscPacket::Message(OscMessage {
                addr: "/Mixer/Gain".into(),
                args: vec![OscType::Float(0.75), OscType::String("live".into())],
            })],
        });
        ws.send(Message::Binary(encoder::encode(&packet).unwrap().into()))
            .unwrap();
        let ignore: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(ignore, json!({"COMMAND": "IGNORE", "DATA": "/Mixer/Gain"}));
    });
    let mut listener = Listener::connect(address, Duration::from_secs(1)).unwrap();
    listener.listen("/Mixer/Gain").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let latest = listener.poll().unwrap();
        if !latest.is_empty() {
            assert_eq!(
                latest,
                [Feedback {
                    path: "/Mixer/Gain".into(),
                    values: vec![json!(0.75), json!("live")]
                }]
            );
            break;
        }
        assert!(Instant::now() < deadline, "No stream feedback received");
        thread::sleep(Duration::from_millis(10));
    }
    listener.ignore("/Mixer/Gain").unwrap();
    worker.join().unwrap();
}

#[test]
fn validates_ranges_at_the_osc_arguments_wire_precision() {
    let min = f64::from(0.1_f32);
    let max = f64::from(0.3_f32);
    let root = json!({"CONTENTS": {
        "gain": {"TYPE": "f", "RANGE": [{"MIN": min, "MAX": 0.3}]},
        "step": {"TYPE": "f", "RANGE": [{"VALS": [0.3]}]},
        "double": {"TYPE": "d", "RANGE": [{"MAX": 0.3}]}
    }});
    let (query, http) = http_fixture(vec![("/", root)]);
    let catalog = Client::new().unwrap().catalog(query).unwrap();
    let gain = catalog.parameter("/gain").unwrap();
    assert!(gain.message(&[json!(0.1)]).is_ok());
    assert!(gain.message(&[json!(max)]).is_ok());
    let error = gain.message(&[json!(0.31)]).unwrap_err().to_string();
    assert!(
        error.contains("/gain") && error.contains("0.31") && error.contains("0.3"),
        "{error}"
    );
    assert!(catalog.parameter("/step").unwrap().message(&[json!(max)]).is_ok());
    assert!(catalog.parameter("/double").unwrap().message(&[json!(max)]).is_err());
    http.join().unwrap();
}

#[test]
fn sends_size_prefixed_tcp_messages_on_one_connection() {
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let destination = tcp.local_addr().unwrap();
    let (query, http) = http_fixture(vec![
        (
            "/?HOST_INFO",
            json!({"OSC_TRANSPORT": "TCP", "OSC_PORT": destination.port()}),
        ),
        ("/", json!({"CONTENTS": {"number": {"TYPE": "i", "ACCESS": 3}}})),
    ]);
    let client = Client::new().unwrap();
    let info = client.host_info(query).unwrap();
    assert_eq!(
        info.destination,
        Destination {
            address: destination,
            transport: Transport::Tcp
        }
    );
    let catalog = client.catalog(query).unwrap();
    let parameter = catalog.parameter("/number").unwrap();
    let mut sender = Sender::connect(info.destination).unwrap();
    let (mut stream, _) = tcp.accept().unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    for value in [21, 42] {
        sender.send(&parameter.message(&[json!(value)]).unwrap()).unwrap();
        let mut size = [0; 4];
        stream.read_exact(&mut size).unwrap();
        let mut packet = vec![0; u32::from_be_bytes(size) as usize];
        stream.read_exact(&mut packet).unwrap();
        let (_, actual) = decoder::decode_udp(&packet).unwrap();
        assert_eq!(
            actual,
            OscPacket::Message(OscMessage {
                addr: "/number".into(),
                args: vec![OscType::Int(value)],
            })
        );
    }
    http.join().unwrap();
}

#[test]
fn traverses_the_full_depth_of_a_golden_catalog() {
    let mut root = json!({"TYPE": "f", "DESCRIPTION": "brackets [ inside \"a string\"", "VALUE": [0.5]});
    for _ in 0..256 {
        root = json!({"CONTENTS": {"inner": root}});
    }
    let (query, http) = http_fixture(vec![("/", root)]);
    let catalog = Client::new().unwrap().catalog(query).unwrap();
    let position = catalog.parameter(&"/inner".repeat(256)).unwrap();
    assert_eq!(position.value.as_deref().unwrap(), [json!(0.5)]);
    assert_eq!(catalog.parameters().count(), 1);
    http.join().unwrap();
}

fn http_fixture(responses: Vec<(&'static str, Value)>) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        for (path, response) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.split_whitespace().nth(1), Some(path));
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            let body = response.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
    });
    (address, worker)
}
