//! Recognition through an API, only when the user chooses it. Requests, retries and the
//! reading of answers follow `kwispr.sh`, so that a setup that works there works here.
//! Nothing here logs the key, the audio or the text.

pub mod flow;
#[cfg(test)]
mod flow_tests;
pub mod import;
#[cfg(test)]
pub mod tests;

use std::{
    io::Write as _,
    net::IpAddr,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// Stands for the API where a model id is expected.
pub const ID: &str = "api";
/// Requests for one recording, the first one included.
const ATTEMPTS: u32 = 3;
/// `--max-time` of `kwispr.sh`.
const REQUEST: Duration = Duration::from_secs(120);
/// Recordings under about a second give invented text; `kwispr.sh` does not send them.
pub const MIN_SAMPLES: usize = (32768 - 44) / 2;
pub const DEFAULT_URL: &str = "https://api.openai.com/v1/audio/transcriptions";
const CHAT_PROMPT: &str = "Transcribe this audio exactly as spoken. The speech may be Russian, \
English, or mixed. Do not translate. Return only the transcript.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// An OpenAI-compatible `/v1/audio/transcriptions` address.
    #[default]
    OpenaiTranscriptions,
    /// OpenRouter chat completions with audio input.
    OpenrouterChat,
}

/// The `[remote]` table of `live.toml`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Remote {
    /// Dictation goes to the API.
    pub enabled: bool,
    /// When the API fails, dictation is recognized on this computer instead.
    pub fallback: bool,
    pub kind: Kind,
    pub url: String,
    pub model: String,
    pub api_key: String,
    /// ISO 639-1, for transcriptions; empty detects it.
    pub language: String,
    /// Example text given to a transcriptions model.
    pub whisper_prompt: String,
    /// The instruction of a chat model; empty is that of `kwispr.sh`.
    pub chat_prompt: String,
    pub vocabulary: String,
    // The rest has no field of its own: it comes over from Kwispr.
    pub max_tokens: u32,
    pub reasoning_effort: String,
    pub allow_empty: bool,
    pub http_referer: String,
    pub app_title: String,
    pub max_attempts: u32,
    /// The server is the local one of the older Kwispr.
    pub local_stt: bool,
    pub preserve_audio_tail: bool,
    pub allowed_languages: String,
}

impl Default for Remote {
    fn default() -> Self {
        Self {
            enabled: false,
            fallback: false,
            kind: Kind::default(),
            url: DEFAULT_URL.into(),
            model: "whisper-1".into(),
            api_key: String::new(),
            language: String::new(),
            whisper_prompt: String::new(),
            chat_prompt: String::new(),
            vocabulary: String::new(),
            max_tokens: 0,
            reasoning_effort: String::new(),
            allow_empty: false,
            http_referer: String::new(),
            app_title: String::new(),
            max_attempts: 3,
            local_stt: false,
            preserve_audio_tail: false,
            allowed_languages: String::new(),
        }
    }
}

/// Never the key.
impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("enabled", &self.enabled)
            .field("kind", &self.kind)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Address(Address),
    Status(u16),
    TimedOut,
    Network,
    /// A chat answer that did not finish, or an answer that is not what was asked.
    Incomplete,
    Empty,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Address {
    Invalid,
    Insecure,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Address(Address::Invalid) => write!(f, "неверный адрес API"),
            Self::Address(Address::Insecure) => write!(
                f,
                "нужен https: по http только этот компьютер и локальная сеть"
            ),
            Self::Status(code @ (401 | 403)) => write!(f, "сервер не принял ключ (HTTP {code})"),
            Self::Status(429) => write!(f, "слишком много запросов (HTTP 429)"),
            Self::Status(code @ 300..=399) => write!(
                f,
                "сервер перенаправляет на другой адрес (HTTP {code}), укажите конечный"
            ),
            Self::Status(code @ 500..=599) => write!(f, "ошибка сервера (HTTP {code})"),
            Self::Status(code) => write!(f, "сервер ответил HTTP {code}"),
            Self::TimedOut => write!(f, "сервер не ответил вовремя"),
            Self::Network => write!(f, "нет связи с сервером"),
            Self::Incomplete => write!(f, "ответ сервера неполный или непонятный"),
            Self::Empty => write!(f, "сервер вернул пустой текст"),
            Self::Cancelled => write!(f, "отменено"),
        }
    }
}

