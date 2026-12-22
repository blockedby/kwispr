//! The OpenAI-compatible face of the recognition service, on this computer only. Any web
//! page can send requests to localhost, so a request with another `Host` or a foreign
//! `Origin` is refused and no CORS header is ever sent. Neither audio nor text is logged.

#[cfg(test)]
mod tests;

use std::{
    io,
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    os::unix::{
        fs::{FileTypeExt as _, PermissionsExt as _},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use serde_json::json;

use crate::{
    instance,
    service::{self, Service, audio},
};

const MAX_HEAD: usize = 16 << 10;
/// About 50 minutes of 16 kHz mono WAV, more than the length limit.
const MAX_BODY: usize = 100 << 20;
const CONNECTIONS: usize = 16;
/// For one read or write, and for receiving a whole request.
const STALL: Duration = Duration::from_secs(10);
const RECEIVE: Duration = Duration::from_secs(60);

/// What the servers need of a connection, over TCP or a Unix socket.
trait Stream: io::Read + io::Write + Send + 'static {
    fn limit(&self, read: Duration, write: Option<Duration>);
    fn close_write(&self);
}

macro_rules! stream {
    ($kind:ty) => {
        impl Stream for $kind {
            fn limit(&self, read: Duration, write: Option<Duration>) {
                let _ = self.set_read_timeout(Some(read));
                if write.is_some() {
                    let _ = self.set_write_timeout(write);
                }
            }

            fn close_write(&self) {
                let _ = self.shutdown(Shutdown::Write);
            }
        }
    };
}

stream!(TcpStream);
stream!(UnixStream);

/// Who may have sent a request.
#[derive(Clone, Copy)]
enum Source {
    /// Over TCP to this port: a web page can get there too.
    Port(u16),
    /// Over the private socket: only the user's own programs.
    Socket,
}

/// The thread that accepts connections; dropped, it closes the listener.
struct Listening {
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Connects once, so that the waiting thread looks at `stopping`.
    wake: Box<dyn Fn() -> bool + Send>,
}

impl Listening {
    fn start<S: Stream>(
        name: &str,
        accept: impl FnMut() -> io::Result<S> + Send + 'static,
        wake: impl Fn() -> bool + Send + 'static,
        service: Service,
        source: Source,
    ) -> io::Result<Self> {
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || listen(accept, &service, &stop, source))?;
        Ok(Self {
            stopping,
            thread: Some(thread),
            wake: Box::new(wake),
        })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        if (self.wake)()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// Listens on the port until dropped.
pub struct Server {
    pub port: u16,
    _listening: Listening,
}

impl Server {
    pub fn start(port: u16, service: Service) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let port = listener.local_addr()?.port();
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let listening = Listening::start(
            "http",
            move || listener.accept().map(|(stream, _)| stream),
            move || TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok(),
            service,
            Source::Port(port),
        )?;
        Ok(Self {
            port,
            _listening: listening,
        })
    }
}

/// The same requests over a Unix socket that only this user can open, for AI agents.
pub struct Private {
    path: PathBuf,
    listening: Option<Listening>,
}

impl Private {
    /// A socket left at `path` is replaced: the app's lock makes sure it has no owner.
    pub fn start(path: &Path, service: Service) -> io::Result<Self> {
        match std::fs::symlink_metadata(path) {
            Ok(found) if found.file_type().is_socket() => std::fs::remove_file(path)?,
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(_) => {}
        }
        let listener = UnixListener::bind(path)?;
        // The runtime directory is private already; this holds wherever the socket is.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let target = path.to_owned();
        let listening = Listening::start(
            "mcp-socket",
            move || listener.accept().map(|(stream, _)| stream),
            move || UnixStream::connect(&target).is_ok(),
            service,
            Source::Socket,
        )?;
        Ok(Self {
            path: path.to_owned(),
            listening: Some(listening),
        })
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        self.listening = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Where `kwispr-live mcp` finds the app; `None` without a runtime directory.
pub fn socket_path() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join(format!("{}-mcp.sock", instance::name())))
}

/// A new port the server could not take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub port: u16,
    pub why: String,
    /// A port that was free a moment ago.
    pub free: Option<u16>,
}

fn why_not(port: u16, error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::AddrInUse {
        format!("Порт {port} занят другой программой.")
    } else {
        format!("Не удалось открыть порт {port} ({error}).")
    }
}

fn free_after(port: u16) -> Option<u16> {
    (port.saturating_add(1)..=port.saturating_add(100))
        .find(|&p| p != port && TcpListener::bind((Ipv4Addr::LOCALHOST, p)).is_ok())
}

