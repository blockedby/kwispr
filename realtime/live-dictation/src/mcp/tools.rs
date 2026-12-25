//! The two tools: what they promise and how they ask the app.

use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read, Seek as _, Write as _},
    os::unix::{fs::OpenOptionsExt as _, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::service::audio;

const RATE: usize = speech_core::SAMPLE_RATE as usize;
/// A part sent at once, well under the API's limits of 30 minutes and 100 MB.
const PART: usize = 5 * 60 * RATE;
/// How often a waiting call looks for a cancellation.
const TICK: Duration = Duration::from_millis(100);
/// How often it tells a client that asked for progress that it is still there.
const HEARTBEAT: Duration = Duration::from_secs(10);
/// How long a full queue of the app is waited out.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
const BOUNDARY: &str = "kwispr-mcp-4f1d9a7c2b8e4e0a9d6c3b5a7e1f0c28";

pub struct Setup {
    /// The private socket of the app, there only while its MCP switch is on.
    socket: Option<PathBuf>,
    /// The one it has whenever it runs.
    control: Option<PathBuf>,
    ffmpeg: OsString,
    ffprobe: OsString,
}

impl Setup {
    pub fn new(socket: Option<PathBuf>, control: Option<PathBuf>) -> Self {
        Self {
            socket,
            control,
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
        }
    }

    #[cfg(test)]
    pub fn without_ffmpeg(socket: PathBuf, control: PathBuf) -> Self {
        Self {
            socket: Some(socket),
            control: Some(control),
            ffmpeg: "/nonexistent/ffmpeg".into(),
            ffprobe: "/nonexistent/ffprobe".into(),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Tool {
    Transcribe,
    Models,
}

pub fn find(name: &str) -> Option<Tool> {
    match name {
        "transcribe_audio" => Some(Tool::Transcribe),
        "list_models" => Some(Tool::Models),
        _ => None,
    }
}

pub fn list() -> Value {
    let annotations = json!({"readOnlyHint": true, "openWorldHint": false});
    // It may reach the user's API.
    let sends = json!({"readOnlyHint": true, "openWorldHint": true});
    json!([
        {
            "name": "transcribe_audio",
            "title": "Transcribe audio",
            "description": "Turn the speech in a local audio or video file (voice message, \
                meeting recording, podcast, screen capture) into text. Use it whenever you need \
                the words said in a file on this computer. Returns the whole transcript as plain \
                text, without timestamps or speaker names. Recognition runs on this computer, \
                unless the user has chosen recognition through an API in Kwispr Live: then the \
                audio is uploaded to that API, and list_models shows `api` as the default. Long files are handled; they can take \
                minutes. Needs the Kwispr Live app running with «MCP для нейронок» \
                switched on. The default model recognizes Russian; see list_models for others. \
                It cannot record from a microphone.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Absolute path of the file, such as /home/me/note.ogg",
                    },
                    "model": {
                        "type": "string",
                        "description": "An id from list_models; omit for the default model",
                    },
                    "language": {
                        "type": "string",
                        "description": "Spoken language as ISO 639-1, such as ru or en; omit \
                            unless you know it. GigaAM models accept only ru",
                    },
                },
                "required": ["path"],
                "additionalProperties": false,
            },
            "annotations": sends,
        },
        {
            "name": "list_models",
            "title": "List speech models",
            "description": "List the speech recognition models installed on this computer and \
                which one is the default. Use it before passing `model` to transcribe_audio, or \
                when the default model does not fit the language of a recording.",
            "inputSchema": {"type": "object", "additionalProperties": false},
            "annotations": annotations,
        },
    ])
}

type Progress<'a> = dyn FnMut(f64, Option<f64>, &str) + 'a;

/// The texts of a result, or why there is none.
pub fn call(
    tool: Tool,
    setup: &Setup,
    arguments: &Value,
    stop: &AtomicBool,
    progress: &mut Progress,
) -> Result<Vec<String>, String> {
    let none = serde_json::Map::new();
    let arguments = match arguments {
        Value::Null => &none,
        Value::Object(map) => map,
        _ => return Err("the arguments must be an object".into()),
    };
    let allowed: &[&str] = match tool {
        Tool::Transcribe => &["path", "model", "language"],
        Tool::Models => &[],
    };
    if let Some(name) = arguments.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unknown argument {name:?}"));
    }
    let text = |name: &str| match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.contains(['\r', '\n']) => {
            Ok(Some(value.as_str()).filter(|v| !v.is_empty()))
        }
        Some(_) => Err(format!("{name} must be a string of one line")),
    };
    match tool {
        Tool::Models => {
            let api = Api::reach(setup)?;
            let models = api.models()?;
            Ok(vec![match models.split_first() {
                None => "No speech model is installed. Ask the user to download one in the \
                         settings of Kwispr Live."
                    .into(),
                Some((default, others)) => {
                    let mut list = format!("Installed speech models:\n- {default} (default)");
                    for model in others {
                        list += &format!("\n- {model}");
                    }
                    list
                }
            }])
        }
        Tool::Transcribe => {
            let path = text("path")?.ok_or("`path` is required")?;
            let fields = [("model", text("model")?), ("language", text("language")?)];
            let file = open(Path::new(path))?;
            let api = Api::reach(setup)?;
            transcribe(setup, &api, file, &fields, stop, progress)
        }
    }
}