/// What an address points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Host and port, for the user.
    pub host: String,
    /// The server is on this computer.
    pub this_computer: bool,
    secure: bool,
}

/// https anywhere; http only to this computer and private addresses.
pub fn target(url: &str) -> Result<Target, Address> {
    let uri: ureq::http::Uri = url.parse().map_err(|_| Address::Invalid)?;
    let secure = match uri.scheme_str() {
        Some("https") => true,
        Some("http") => false,
        _ => return Err(Address::Invalid),
    };
    let authority = uri.authority().ok_or(Address::Invalid)?.as_str();
    let host = uri
        .host()
        .filter(|h| !h.is_empty())
        .ok_or(Address::Invalid)?;
    if authority.contains('@') {
        return Err(Address::Invalid);
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let ip: Option<IpAddr> = bare.parse().ok();
    let this_computer =
        bare.eq_ignore_ascii_case("localhost") || ip.is_some_and(|ip| ip.is_loopback());
    let private = ip.is_some_and(|ip| match ip {
        // 100.64/10 is what Tailscale uses.
        IpAddr::V4(ip) => {
            ip.is_private()
                || ip.is_link_local()
                || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]))
        }
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    });
    if !secure && !this_computer && !private {
        return Err(Address::Insecure);
    }
    Ok(Target {
        host: authority.to_owned(),
        this_computer,
        secure,
    })
}