/// The switches of the settings window: the servers that follow them and why they could not.
#[derive(Default)]
pub struct Access {
    server: Option<Server>,
    failed: Option<(u16, String)>,
    private: Option<Private>,
    private_failed: Option<String>,
    refused: Option<Refused>,
}

/// What the app wants to be open.
#[derive(Clone, Copy)]
pub struct Wanted<'a> {
    pub url: bool,
    pub port: u16,
    pub mcp: bool,
    pub socket: Option<&'a Path>,
}

impl Access {
    pub fn keep(&mut self, wanted: Wanted, service: &Service) {
        let closed_url = self.keep_url(wanted.url, wanted.port, service);
        let closed_mcp = self.keep_private(wanted.mcp, wanted.socket, service);
        // The model stays while anyone can still ask for it.
        if (closed_url || closed_mcp) && !wanted.url && !wanted.mcp {
            service.release();
        }
    }

    /// Whether it has just been closed.
    fn keep_url(&mut self, on: bool, port: u16, service: &Service) -> bool {
        if !on {
            self.failed = None;
            let closed = self.server.take().is_some();
            if closed {
                log::info!("the local URL is off");
            }
            return closed;
        }
        if self.server.as_ref().is_some_and(|s| s.port == port)
            || self.failed.as_ref().is_some_and(|(p, _)| *p == port)
        {
            return false;
        }
        self.server = None;
        self.failed = None;
        match Server::start(port, service.clone()) {
            Ok(server) => {
                log::info!("listening on {}", url(port));
                self.server = Some(server);
            }
            Err(error) => {
                log::warn!("cannot listen on port {port}: {error}");
                self.failed = Some((port, why_not(port, &error)));
            }
        }
        false
    }

    fn keep_private(&mut self, on: bool, path: Option<&Path>, service: &Service) -> bool {
        if !on {
            self.private_failed = None;
            let closed = self.private.take().is_some();
            if closed {
                log::info!("access for AI agents is off");
            }
            return closed;
        }
        if self.private.is_some() || self.private_failed.is_some() {
            return false;
        }
        let started = path
            .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is not set"))
            .and_then(|path| Private::start(path, service.clone()));
        match started {
            Ok(private) => {
                log::info!("access for AI agents is on");
                self.private = Some(private);
            }
            Err(error) => {
                log::warn!("cannot open the socket for AI agents: {error}");
                self.private_failed = Some(format!("Не удалось включить доступ ({error})."));
            }
        }
        false
    }

    /// Moves to a port the user has typed, if it can be had; if not, the old one stays.
    pub fn change_port(&mut self, on: bool, port: u16, service: &Service) -> bool {
        if self.server.as_ref().is_some_and(|s| s.port == port) {
            self.refused = None;
            return true;
        }
        let taken = if on {
            Server::start(port, service.clone()).map(|server| {
                log::info!("listening on {}", url(port));
                self.server = Some(server);
                self.failed = None;
            })
        } else {
            TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map(drop)
        };
        self.refused = taken.as_ref().err().map(|error| Refused {
            port,
            why: why_not(port, error),
            free: free_after(port),
        });
        taken.is_ok()
    }

    /// What was said about a typed port no longer matters.
    pub fn forget_refusal(&mut self) {
        self.refused = None;
    }

    /// The port may be free by now.
    pub fn retry(&mut self) {
        self.failed = None;
        self.private_failed = None;
    }

    pub fn error(&self) -> Option<String> {
        self.failed.as_ref().map(|(_, why)| why.clone())
    }

    pub fn mcp_error(&self) -> Option<String> {
        self.private_failed.clone()
    }

    pub fn refused(&self) -> Option<Refused> {
        self.refused.clone()
    }

    /// A port to offer instead of the busy one.
    pub fn free_instead(&self) -> Option<u16> {
        self.failed.as_ref().and_then(|(port, _)| free_after(*port))
    }
}

pub fn url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/v1")
}