/// A regular file only: a pipe or a device could be read for ever.
fn open(path: &Path) -> Result<File, String> {
    const REGULAR: &str = "not a regular file; directories, devices, pipes and sockets \
                           are not read";
    let failed = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => "there is no file at this path".to_owned(),
        io::ErrorKind::PermissionDenied => "no permission to read the file".to_owned(),
        _ => format!("the file cannot be read ({e})"),
    };
    if !path.is_absolute() {
        return Err("`path` must be absolute".into());
    }
    if !std::fs::metadata(path).map_err(failed)?.is_file() {
        return Err(REGULAR.into());
    }
    // Without waiting, in case a pipe has taken its place since.
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(failed)?;
    if !file.metadata().map_err(failed)?.is_file() {
        return Err(REGULAR.into());
    }
    Ok(file)
}

/// Whether a WAV ends before its own header says it does.
fn cut_short(file: &mut File) -> io::Result<bool> {
    let length = file.metadata()?.len();
    let mut head = [0; 12];
    let mut cut = false;
    if file.read_exact(&mut head).is_ok() && &head[..4] == b"RIFF" && &head[8..] == b"WAVE" {
        let mut chunk = [0; 8];
        let mut at = 12;
        while file.read_exact(&mut chunk).is_ok() {
            let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            at += 8;
            if &chunk[..4] == b"data" {
                // A recorder writing to a pipe does not know the length.
                cut = size != 0 && size != u32::MAX && at + u64::from(size) > length;
                break;
            }
            at += u64::from(size) + u64::from(size & 1);
            file.seek(io::SeekFrom::Start(at))?;
        }
    }
    file.rewind()?;
    Ok(cut)
}

