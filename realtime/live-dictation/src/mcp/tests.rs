use std::{
    io::{BufReader, Lines, PipeWriter, pipe},
    time::Duration,
};

use super::*;
use std::{
    os::unix::net::UnixListener,
    path::{Path, PathBuf},
};

use crate::{http::Private, service::tests::rig};

struct Client {
    input: PipeWriter,
    output: Lines<BufReader<io::PipeReader>>,
    directory: PathBuf,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// An MCP server without ffmpeg that looks for the app at `Client::socket`.
fn client(name: &str) -> Client {
    let directory = std::env::temp_dir().join(format!("kwispr-mcp-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let setup = Setup::without_ffmpeg(directory.join("app.sock"), directory.join("control.sock"));
    let (requests, input) = pipe().unwrap();
    let (output, answers) = pipe().unwrap();
    std::thread::spawn(move || serve(BufReader::new(requests), Box::new(answers), setup));
    Client {
        input,
        output: BufReader::new(output).lines(),
        directory,
    }
}

impl Client {
    fn socket(&self) -> PathBuf {
        self.directory.join("app.sock")
    }

    fn send(&mut self, line: impl std::fmt::Display) {
        writeln!(self.input, "{line}").unwrap();
    }

    fn receive(&mut self) -> Value {
        serde_json::from_str(&self.output.next().unwrap().unwrap()).unwrap()
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
        self.receive()
    }

    fn call(&mut self, name: &str, arguments: Value) -> (String, bool) {
        let answer = self.ask("tools/call", json!({"name": name, "arguments": arguments}));
        let result = &answer["result"];
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (text, result["isError"].as_bool().unwrap())
    }
}

fn recording(client: &Client, samples: usize) -> String {
    let path = client.directory.join("speech.wav");
    let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    file.extend(16_000u32.to_le_bytes());
    file.extend(32_000u32.to_le_bytes());
    file.extend(b"\x02\0\x10\0data");
    file.extend((samples as u32 * 2).to_le_bytes());
    file.resize(file.len() + samples * 2, 0);
    std::fs::write(&path, file).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn initialize_agrees_on_a_version() {
    let mut client = client("versions");
    for (asked, agreed) in [
        ("2025-11-25", "2025-11-25"),
        ("2024-11-05", "2024-11-05"),
        ("1999-01-01", "2025-11-25"),
    ] {
        let answer = client.ask("initialize", json!({"protocolVersion": asked}));
        assert_eq!(answer["result"]["protocolVersion"], agreed);
        assert!(answer["result"]["capabilities"]["tools"].is_object());
        assert!(answer["result"].get("resultType").is_none());
    }
    // A notification gets no answer: the next line answers the ping.
    client.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    assert_eq!(client.ask("ping", Value::Null)["result"], json!({}));
}

#[test]
fn the_modern_revision_needs_no_handshake() {
    let mut client = client("modern");
    let meta = |version| json!({"_meta": {VERSION_KEY: version, CAPABILITIES_KEY: {}}});
    let found = client.ask("server/discover", meta(MODERN));
    assert_eq!(found["result"]["supportedVersions"], json!([MODERN]));
    assert_eq!(found["result"]["resultType"], "complete");
    let listed = client.ask("tools/list", meta(MODERN));
    assert_eq!(listed["result"]["cacheScope"], "public");
    let refused = client.ask("tools/list", meta("1900-01-01"));
    assert_eq!(refused["error"]["code"], -32022);
    assert_eq!(refused["error"]["data"]["supported"], json!([MODERN]));
}

#[test]
fn the_tools_are_listed_and_nothing_else_is_known() {
    let mut client = client("list");
    let listed = client.ask("tools/list", json!({}));
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["transcribe_audio", "list_models"]);
    assert_eq!(
        client.ask("resources/list", json!({}))["error"]["code"],
        -32601
    );
    assert_eq!(
        client.ask("tools/call", json!({"name": "record"}))["error"]["code"],
        -32602
    );
    client.send("not json");
    assert_eq!(client.receive()["error"]["code"], -32700);
}

#[test]
fn bad_arguments_and_a_missing_file_are_tool_errors() {
    let mut client = client("errors");
    for (arguments, why) in [
        (json!({}), "required"),
        (json!({"path": 5}), "string"),
        (json!({"path": "speech.wav"}), "absolute"),
        (json!({"path": "/x", "speed": 2}), "unknown argument"),
        (json!({"path": "/nonexistent/speech.wav"}), "no file"),
        (json!({"path": "/dev/zero"}), "regular file"),
        (json!({"path": "/tmp"}), "regular file"),
    ] {
        let (text, failed) = client.call("transcribe_audio", arguments);
        assert!(failed && text.contains(why), "{text}");
    }
}

#[test]
fn a_closed_app_a_switch_that_is_off_and_silence_are_told_apart() {
    let mut client = client("trouble");
    let path = recording(&client, 100);
    let mut expect = |why: &str, others: [&str; 2]| {
        for (tool, arguments) in [
            ("list_models", json!({})),
            ("transcribe_audio", json!({"path": path})),
        ] {
            let (text, failed) = client.call(tool, arguments);
            assert!(failed && text.contains(why), "{text}");
            assert!(!others.iter().any(|other| text.contains(other)), "{text}");
        }
    };
    let directory = Path::new(&path).parent().unwrap();
    let (closed, off, silent) = ("not running", "«MCP для нейронок»", "did not answer");
    expect(closed, [off, silent]);
    let _control = UnixListener::bind(directory.join("control.sock")).unwrap();
    expect(off, [closed, silent]);
    // It takes connections and hangs up.
    let listener = UnixListener::bind(directory.join("app.sock")).unwrap();
    std::thread::spawn(move || listener.incoming().for_each(drop));
    expect(silent, [closed, off]);
}

#[test]
fn a_long_recording_is_heard_whole_in_parts() {
    let rig = rig("mcp", Duration::from_secs(60));
    let mut client = client("call");
    let _server = Private::start(&client.socket(), rig.service.clone()).unwrap();
    let (models, failed) = client.call("list_models", json!({}));
    assert!(
        !failed && models.contains("gigaam-v4 (default)"),
        "{models}"
    );

    let length = 11 * 60 * 16_000;
    let path = recording(&client, length);
    client.send(
        json!({"jsonrpc": "2.0", "id": "long", "method": "tools/call", "params": {
            "name": "transcribe_audio",
            "arguments": {"path": path},
            "_meta": {"progressToken": 7},
        }}),
    );
    let mut reported = Vec::new();
    let answer = loop {
        let message = client.receive();
        if message["method"] != "notifications/progress" {
            break message;
        }
        assert_eq!(message["params"]["progressToken"], 7);
        reported.push(message["params"]["progress"].as_f64().unwrap());
    };
    assert_eq!(answer["id"], "long");
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    // The fake engine says how much it heard of each part.
    let heard: Vec<usize> = answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .split(' ')
        .map(|n| n.parse().unwrap())
        .collect();
    assert_eq!(heard.len(), 3);
    assert_eq!(heard.iter().sum::<usize>(), length);
    assert!(reported.len() >= 3 && reported.is_sorted(), "{reported:?}");

    let (text, failed) = client.call("transcribe_audio", json!({"path": path, "model": "nope"}));
    assert!(failed && text.contains("unknown model"), "{text}");
}

#[test]
fn a_cancelled_call_gets_no_answer() {
    // An app that is healthy and never answers with a text.
    let mut client = client("cancel");
    let listener = UnixListener::bind(client.socket()).unwrap();
    let (asked, waiting) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut head = [0; 4096];
            let n = io::Read::read(&mut stream, &mut head).unwrap();
            if head[..n].starts_with(b"GET /health") {
                let body = r#"{"status":"ok"}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            } else {
                held.push(stream);
                let _ = asked.send(());
            }
        }
    });
    let path = recording(&client, 1600);
    client.send(
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {
            "name": "transcribe_audio", "arguments": {"path": path},
        }}),
    );
    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    client.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": 5}}),
    );
    std::thread::sleep(Duration::from_millis(500));
    // The next line answers the ping, not the cancelled call.
    assert_eq!(client.ask("ping", Value::Null)["result"], json!({}));
}