fn listen<S: Stream>(
    mut accept: impl FnMut() -> io::Result<S>,
    service: &Service,
    stop: &AtomicBool,
    source: Source,
) {
    let open = Arc::new(AtomicUsize::new(0));
    loop {
        let stream = accept();
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        if open.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (service, count) = (service.clone(), open.clone());
        let spawned = std::thread::Builder::new()
            .name("request".into())
            .spawn(move || {
                serve(stream, &service, source);
                count.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct Response {
    status: u16,
    kind: &'static str,
    body: String,
}

fn answer(body: serde_json::Value) -> Response {
    Response {
        status: 200,
        kind: "application/json",
        body: body.to_string(),
    }
}

/// An error in OpenAI's shape.
fn error(status: u16, code: &str, message: impl std::fmt::Display) -> Response {
    let kind = if status < 500 {
        "invalid_request_error"
    } else {
        "server_error"
    };
    let body = json!({"error": {
        "message": message.to_string(), "type": kind, "param": null, "code": code,
    }});
    Response {
        status,
        ..answer(body)
    }
}

fn bad(message: impl std::fmt::Display) -> Response {
    error(400, "invalid_request", message)
}

fn refused(error_: &service::Error) -> Response {
    use service::Error::*;
    let (status, code) = match error_ {
        Busy => (429, "queue_full"),
        UnknownModel(_) | NotInstalled(_) => (404, "model_not_found"),
        NoModel => (503, "no_model"),
        Language(_) => (400, "unsupported_language"),
        Load(_) => (503, "model_not_loaded"),
        Recognition => (500, "recognition_failed"),
    };
    error(status, code, error_)
}

fn serve(mut stream: impl Stream, service: &Service, source: Source) {
    stream.limit(STALL, Some(STALL));
    let response = handle(&mut stream, service, source).unwrap_or_else(|response| response);
    let reason = match response.status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        response.status,
        response.kind,
        response.body.len()
    );
    let sent = stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(response.body.as_bytes()));
    if sent.is_ok() {
        // Closing with unread input would reset the connection and lose the answer.
        stream.close_write();
        stream.limit(Duration::from_secs(1), None);
        let started = Instant::now();
        let mut rest = [0; 1 << 14];
        let mut read = 0;
        while read < MAX_BODY && started.elapsed() < STALL {
            match stream.read(&mut rest) {
                Ok(0) | Err(_) => break,
                Ok(n) => read += n,
            }
        }
    }
}

struct Head {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Head {
    /// The value of a header that appears once.
    fn get(&self, name: &str) -> Option<&str> {
        let mut found = self
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some((_, value)), None) => Some(value),
            _ => None,
        }
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// More of the request, within the time it has.
fn receive(
    stream: &mut impl Stream,
    into: &mut Vec<u8>,
    deadline: Instant,
) -> Result<usize, Response> {
    let mut buffer = [0; 1 << 15];
    if Instant::now() > deadline {
        return Err(bad("the request took too long to arrive"));
    }
    match stream.read(&mut buffer) {
        Ok(0) | Err(_) => Err(bad("the request ended early")),
        Ok(n) => {
            into.extend_from_slice(&buffer[..n]);
            Ok(n)
        }
    }
}

/// The head and what of the body came with it.
fn head(stream: &mut impl Stream, deadline: Instant) -> Result<(Head, Vec<u8>), Response> {
    let mut read = Vec::new();
    loop {
        receive(stream, &mut read, deadline)?;
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&read) {
            Ok(httparse::Status::Complete(length)) if length <= MAX_HEAD => {
                let path = request.path.unwrap_or_default();
                let head = Head {
                    method: request.method.unwrap_or_default().into(),
                    path: path.split('?').next().unwrap_or_default().into(),
                    headers: request
                        .headers
                        .iter()
                        .map(|h| {
                            let value = String::from_utf8_lossy(h.value).trim().to_owned();
                            (h.name.to_owned(), value)
                        })
                        .collect(),
                };
                return Ok((head, read.split_off(length)));
            }
            Ok(httparse::Status::Partial) if read.len() < MAX_HEAD => {}
            _ => return Err(bad("not an HTTP request")),
        }
    }
}

/// Only this computer by name, and no page from anywhere else.
fn check_source(head: &Head, port: u16) -> Result<(), Response> {
    let forbidden = |what| error(403, "forbidden", what);
    let host = head.get("host").unwrap_or_default();
    let name = match host.rsplit_once(':') {
        Some((name, number)) if number.parse::<u16>().is_ok() => name,
        _ => host,
    };
    if name != "127.0.0.1" && !name.eq_ignore_ascii_case("localhost") {
        return Err(forbidden("the Host must be 127.0.0.1 or localhost"));
    }
    let own = [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    ];
    if head
        .all("origin")
        .any(|origin| !own.iter().any(|o| o == origin))
    {
        return Err(forbidden("requests from web pages are not accepted"));
    }
    Ok(())
}

fn handle(
    stream: &mut impl Stream,
    service: &Service,
    source: Source,
) -> Result<Response, Response> {
    let deadline = Instant::now() + RECEIVE;
    let (head, body) = head(stream, deadline)?;
    if let Source::Port(port) = source {
        check_source(&head, port)?;
    }
    let allowed = |method: &str| {
        if head.method == method {
            Ok(())
        } else {
            Err(error(405, "method_not_allowed", format!("use {method}")))
        }
    };
    match head.path.as_str() {
        "/health" => {
            allowed("GET")?;
            Ok(answer(json!({"status": "ok"})))
        }
        "/v1/models" => {
            allowed("GET")?;
            let data: Vec<_> = service
                .models()
                .iter()
                .map(|m| json!({"id": m.id, "object": "model", "created": 0, "owned_by": "kwispr"}))
                .collect();
            Ok(answer(json!({"object": "list", "data": data})))
        }
        "/v1/audio/transcriptions" => {
            allowed("POST")?;
            transcriptions(stream, service, &head, body, deadline)
        }
        _ => Err(error(404, "not_found", "no such path")),
    }
}

fn transcriptions(
    stream: &mut impl Stream,
    service: &Service,
    head: &Head,
    mut body: Vec<u8>,
    deadline: Instant,
) -> Result<Response, Response> {
    let boundary = head
        .get("content-type")
        .and_then(boundary)
        .ok_or_else(|| bad("send multipart/form-data with a `file` field"))?;
    let length: usize = head
        .get("content-length")
        .filter(|_| head.get("transfer-encoding").is_none())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| error(411, "length_required", "send a Content-Length"))?;
    if length > MAX_BODY {
        let message = format!("the request is larger than {} MB", MAX_BODY >> 20);
        return Err(error(413, "too_large", message));
    }
    let place = service.admit().map_err(|e| refused(&e))?;
    if head
        .get("expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
    {
        stream
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .map_err(|_| bad("the request ended early"))?;
    }
    body.reserve(length.saturating_sub(body.len()));
    while body.len() < length {
        receive(stream, &mut body, deadline)?;
    }
    body.truncate(length);

    let form = parts(&body, &boundary).ok_or_else(|| bad("broken multipart body"))?;
    let text = |name: &str| {
        form.iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| String::from_utf8_lossy(value).trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let format = text("response_format").unwrap_or_else(|| "json".into());
    if format != "json" && format != "text" {
        return Err(bad("response_format must be json or text"));
    }
    if text("stream").is_some_and(|v| v == "true") {
        return Err(bad("streaming is not supported"));
    }
    let (_, file) = form
        .iter()
        .find(|(name, _)| name == "file")
        .ok_or_else(|| bad("the `file` field is missing"))?;
    let samples = audio::decode(file).map_err(|e| match e {
        audio::Error::TooLong => error(413, "audio_too_long", e),
        audio::Error::NoFfmpeg => error(400, "ffmpeg_missing", e),
        audio::Error::Unreadable => error(400, "invalid_audio", e),
    })?;
    let request = service::Request {
        samples,
        model: text("model"),
        language: text("language"),
    };
    drop(form);
    drop(body);
    let result = place.transcribe(request).map_err(|e| refused(&e))?;
    Ok(if format == "text" {
        Response {
            status: 200,
            kind: "text/plain; charset=utf-8",
            body: result.text + "\n",
        }
    } else {
        answer(json!({"text": result.text}))
    })
}

fn boundary(content_type: &str) -> Option<String> {
    let mut fields = content_type.split(';');
    if !fields
        .next()?
        .trim()
        .eq_ignore_ascii_case("multipart/form-data")
    {
        return None;
    }
    fields
        .filter_map(|f| f.trim().split_once('='))
        .find(|(name, _)| name.eq_ignore_ascii_case("boundary"))
        .map(|(_, value)| value.trim_matches('"').to_owned())
        .filter(|b| !b.is_empty() && b.len() <= 200)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    let mut from = 0;
    loop {
        from += haystack.get(from..)?.iter().position(|&b| b == first)?;
        if haystack[from..].starts_with(needle) {
            return Some(from);
        }
        from += 1;
    }
}

/// The fields of a form by name; `None` unless it is whole.
fn parts<'a>(body: &'a [u8], boundary: &str) -> Option<Vec<(String, &'a [u8])>> {
    let opening = format!("--{boundary}");
    let delimiter = format!("\r\n--{boundary}");
    let start = find(body, opening.as_bytes())?;
    let mut rest = &body[start + opening.len()..];
    let mut parts = Vec::new();
    while !rest.starts_with(b"--") {
        rest = rest.strip_prefix(b"\r\n")?;
        let headers = find(rest, b"\r\n\r\n")?;
        let name = String::from_utf8_lossy(&rest[..headers])
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-disposition"))
            .and_then(|(_, value)| {
                value
                    .split(';')
                    .filter_map(|f| f.trim().split_once('='))
                    .find(|(key, _)| key.eq_ignore_ascii_case("name"))
                    .map(|(_, name)| name.trim_matches('"').to_owned())
            })?;
        rest = &rest[headers + 4..];
        let end = find(rest, delimiter.as_bytes())?;
        parts.push((name, &rest[..end]));
        // A form has a handful of fields.
        if parts.len() > 32 {
            return None;
        }
        rest = &rest[end + delimiter.len()..];
    }
    Some(parts)
}
