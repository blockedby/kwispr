use std::{
    io::{Read as _, Write as _},
    os::unix::fs::PermissionsExt as _,
};

use super::*;
use crate::service::tests::{Rig, rig};

fn start(name: &str) -> (Server, Rig) {
    let rig = rig(name, Duration::from_secs(60));
    let server = Server::start(0, None, rig.service.clone()).unwrap();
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
    access.keep(url_only(port), &rig.service);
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
        access.keep(url_only(port), &rig.service);
        access.error().is_none()
    }));
    access.keep(wanted(false, port, false, None), &rig.service);
    assert!(soon(&mut || {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    }));
}

fn wanted(url: bool, port: u16, mcp: bool, socket: Option<&Path>) -> Wanted<'_> {
    Wanted {
        url,
        port,
        key: None,
        mcp,
        socket,
    }
}

fn url_only(port: u16) -> Wanted<'static> {
    wanted(true, port, false, None)
}

/// A port that was free a moment ago.
fn free() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

fn answers_tcp(port: u16) -> bool {
    TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// The health check over the private socket, which needs no `Host`.
fn answers_socket(path: &Path) -> bool {
    let Ok(mut stream) = UnixStream::connect(path) else {
        return false;
    };
    let mut answer = String::new();
    stream.write_all(b"GET /health HTTP/1.1\r\n\r\n").is_ok()
        && stream.read_to_string(&mut answer).is_ok()
        && answer.starts_with("HTTP/1.1 200")
}

fn socket(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("kwispr-{}-{name}.sock", std::process::id()))
}