/// What the file says it lasts.
fn duration(ffprobe: &OsString, file: &mut File) -> Option<f64> {
    let output = Command::new(ffprobe)
        .args(["-v", "quiet", "-protocol_whitelist", "fd"])
        .args(["-show_entries", "format=duration", "-of", "csv=p=0"])
        .args(["-i", "fd:"])
        .stdin(file.try_clone().ok()?)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    file.rewind().ok()?;
    let seconds: f64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

/// Cuts 16-bit mono samples into parts at quiet places; returns how many there were.
fn split(
    mut input: impl Read,
    limit: usize,
    part: &mut dyn FnMut(&[f32]) -> Result<(), String>,
) -> Result<usize, String> {
    let mut held: Vec<f32> = Vec::new();
    let mut total = 0;
    let mut block = vec![0; 1 << 16];
    let mut kept = 0;
    loop {
        let read = match input.read(&mut block[kept..]) {
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("the decoded audio could not be read".into()),
        };
        let filled = kept + read;
        let (pairs, odd) = block[..filled].as_chunks::<2>();
        held.extend(
            pairs
                .iter()
                .map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0),
        );
        total += pairs.len();
        kept = odd.len();
        if kept == 1 {
            block[0] = block[filled - 1];
        }
        while held.len() > limit {
            let first = speech_core::pieces(&held, limit)[0].len();
            part(&held[..first])?;
            held.drain(..first);
        }
        if read == 0 {
            break;
        }
    }
    if !held.is_empty() {
        part(&held)?;
    }
    Ok(total)
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let data = samples.len() as u32 * 2;
    let rate = speech_core::SAMPLE_RATE;
    let mut file = b"RIFF".to_vec();
    file.extend((36 + data).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    file.extend(rate.to_le_bytes());
    file.extend((rate * 2).to_le_bytes());
    file.extend(b"\x02\0\x10\0data");
    file.extend(data.to_le_bytes());
    for sample in samples {
        file.extend(((sample * 32768.0) as i16).to_le_bytes());
    }
    file
}

fn transcribe(
    setup: &Setup,
    api: &Arc<Api>,
    mut file: File,
    fields: &[(&str, Option<&str>)],
    stop: &AtomicBool,
    progress: &mut Progress,
) -> Result<Vec<String>, String> {
    const UNREADABLE: &str = "the file holds no audio that can be read, or is damaged";
    if cut_short(&mut file).map_err(|_| UNREADABLE)? {
        return Err("the WAV file is cut short: it holds less than its header says".into());
    }
    let stated = duration(&setup.ffprobe, &mut file);
    let mut texts: Vec<String> = Vec::new();
    let mut done = 0;
    let mut send = |part: &[f32]| {
        let length = stated.map(|s| s.max((done + part.len()) as f64 / RATE as f64));
        let seconds = done as f64 / RATE as f64;
        let message = format!("recognizing, {:.0} s of audio done", seconds);
        progress(seconds, length, &message);
        let mut beats = 0;
        let text = api.transcribe(wav(part), fields, stop, &mut || {
            beats += 1;
            // The value has to grow with every notification.
            progress(seconds + f64::from(beats) / 1000.0, length, &message);
        })?;
        done += part.len();
        if !text.is_empty() {
            texts.push(text);
        }
        Ok(())
    };

    let spawned = Command::new(&setup.ffmpeg)
        // Only the file itself: a playlist inside it cannot name other files or addresses.
        .args(["-v", "error", "-protocol_whitelist", "fd", "-i", "fd:"])
        .args(["-vn", "-sn", "-dn", "-ac", "1", "-ar", &RATE.to_string()])
        .args(["-f", "s16le", "pipe:1"])
        .stdin(file.try_clone().map_err(|_| UNREADABLE)?)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let (samples, damaged) = match spawned {
        Ok(mut child) => {
            let mut errors = child.stderr.take().expect("stderr is piped");
            let errors =
                std::thread::spawn(move || io::copy(&mut errors, &mut io::sink()).unwrap_or(0));
            let pcm = child.stdout.take().expect("stdout is piped");
            let samples = split(pcm, PART, &mut send);
            if samples.is_err() {
                let _ = child.kill();
            }
            let status = child.wait();
            let damaged = errors.join().is_ok_and(|bytes| bytes > 0);
            let samples = samples?;
            if !status.is_ok_and(|s| s.success()) {
                return Err(UNREADABLE.into());
            }
            (samples, damaged)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Without ffmpeg the app's own reader still takes 16-bit WAV.
            let mut bytes = Vec::new();
            (&file)
                .take(100 << 20)
                .read_to_end(&mut bytes)
                .map_err(|_| UNREADABLE)?;
            if file.metadata().map_err(|_| UNREADABLE)?.len() > bytes.len() as u64 {
                return Err("without ffmpeg only WAV files up to 100 MB can be read".into());
            }
            let samples = audio::decode_with(&bytes, &setup.ffmpeg).map_err(|e| e.to_string())?;
            for part in speech_core::pieces(&samples, PART) {
                send(part)?;
            }
            (samples.len(), false)
        }
        Err(_) => return Err("ffmpeg could not be started".into()),
    };
    if samples == 0 {
        return Err(UNREADABLE.into());
    }

    let mut result = vec![if texts.is_empty() {
        "(no speech was recognized)".to_owned()
    } else {
        texts.join(" ")
    }];
    let decoded = samples as f64 / RATE as f64;
    let missing = stated.is_some_and(|s| s - decoded > (s * 0.02).max(5.0));
    if damaged || missing {
        result.push(format!(
            "Warning: the file may be damaged and the transcript incomplete: {decoded:.0} s of \
             audio could be decoded{}.",
            stated.map_or_else(String::new, |s| format!(" of the {s:.0} s the file states"))
        ));
    }
    Ok(result)
}

/// The app's API, over its private socket.
struct Api {
    socket: PathBuf,
    control: Option<PathBuf>,
}

const NOT_RUNNING: &str = "Kwispr Live is not running. Ask the user to start it, then try again.";
const SWITCHED_OFF: &str = "Kwispr Live is running, but its access for AI agents is off. Ask the \
                            user to open «Доступ для программ» in the Kwispr Live window and \
                            switch on «MCP для нейронок», then try again.";
const SILENT: &str = "Kwispr Live is running, but it did not answer. Try again; if that does not \
                      help, ask the user to restart it.";
const LOST: &str = "the connection to Kwispr Live was lost.";
/// For one answer: the longest part takes far less.
const ANSWER: Duration = Duration::from_secs(30 * 60);

impl Api {
    /// An error that tells what to turn on, unless the app answers.
    fn reach(setup: &Setup) -> Result<Arc<Self>, String> {
        let api = Self {
            socket: (setup.socket.clone())
                .ok_or("XDG_RUNTIME_DIR is not set, so Kwispr Live cannot be found")?,
            control: setup.control.clone(),
        };
        let healthy = api
            .request("GET", "/health", None, &[], Duration::from_secs(5))
            .is_ok_and(|(status, body)| status == 200 && body["status"] == "ok");
        if healthy {
            Ok(Arc::new(api))
        } else {
            Err(api.trouble().into())
        }
    }

    /// Why there was no answer, and what the user can do about it.
    fn trouble(&self) -> &'static str {
        let open = |socket: &Path| UnixStream::connect(socket).is_ok();
        if open(&self.socket) {
            SILENT
        } else if self.control.as_deref().is_some_and(open) {
            SWITCHED_OFF
        } else {
            NOT_RUNNING
        }
    }

    /// One request on a connection of its own, which the app closes after the answer.
    fn request(
        &self,
        method: &str,
        path: &str,
        kind: Option<&str>,
        body: &[u8],
        patience: Duration,
    ) -> Result<(u16, Value), String> {
        let lost = || format!("{LOST} {}", self.trouble());
        let mut stream = UnixStream::connect(&self.socket).map_err(|_| lost())?;
        stream
            .set_read_timeout(Some(patience))
            .map_err(|_| lost())?;
        stream
            .set_write_timeout(Some(patience))
            .map_err(|_| lost())?;
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nContent-Length: {}\r\n",
            body.len()
        );
        if let Some(kind) = kind {
            head += &format!("Content-Type: {kind}\r\n");
        }
        head += "\r\n";
        // A refused request may be answered before all of it has been sent.
        let _ = stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(body));
        let mut answer = Vec::new();
        stream
            .take(64 << 20)
            .read_to_end(&mut answer)
            .map_err(|_| lost())?;
        let answer = String::from_utf8_lossy(&answer);
        let (head, body) = answer.split_once("\r\n\r\n").ok_or_else(lost)?;
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(lost)?;
        Ok((status, serde_json::from_str(body).unwrap_or_default()))
    }

    fn models(&self) -> Result<Vec<String>, String> {
        let (status, body) = self.request("GET", "/v1/models", None, &[], ANSWER)?;
        if status != 200 {
            return Err(said(status, &body));
        }
        Ok(body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().map(str::to_owned))
            .collect())
    }

    /// Sends one part and waits, waiting out a full queue.
    fn transcribe(
        self: &Arc<Self>,
        audio: Vec<u8>,
        fields: &[(&str, Option<&str>)],
        stop: &AtomicBool,
        beat: &mut dyn FnMut(),
    ) -> Result<String, String> {
        let mut body = Vec::with_capacity(audio.len() + 1024);
        for (name, value) in fields {
            if let Some(value) = value {
                body.extend(
                    format!(
                        "--{BOUNDARY}\r\nContent-Disposition: form-data; \
                         name=\"{name}\"\r\n\r\n{value}\r\n"
                    )
                    .into_bytes(),
                );
            }
        }
        body.extend(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
                 filename=\"part.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
            )
            .into_bytes(),
        );
        body.extend(audio);
        body.extend(format!("\r\n--{BOUNDARY}--\r\n").into_bytes());
        let body = Arc::new(body);

        let started = Instant::now();
        let mut beaten = Instant::now();
        let mut wait = |beat: &mut dyn FnMut()| {
            if stop.load(Ordering::SeqCst) {
                return Err("cancelled".to_owned());
            }
            if beaten.elapsed() >= HEARTBEAT {
                beaten = Instant::now();
                beat();
            }
            Ok(())
        };
        loop {
            wait(beat)?;
            // On its own thread, so that a cancellation does not wait for the answer.
            let (reply, answer) = mpsc::channel();
            let (api, body) = (self.clone(), body.clone());
            std::thread::spawn(move || {
                let kind = format!("multipart/form-data; boundary={BOUNDARY}");
                let _ = reply.send(api.request(
                    "POST",
                    "/v1/audio/transcriptions",
                    Some(&kind),
                    &body,
                    ANSWER,
                ));
            });
            let (status, body) = loop {
                match answer.recv_timeout(TICK) {
                    Ok(response) => break response?,
                    Err(mpsc::RecvTimeoutError::Timeout) => wait(beat)?,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err("the request to Kwispr Live failed".into());
                    }
                }
            };
            match status {
                200 => {
                    return body["text"]
                        .as_str()
                        .map(|t| t.trim().to_owned())
                        .ok_or_else(|| "Kwispr Live answered without a text".into());
                }
                429 if started.elapsed() < PATIENCE => {
                    for _ in 0..20 {
                        std::thread::sleep(TICK);
                        wait(beat)?;
                    }
                }
                _ => return Err(said(status, &body)),
            }
        }
    }
}