/// Mono 16 kHz PCM16, as `kwispr.sh` records.
pub fn wav(samples: &[f32]) -> Vec<u8> {
    let data = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend(b"RIFF");
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(16_000u32.to_le_bytes());
    out.extend(32_000u32.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    for &s in samples {
        out.extend(((s * 32767.0).clamp(-32768.0, 32767.0) as i16).to_le_bytes());
    }
    out
}

/// A generated sound for «Проверить»: two soft tones, never the microphone.
pub fn probe() -> Vec<f32> {
    (0..24_000)
        .map(|i| {
            let t = i as f32 / 16_000.0;
            let pitch = if i < 12_000 { 440.0 } else { 660.0 };
            (t * pitch * std::f32::consts::TAU).sin() * 0.2
        })
        .collect()
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(SET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

impl Remote {
    /// The user has put something of their own here.
    pub fn configured(&self) -> bool {
        *self != Self::default()
    }

    pub fn is_local_stt(&self) -> bool {
        self.local_stt
            || self.url.starts_with("http://127.0.0.1:")
            || self.url.starts_with("http://localhost:")
    }

    /// Whether an empty answer means silence and not a failure.
    fn empty_is_silence(&self) -> bool {
        match self.kind {
            Kind::OpenaiTranscriptions => self.is_local_stt(),
            Kind::OpenrouterChat => self.allow_empty,
        }
    }

    fn form(&self) -> Vec<(&'static str, String)> {
        let mut fields = vec![
            ("model", self.model.clone()),
            ("response_format", "json".into()),
            ("temperature", "0".into()),
        ];
        let mut context = self.whisper_prompt.clone();
        if !self.vocabulary.is_empty() {
            if !context.is_empty() {
                context.push('\n');
            }
            context.push_str(&self.vocabulary);
        }
        let local = self.is_local_stt();
        let whisper = self.model.starts_with("whisper");
        if !context.is_empty() && (!local || whisper) {
            fields.push(("prompt", context));
        }
        if local
            && !self.vocabulary.is_empty()
            && self.model.to_lowercase().starts_with("qwen3-asr")
        {
            fields.push(("vocabulary", self.vocabulary.clone()));
        }
        if local && self.preserve_audio_tail {
            fields.push(("preserve_audio_tail", "1".into()));
        }
        if local && whisper && !self.allowed_languages.is_empty() {
            fields.push(("allowed_languages", self.allowed_languages.clone()));
        }
        if !self.language.is_empty() {
            fields.push(("language", self.language.clone()));
        }
        fields
    }

    fn multipart(&self, audio: &[u8]) -> (String, Vec<u8>) {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let boundary = format!(
            "----kwispr{nanos:x}{:x}",
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let mut body = Vec::with_capacity(audio.len() + 1024);
        for (name, value) in self.form() {
            let _ = write!(
                body,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            );
        }
        let _ = write!(
            body,
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"dictation.wav\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        );
        body.extend_from_slice(audio);
        let _ = write!(body, "\r\n--{boundary}--\r\n");
        (format!("multipart/form-data; boundary={boundary}"), body)
    }

    fn chat(&self, audio: &[u8], format: &str) -> (String, Vec<u8>) {
        let mut prompt = if self.chat_prompt.is_empty() {
            CHAT_PROMPT.to_owned()
        } else {
            self.chat_prompt.clone()
        };
        if !self.vocabulary.is_empty() {
            prompt.push_str("\nVocabulary (use these spellings only when heard): ");
            prompt.push_str(&self.vocabulary);
        }
        let mut body = serde_json::json!({
            "model": self.model,
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": prompt},
                {"type": "input_audio", "input_audio": {"data": base64(audio), "format": format}},
            ]}],
        });
        if self.max_tokens > 0 {
            body["max_tokens"] = self.max_tokens.into();
        }
        if !self.reasoning_effort.is_empty() {
            body["reasoning"] = serde_json::json!({"effort": self.reasoning_effort});
        }
        ("application/json".into(), body.to_string().into_bytes())
    }

    /// One request: the status and the body.
    fn send(
        &self,
        target: &Target,
        kind: &str,
        body: &[u8],
        limit: Duration,
    ) -> Result<(u16, Vec<u8>), Error> {
        let mut config = ureq::Agent::config_builder()
            .timeout_global(Some(limit))
            .http_status_as_error(false)
            // As curl without -L: the key never follows a redirect.
            .max_redirects(0)
            .max_redirects_will_error(false);
        if !target.secure {
            // Plain text must not leave through a proxy.
            config = config.proxy(None);
        }
        let agent: ureq::Agent = config.build().into();
        let mut request = agent.post(&self.url).header("Content-Type", kind);
        if !self.api_key.is_empty() && self.api_key != "sk-REPLACE_ME" {
            request = request.header("Authorization", format!("Bearer {}", self.api_key));
        }
        if !self.http_referer.is_empty() {
            request = request.header("HTTP-Referer", &self.http_referer);
        }
        if !self.app_title.is_empty() {
            request = request.header("X-Title", &self.app_title);
        }
        let failed = |e: ureq::Error| match e {
            ureq::Error::Timeout(_) => Error::TimedOut,
            ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => Error::TimedOut,
            // A key that no header can carry.
            ureq::Error::Http(_) => Error::Address(Address::Invalid),
            _ => Error::Network,
        };
        let mut response = request.send(body).map_err(failed)?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(4 << 20)
            .read_to_vec()
            .map_err(failed)?;
        Ok((status, body))
    }

    /// The transcript; an empty one means silence. Blocks, with the retries of `kwispr.sh`.
    pub fn transcribe(
        &self,
        samples: &[f32],
        deadline: Option<Instant>,
        cancelled: &AtomicBool,
    ) -> Result<String, Error> {
        let target = target(&self.url).map_err(Error::Address)?;
        let audio = wav(samples);
        let (mut kind, mut body) = match self.kind {
            Kind::OpenaiTranscriptions => self.multipart(&audio),
            Kind::OpenrouterChat => self.chat(&audio, "wav"),
        };
        let attempts = self.max_attempts.clamp(1, ATTEMPTS);
        let mut compressed = false;
        let mut attempt = 1;
        let answer = loop {
            if cancelled.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            let left = deadline.map_or(REQUEST, |d| {
                d.saturating_duration_since(Instant::now()).min(REQUEST)
            });
            if left.is_zero() {
                return Err(Error::TimedOut);
            }
            let result = self.send(&target, &kind, &body, left);
            let (error, retry) = match result {
                Ok((200, answer)) => break answer,
                Ok((status, answer)) => {
                    let retry = if attempt < attempts
                        && self.kind == Kind::OpenrouterChat
                        && !compressed
                        && payload_timeout(status, &answer)
                    {
                        // The same WAV keeps failing: only a much smaller file helps.
                        match mp3(&audio) {
                            Some(small) => {
                                compressed = true;
                                (kind, body) = self.chat(&small, "mp3");
                                true
                            }
                            None => false,
                        }
                    } else {
                        matches!(status, 408 | 429 | 500..=599)
                    };
                    (Error::Status(status), retry)
                }
                // A time-out is not repeated: the request may still be processed and billed.
                Err(error) => {
                    let retry = error == Error::Network;
                    (error, retry)
                }
            };
            if !retry || attempt >= attempts {
                return Err(error);
            }
            log::warn!("API attempt {attempt}/{attempts}: {error}");
            let until = Instant::now() + Duration::from_secs(u64::from(attempt));
            if deadline.is_some_and(|d| d <= until) {
                return Err(error);
            }
            while Instant::now() < until && !cancelled.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
            }
            attempt += 1;
        };
        let text = self.read(&answer)?;
        if !text.trim().is_empty() {
            Ok(text)
        } else if self.empty_is_silence() {
            Ok(String::new())
        } else {
            Err(Error::Empty)
        }
    }

    fn read(&self, answer: &[u8]) -> Result<String, Error> {
        let json: serde_json::Value =
            serde_json::from_slice(answer).map_err(|_| Error::Incomplete)?;
        let text = match self.kind {
            Kind::OpenaiTranscriptions => {
                if !json.is_object() {
                    return Err(Error::Incomplete);
                }
                json["text"].as_str().unwrap_or_default()
            }
            Kind::OpenrouterChat => {
                let choice = &json["choices"][0];
                if choice["finish_reason"] != "stop" {
                    return Err(Error::Incomplete);
                }
                choice["message"]["content"]
                    .as_str()
                    .ok_or(Error::Incomplete)?
            }
        };
        Ok(trim_credit_tail(text).to_owned())
    }

    /// «Проверить»: the generated sound, where an empty answer is a good one.
    pub fn check(&self) -> Result<(), Error> {
        let deadline = Instant::now() + Duration::from_secs(30);
        match self.transcribe(&probe(), Some(deadline), &AtomicBool::new(false)) {
            Ok(_) | Err(Error::Empty) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// How long dictation waits when a local text can stand in; without one it waits as
/// `kwispr.sh` does.
pub fn patience(samples: usize) -> Duration {
    Duration::from_secs(20) + Duration::from_secs_f64(samples as f64 / 32_000.0)
}

/// Upstream providers report a slow fetch of large inline audio as HTTP 400.
fn payload_timeout(status: u16, body: &[u8]) -> bool {
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    status == 400
        && [&json["error"]["message"], &json["error"]["metadata"]["raw"]]
            .iter()
            .filter_map(|v| v.as_str())
            .any(|v| {
                let v = v.to_lowercase();
                v.contains("timed out") || v.contains("timeout")
            })
}

/// Speech-quality mono MP3, if `ffmpeg` is there.
fn mp3(wav: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i", "pipe:0"])
        .args([
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "libmp3lame",
            "-b:a",
            "48k",
        ])
        .args(["-f", "mp3", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let audio = wav.to_vec();
    let writer = std::thread::spawn(move || input.write_all(&audio));
    let output = child.wait_with_output().ok()?;
    let _ = writer.join();
    (output.status.success() && !output.stdout.is_empty()).then_some(output.stdout)
}

/// Drops the subtitle credits Whisper invents at the end, as `kwispr.sh` does: only as
/// a sentence or line of their own.
fn trim_credit_tail(text: &str) -> &str {
    const PHRASES: [&[&str]; 7] = [
        &["субтитры", "сделал", "dimatorzok"],
        &["субтитры", "создал", "dimatorzok"],
        &["субтитры", "создавал", "dimatorzok"],
        &["субтитры", "сделал", "дима", "торжок"],
        &["субтитры", "создал", "дима", "торжок"],
        &["субтитры", "создавал", "дима", "торжок"],
        &["продолжение", "следует"],
    ];
    let end = text
        .trim_end()
        .trim_end_matches(['.', '!', '?', ',', ';', ':', '…']);
    'phrases: for phrase in PHRASES {
        let mut rest = end;
        for (i, word) in phrase.iter().enumerate().rev() {
            if i + 1 < phrase.len() {
                let shorter = rest.trim_end_matches([' ', '\t']);
                if shorter.len() == rest.len() {
                    continue 'phrases;
                }
                rest = shorter;
            }
            let count = word.chars().count();
            let Some((at, _)) = rest.char_indices().rev().nth(count - 1) else {
                continue 'phrases;
            };
            if rest[at..].to_lowercase() != *word {
                continue 'phrases;
            }
            rest = &rest[..at];
        }
        let prefix = rest.trim_end();
        let separator = &rest[prefix.len()..];
        if prefix.is_empty()
            || separator.contains(['\n', '\r'])
            || prefix.ends_with(['.', '!', '?', '…'])
        {
            return prefix;
        }
    }
    text
}
