use super::*;
use crate::service::tests::{Rig, rig};

fn start(name: &str) -> (Server, Rig) {
    let rig = rig(name, Duration::from_secs(60));
    let server = Server::start(0, rig.service.clone()).unwrap();
    (server, rig)
}

fn send(port: u16, request: &[u8]) -> (u16, String) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.write_all(request).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let status = answer[9..12].parse().unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    assert!(!head.to_lowercase().contains("access-control"), "{head}");
    (status, body.to_owned())
}

fn get(port: u16, path: &str, headers: &str) -> (u16, String) {
    send(
        port,
        format!("GET {path} HTTP/1.1\r\n{headers}\r\n").as_bytes(),
    )
}

fn wav(samples: usize) -> Vec<u8> {
    let mut file = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    file.extend([
        16, 0, 0, 0, 1, 0, 1, 0, 0x80, 0x3e, 0, 0, 0, 0x7d, 0, 0, 2, 0, 16, 0,
    ]);
    file.extend(b"data");
    file.extend((samples as u32 * 2).to_le_bytes());
    file.extend(vec![0; samples * 2]);
    file
}

fn post(port: u16, fields: &[(&str, &[u8])], headers: &str) -> (u16, String) {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend(
            format!("--XyZ\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n").bytes(),
        );
        body.extend_from_slice(value);
        body.extend(b"\r\n");
    }
    body.extend(b"--XyZ--\r\n");
    let mut request = format!(
        "POST /v1/audio/transcriptions HTTP/1.1\r\nHost: localhost:{port}\r\n\
         Content-Type: multipart/form-data; boundary=XyZ\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    request.extend(body);
    send(port, &request)
}

#[test]
fn a_recording_is_recognized() {
    let (server, _rig) = start("http-ok");
    let port = server.port;
    let file = wav(1600);
    assert_eq!(
        post(port, &[("file", &file)], ""),
        (200, r#"{"text":"1600"}"#.into())
    );
    let text = post(
        port,
        &[
            ("file", &file),
            ("model", b"whisper-1"),
            ("response_format", b"text"),
        ],
        "",
    );
    assert_eq!(text, (200, "1600\n".into()));
    let host = "Host: 127.0.0.1\r\n";
    assert_eq!(get(port, "/health", host).0, 200);
    assert!(get(port, "/v1/models", host).1.contains("\"gigaam-v4\""));
}

#[test]
fn bad_input_gets_an_openai_error() {
    let (server, _rig) = start("http-bad");
    let port = server.port;
    let file = wav(10);
    let refused = |fields: &[(&str, &[u8])], status, code: &str| {
        let (got, body) = post(port, fields, "");
        assert_eq!(got, status, "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"]["code"], code);
        assert!(body["error"]["message"].is_string());
    };
    refused(&[("model", b"whisper-1")], 400, "invalid_request");
    refused(&[("file", &wav(0))], 400, "invalid_audio");
    refused(&[("file", &file[..50])], 400, "invalid_audio");
    refused(&[("file", &file), ("model", b"x")], 404, "model_not_found");
    refused(
        &[("file", &file), ("response_format", b"srt")],
        400,
        "invalid_request",
    );
    let host = "Host: localhost\r\n";
    assert_eq!(get(port, "/nothing", host).0, 404);
    assert_eq!(get(port, "/v1/audio/transcriptions", host).0, 405);
    assert_eq!(send(port, b"nonsense\r\n\r\n").0, 400);
    let huge = format!(
        "POST /v1/audio/transcriptions HTTP/1.1\r\n{host}\
         Content-Type: multipart/form-data; boundary=b\r\nContent-Length: 999999999\r\n\r\n"
    );
    assert_eq!(send(port, huge.as_bytes()).0, 413);
}

#[test]
fn web_pages_and_other_names_are_refused() {
    let (server, rig) = start("http-origin");
    let port = server.port;
    let file = wav(10);
    for origin in ["https://example.com", "http://localhost:3000", "null"] {
        let (status, _) = post(port, &[("file", &file)], &format!("Origin: {origin}\r\n"));
        assert_eq!(status, 403, "{origin}");
    }
    let own = format!("Origin: http://localhost:{port}\r\n");
    assert_eq!(post(port, &[("file", &file)], &own).0, 200);
    for host in [
        "Host: evil.example\r\n",
        "Host: 127.0.0.1.evil.example:80\r\n",
        "Host: [::1]\r\n",
        "Host: localhost\r\nHost: evil.example\r\n",
        "",
    ] {
        assert_eq!(get(port, "/health", host).0, 403, "{host}");
    }
    assert_eq!(rig.loads.try_iter().count(), 1);
}

#[test]
fn a_full_queue_is_refused_before_the_upload() {
    let (server, rig) = start("http-queue");
    let _places: Vec<_> = (0..service::PLACES)
        .map(|_| rig.service.admit().unwrap())
        .collect();
    let (status, body) = post(server.port, &[("file", &wav(10))], "");
    assert_eq!(status, 429, "{body}");
}

#[test]
fn a_busy_port_is_told_and_the_port_is_freed_when_switched_off() {
    let (server, rig) = start("http-port");
    let port = server.port;
    let mut access = Access::default();
    access.keep(true, port, &rig.service);
    assert_eq!(
        access.error(),
        Some(format!("Порт {port} занят другой программой."))
    );
    drop(server);
    // Processes that other tests start hold a copy of the socket until they `exec`.
    let soon = |done: &mut dyn FnMut() -> bool| {
        (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            done()
        })
    };
    assert!(soon(&mut || {
        access.retry();
        access.keep(true, port, &rig.service);
        access.error().is_none()
    }));
    access.keep(false, port, &rig.service);
    assert!(soon(&mut || {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    }));
}
