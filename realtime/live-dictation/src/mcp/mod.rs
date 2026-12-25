//! `kwispr-live mcp`: a Model Context Protocol server on stdin and stdout for AI agents, a
//! thin client of the app, which it asks over a private socket. It opens no window, loads no model and logs nothing;
//! stdout carries protocol messages only.
//!
//! Both eras of the protocol are served: revisions with the `initialize` handshake and
//! 2026-07-28, where every request names its version in `_meta`.

#[cfg(test)]
mod tests;
mod tools;

use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::{Value, json};

pub use tools::Setup;

const MODERN: &str = "2026-07-28";
/// Revisions opened with `initialize`, the newest first.
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
/// Tool calls worked on at once; the app takes no more requests either.
const CALLS: usize = crate::service::PLACES;

const INSTRUCTIONS: &str = "Speech-to-text on this computer (Kwispr Live). Use transcribe_audio \
    when you need the words spoken in a local audio or video file. The audio is recognized \
    on this computer, unless the user has chosen recognition through an API in Kwispr Live \
    (or you pass the model `api`): then it is uploaded to that API. It cannot record from a \
    microphone.";

/// Where messages go; one whole line at a time.
struct Output(Mutex<Box<dyn Write + Send>>);

impl Output {
    fn send(&self, message: &Value) {
        let mut out = self.0.lock().expect("no panic while holding it");
        // A client that has gone needs no answer; the end of stdin follows.
        let _ = writeln!(out, "{message}").and_then(|()| out.flush());
    }
}

/// Running calls by request id, each with its order to stop.
type Calls = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

struct Failure {
    code: i32,
    message: String,
    data: Option<Value>,
}

fn failure(code: i32, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
        data: None,
    }
}

fn response(id: &Value, result: Result<Value, Failure>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(f) => {
            let mut error = json!({"code": f.code, "message": f.message});
            if let Some(data) = f.data {
                error["data"] = data;
            }
            json!({"jsonrpc": "2.0", "id": id, "error": error})
        }
    }
}

fn server_info() -> Value {
    json!({"name": "kwispr-live", "title": "Kwispr Live", "version": crate::VERSION})
}

/// What every result of the modern revision carries.
fn finish(mut result: Value, modern: bool) -> Value {
    if modern {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": server_info()});
    }
    result
}

pub fn run() -> Result<(), String> {
    serve(
        io::stdin().lock(),
        Box::new(io::stdout()),
        Setup::new(crate::http::socket_path(), crate::control::socket_path()),
    )
    .map_err(|e| e.to_string())
}

/// Answers until the input ends. Calls still running then are dropped.
fn serve(input: impl BufRead, output: Box<dyn Write + Send>, setup: Setup) -> io::Result<()> {
    let output = Arc::new(Output(Mutex::new(output)));
    let setup = Arc::new(setup);
    let calls = Calls::default();
    for line in input.split(b'\n') {
        let line = line?;
        if line.trim_ascii().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            output.send(&response(
                &Value::Null,
                Err(failure(-32700, "not a JSON message")),
            ));
            continue;
        };
        match message {
            // Revision 2025-03-26 let messages come in an array.
            Value::Array(batch) => {
                for message in batch {
                    receive(message, &output, &setup, &calls);
                }
            }
            message => receive(message, &output, &setup, &calls),
        }
    }
    for stop in calls.lock().expect("no panic while holding it").values() {
        stop.store(true, Ordering::SeqCst);
    }
    Ok(())
}