#[test]
fn the_two_switches_are_independent_and_the_socket_is_private() {
    let rig = rig("switches", Duration::from_secs(60));
    let path = socket("switches");
    let port = free();
    let mut access = Access::default();
    for (url, mcp) in [
        (false, false),
        (false, true),
        (true, true),
        (true, false),
        (false, true),
        (false, false),
    ] {
        access.keep(wanted(url, port, mcp, Some(&path)), &rig.service);
        assert_eq!((access.error(), access.mcp_error()), (None, None));
        assert_eq!(answers_socket(&path), mcp, "url {url}, mcp {mcp}");
        assert_eq!(path.exists(), mcp);
        if url {
            assert!(answers_tcp(port));
        }
        if mcp {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}

#[test]
fn a_socket_left_behind_is_replaced_and_a_file_is_not() {
    let rig = rig("leftover", Duration::from_secs(60));
    let path = socket("leftover");
    drop(UnixListener::bind(&path).unwrap());
    let private = Private::start(&path, rig.service.clone()).unwrap();
    assert!(answers_socket(&path));
    drop(private);
    std::fs::write(&path, "mine").unwrap();
    assert!(Private::start(&path, rig.service.clone()).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_port_is_changed_while_running_and_a_busy_one_loses_nothing() {
    let rig = rig("change-port", Duration::from_secs(60));
    let path = socket("change-port");
    let old = free();
    let mut access = Access::default();
    access.keep(wanted(true, old, true, Some(&path)), &rig.service);

    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let busy = taken.local_addr().unwrap().port();
    assert!(!access.change_port(true, busy, None, &rig.service));
    let refused = access.refused().unwrap();
    assert_eq!(refused.port, busy);
    assert_eq!(refused.why, format!("Порт {busy} занят другой программой."));
    assert!(refused.free.is_some_and(|p| p != busy));
    assert!(answers_tcp(old) && answers_socket(&path));

    let new = free();
    assert!(access.change_port(true, new, None, &rig.service));
    access.keep(wanted(true, new, true, Some(&path)), &rig.service);
    assert_eq!((access.refused(), access.error()), (None, None));
    assert!(answers_tcp(new) && answers_socket(&path));
    // With the URL off a port is only checked.
    access.keep(wanted(false, new, true, Some(&path)), &rig.service);
    assert!(!access.change_port(false, busy, None, &rig.service));
    assert!(access.change_port(false, free(), None, &rig.service));
    assert!(answers_socket(&path));
}

fn head_of(headers: &[(&str, &str)]) -> Head {
    Head {
        method: "GET".into(),
        path: "/health".into(),
        headers: (headers.iter())
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect(),
    }
}

#[test]
fn who_needs_a_key_is_told_by_the_address_of_the_connection() {
    let local: IpAddr = Ipv4Addr::LOCALHOST.into();
    let other: IpAddr = Ipv4Addr::new(192, 168, 1, 7).into();
    let here: IpAddr = Ipv4Addr::new(192, 168, 1, 2).into();
    let status = |headers: &[(&str, &str)], ends| {
        check_source(&head_of(headers), 19660, Some("kw-right"), ends)
            .map_or_else(|refusal| refusal.status, |()| 200)
    };
    let host = ("Host", "192.168.1.2:19660");
    let key = ("Authorization", "Bearer kw-right");
    assert_eq!(status(&[host], (other, here)), 401);
    assert_eq!(
        status(&[host, ("Authorization", "Bearer kw-wrong")], (other, here)),
        401
    );
    assert_eq!(
        status(&[host, ("Authorization", "kw-right")], (other, here)),
        401
    );
    assert_eq!(status(&[host, key, key], (other, here)), 401);
    assert_eq!(status(&[host, key], (other, here)), 200);
    // A `Host` that claims this computer changes nothing.
    assert_eq!(status(&[("Host", "127.0.0.1")], (other, here)), 401);
    assert_eq!(status(&[("Host", "127.0.0.1"), key], (other, here)), 403);
    assert_eq!(status(&[("Host", "evil.example"), key], (other, here)), 403);
    assert_eq!(
        status(
            &[host, key, ("Origin", "http://evil.example")],
            (other, here)
        ),
        403
    );
    assert_eq!(
        status(
            &[host, key, ("Origin", "http://192.168.1.2:19660")],
            (other, here)
        ),
        200
    );
    assert_eq!(status(&[("Host", "localhost:19660")], (local, local)), 200);
    assert_eq!(status(&[("Host", "192.168.1.2")], (local, local)), 403);
}

#[test]
fn switching_back_to_this_computer_closes_the_network() {
    // A machine without a network has nothing to try this on.
    let Some((_, ip)) = lan::interfaces().into_iter().next() else {
        return;
    };
    let rig = rig("lan", Duration::from_secs(60));
    let port = free();
    let mut access = Access::default();
    let open = |key| Wanted {
        key,
        ..url_only(port)
    };
    let ask = |to: Ipv4Addr, headers: String| {
        let mut stream = TcpStream::connect((to, port)).ok()?;
        let request = format!("GET /health HTTP/1.1\r\nHost: {to}:{port}\r\n{headers}\r\n");
        stream.write_all(request.as_bytes()).ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).ok()?;
        answer.get(9..12)?.parse::<u16>().ok()
    };
    let bearer = |key: &str| format!("Authorization: Bearer {key}\r\n");

    access.keep(open(Some("kw-test")), &rig.service);
    assert_eq!(access.error(), None);
    assert_eq!(ask(ip, String::new()), Some(401));
    assert_eq!(ask(ip, bearer("kw-nope")), Some(401));
    assert_eq!(ask(ip, bearer("kw-test")), Some(200));
    assert_eq!(ask(Ipv4Addr::LOCALHOST, String::new()), Some(200));
    // A new key takes over at once.
    access.keep(open(Some("kw-next")), &rig.service);
    assert_eq!(ask(ip, bearer("kw-test")), Some(401));
    assert_eq!(ask(ip, bearer("kw-next")), Some(200));

    access.keep(open(None), &rig.service);
    assert_eq!(access.error(), None);
    assert_eq!(ask(ip, bearer("kw-next")), None);
    assert_eq!(ask(Ipv4Addr::LOCALHOST, String::new()), Some(200));
}