/// The API's own words about an error.
fn said(status: u16, body: &Value) -> String {
    match body["error"]["message"].as_str() {
        Some(message) => format!("Kwispr Live: {message}"),
        None => format!("Kwispr Live answered with status {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a few bytes at a time, as a pipe may.
    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let n = self.0.len().min(into.len()).min(7);
            into[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn a_stream_is_split_without_losing_a_sample() {
        let samples: Vec<f32> = (0..1000).map(|i| f32::from(i as i16) / 32768.0).collect();
        let bytes = wav(&samples);
        let mut parts = Vec::new();
        let total = split(Trickle(&bytes[44..]), 300, &mut |part| {
            assert!(part.len() <= 300);
            parts.extend_from_slice(part);
            Ok(())
        });
        assert_eq!(total, Ok(1000));
        assert_eq!(parts, samples);
    }

    #[test]
    fn a_cut_wav_is_noticed() {
        let path = std::env::temp_dir().join(format!("kwispr-cut-{}", std::process::id()));
        for (length, cut) in [(244, false), (200, true)] {
            std::fs::write(&path, &wav(&[0.0; 100])[..length]).unwrap();
            assert_eq!(cut_short(&mut File::open(&path).unwrap()).unwrap(), cut);
        }
        std::fs::remove_file(path).unwrap();
    }
}