fn receive(message: Value, output: &Arc<Output>, setup: &Arc<Setup>, calls: &Calls) {
    let id = message.get("id");
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        if message.get("result").is_none() && message.get("error").is_none() {
            let error = failure(-32600, "not a request");
            output.send(&response(&Value::Null, Err(error)));
        }
        return;
    };
    let params = &message["params"];
    let Some(id) = id else {
        if method == "notifications/cancelled"
            && let Some(stop) = calls
                .lock()
                .expect("no panic while holding it")
                .get(&params["requestId"].to_string())
        {
            stop.store(true, Ordering::SeqCst);
        }
        return;
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        let error = failure(-32600, "the id must be a string or an integer");
        output.send(&response(&Value::Null, Err(error)));
        return;
    }
    let modern = match era(params) {
        Ok(modern) => modern,
        Err(error) => return output.send(&response(id, Err(error))),
    };
    let result = match method {
        "initialize" if !modern => initialize(params),
        "ping" if !modern => Ok(json!({})),
        "server/discover" if modern => Ok(json!({
            "supportedVersions": [MODERN],
            "capabilities": {"tools": {}},
            "instructions": INSTRUCTIONS,
            "ttlMs": 3_600_000,
            "cacheScope": "public",
        })),
        "tools/list" => {
            let mut result = json!({"tools": tools::list()});
            if modern {
                result["ttlMs"] = json!(3_600_000);
                result["cacheScope"] = json!("public");
            }
            Ok(result)
        }
        "tools/call" => match call(id, params, modern, output, setup, calls) {
            // The call answers when it is done.
            Ok(()) => return,
            Err(error) => Err(error),
        },
        _ => Err(failure(-32601, format!("unknown method {method}"))),
    };
    output.send(&response(id, result.map(|r| finish(r, modern))));
}

/// Whether the request is of the modern revision.
fn era(params: &Value) -> Result<bool, Failure> {
    let meta = &params["_meta"];
    let Some(version) = meta.get(VERSION_KEY) else {
        return Ok(false);
    };
    if version != MODERN {
        return Err(Failure {
            data: Some(json!({"supported": [MODERN], "requested": version})),
            ..failure(-32022, "Unsupported protocol version")
        });
    }
    if !meta.get(CAPABILITIES_KEY).is_some_and(Value::is_object) {
        return Err(failure(-32602, format!("_meta needs {CAPABILITIES_KEY}")));
    }
    Ok(true)
}

fn initialize(params: &Value) -> Result<Value, Failure> {
    let asked = params["protocolVersion"]
        .as_str()
        .ok_or_else(|| failure(-32602, "initialize needs a protocolVersion"))?;
    let version = LEGACY.iter().find(|v| **v == asked).unwrap_or(&LEGACY[0]);
    Ok(json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": server_info(),
        "instructions": INSTRUCTIONS,
    }))
}

/// Starts a tool on a thread of its own, so that cancellations are still read.
fn call(
    id: &Value,
    params: &Value,
    modern: bool,
    output: &Arc<Output>,
    setup: &Arc<Setup>,
    calls: &Calls,
) -> Result<(), Failure> {
    let name = params["name"].as_str().unwrap_or_default();
    let tool = tools::find(name).ok_or_else(|| failure(-32602, format!("Unknown tool: {name}")))?;
    let arguments = params["arguments"].clone();
    let token = params["_meta"]
        .get("progressToken")
        .filter(|t| t.is_string() || t.is_number())
        .cloned();
    let key = id.to_string();
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut running = calls.lock().expect("no panic while holding it");
        if running.len() >= CALLS || running.contains_key(&key) {
            return Err(failure(-32603, "too many calls are running; wait for one"));
        }
        running.insert(key.clone(), stop.clone());
    }
    let (id, output, setup, running) = (id.clone(), output.clone(), setup.clone(), calls.clone());
    let unstarted = key.clone();
    let spawned = std::thread::Builder::new()
        .name("call".into())
        .spawn(move || {
            let mut progress = |done: f64, total: Option<f64>, message: &str| {
                let Some(token) = &token else { return };
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let mut params =
                    json!({"progressToken": token, "progress": done, "message": message});
                if let Some(total) = total {
                    params["total"] = json!(total);
                }
                output.send(&json!({
                    "jsonrpc": "2.0", "method": "notifications/progress", "params": params,
                }));
            };
            let outcome = tools::call(tool, &setup, &arguments, &stop, &mut progress);
            running
                .lock()
                .expect("no panic while holding it")
                .remove(&key);
            // A cancelled request gets no response.
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let (texts, is_error) = match outcome {
                Ok(texts) => (texts, false),
                Err(why) => (vec![why], true),
            };
            let content: Vec<_> = texts
                .into_iter()
                .map(|text| json!({"type": "text", "text": text}))
                .collect();
            let result = json!({"content": content, "isError": is_error});
            output.send(&response(&id, Ok(finish(result, modern))));
        });
    spawned.map(drop).map_err(|_| {
        calls
            .lock()
            .expect("no panic while holding it")
            .remove(&unstarted);
        failure(-32603, "cannot start the call")
    })
}
