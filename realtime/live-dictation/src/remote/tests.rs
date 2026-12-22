use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    thread,
};

use super::*;

/// A server that gives the scripted answers in turn and keeps what it was sent.
pub struct Server {
    pub url: String,
    pub seen: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Server {
    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    pub fn request(&self, i: usize) -> String {
        String::from_utf8_lossy(&self.seen.lock().unwrap()[i]).into_owned()
    }
}

/// Each answer is a status line rest and a body; the last one repeats. An empty status
/// keeps the connection silent.
pub fn server(answers: &[(&str, &str)]) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://127.0.0.1:{}/v1/x",
        listener.local_addr().unwrap().port()
    );
    let seen: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let heard = seen.clone();
    let answers: Vec<(String, String)> = answers
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    thread::spawn(move || {
        let mut held = Vec::new();
        for (i, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            let mut got = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let n = stream.read(&mut buffer).unwrap_or(0);
                got.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&got);
                let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else {
                    if n == 0 { break } else { continue }
                };
                let length: usize = text
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")?
                            .trim()
                            .parse()
                            .ok()
                    })
                    .unwrap_or(0);
                if got.len() >= end + 4 + length || n == 0 {
                    break;
                }
            }
            heard.lock().unwrap().push(got);
            let (status, body) = &answers[i.min(answers.len() - 1)];
            if status.is_empty() {
                held.push(stream);
                continue;
            }
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Server { url, seen }
}

pub const OK: (&str, &str) = ("200 OK", r#"{"text":"Привет, мир."}"#);
const CHAT_OK: (&str, &str) = (
    "200 OK",
    r#"{"choices":[{"finish_reason":"stop","message":{"content":"Привет."}}]}"#,
);

fn remote(kind: Kind, url: &str) -> Remote {
    Remote {
        enabled: true,
        kind,
        url: url.into(),
        model: "m".into(),
        api_key: "sk-fake-key".into(),
        ..Remote::default()
    }
}

fn run(remote: &Remote) -> Result<String, Error> {
    remote.transcribe(&vec![0.1; 16_000], None, &AtomicBool::new(false))
}

#[test]
fn a_transcription_request_is_that_of_kwispr() {
    let server = server(&[OK]);
    let mut settings = remote(Kind::OpenaiTranscriptions, &server.url);
    // To a local server the context goes for Whisper only.
    settings.model = "whisper-1".into();
    settings.language = "ru".into();
    settings.whisper_prompt = "Да, всё хорошо.".into();
    settings.vocabulary = "Kwispr".into();
    assert_eq!(run(&settings).unwrap(), "Привет, мир.");
    let sent = server.request(0);
    for part in [
        "authorization: Bearer sk-fake-key",
        "name=\"model\"\r\n\r\nwhisper-1\r\n",
        "name=\"response_format\"\r\n\r\njson\r\n",
        "name=\"temperature\"\r\n\r\n0\r\n",
        "name=\"language\"\r\n\r\nru\r\n",
        "name=\"prompt\"\r\n\r\nДа, всё хорошо.\nKwispr\r\n",
        "filename=\"dictation.wav\"",
        "WAVEfmt ",
    ] {
        assert!(
            sent.to_lowercase().contains(&part.to_lowercase()),
            "no {part}"
        );
    }
    assert!(!format!("{settings:?}").contains("sk-fake"));
}

#[test]
fn a_chat_request_carries_the_audio() {
    let server = server(&[CHAT_OK]);
    let mut settings = remote(Kind::OpenrouterChat, &server.url);
    settings.max_tokens = 100;
    settings.reasoning_effort = "low".into();
    settings.app_title = "kwispr".into();
    assert_eq!(run(&settings).unwrap(), "Привет.");
    let sent = server.request(0);
    let body = &sent[sent.find("\r\n\r\n").unwrap() + 4..];
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["max_tokens"], 100);
    assert_eq!(body["reasoning"]["effort"], "low");
    assert_eq!(body["messages"][0]["content"][0]["text"], CHAT_PROMPT);
    let audio = &body["messages"][0]["content"][1]["input_audio"];
    assert_eq!(audio["format"], "wav");
    assert!(audio["data"].as_str().unwrap().starts_with("UklGR"));
    assert!(sent.to_lowercase().contains("x-title: kwispr"));
}

#[test]
fn a_wrong_key_fails_at_once_for_both_kinds() {
    for kind in [Kind::OpenaiTranscriptions, Kind::OpenrouterChat] {
        for status in ["401 Unauthorized", "400 Bad Request"] {
            let server = server(&[(status, "{}")]);
            assert!(matches!(
                run(&remote(kind, &server.url)),
                Err(Error::Status(_))
            ));
            assert_eq!(server.count(), 1);
        }
    }
}

#[test]
fn passing_failures_are_tried_three_times_and_no_more() {
    for (kind, ok) in [
        (Kind::OpenaiTranscriptions, OK),
        (Kind::OpenrouterChat, CHAT_OK),
    ] {
        let flaky = server(&[("429 Too Many Requests", ""), ok]);
        assert!(run(&remote(kind, &flaky.url)).is_ok());
        assert_eq!(flaky.count(), 2);
    }
    let down = server(&[("503 Service Unavailable", "")]);
    let mut settings = remote(Kind::OpenaiTranscriptions, &down.url);
    // More than three was possible in Kwispr.
    settings.max_attempts = 5;
    assert_eq!(run(&settings), Err(Error::Status(503)));
    assert_eq!(down.count(), 3);
}

#[test]
fn a_slow_server_is_given_up_on_and_not_asked_again() {
    for kind in [Kind::OpenaiTranscriptions, Kind::OpenrouterChat] {
        let silent = server(&[("", "")]);
        let deadline = Instant::now() + Duration::from_millis(400);
        let result = remote(kind, &silent.url).transcribe(
            &vec![0.0; 16_000],
            Some(deadline),
            &AtomicBool::new(false),
        );
        assert_eq!(result, Err(Error::TimedOut));
        assert_eq!(silent.count(), 1);
    }
}

#[test]
fn a_redirect_is_not_followed() {
    for kind in [Kind::OpenaiTranscriptions, Kind::OpenrouterChat] {
        let other = server(&[OK]);
        let location = format!("307 Temporary Redirect\r\nLocation: {}", other.url);
        let first = server(&[(&location, "")]);
        assert_eq!(run(&remote(kind, &first.url)), Err(Error::Status(307)));
        assert_eq!((first.count(), other.count()), (1, 0));
    }
}

#[test]
fn an_empty_text_is_a_failure_unless_kwispr_took_it_for_silence() {
    let empty = server(&[("200 OK", r#"{"text":"  "}"#)]);
    let mut settings = remote(Kind::OpenaiTranscriptions, &empty.url);
    // http://127.0.0.1 is what `kwispr.sh` calls a local server.
    assert_eq!(run(&settings), Ok(String::new()));
    settings.url = empty.url.replace("127.0.0.1", "127.0.0.2");
    assert!(!settings.is_local_stt());

    let blank = r#"{"choices":[{"finish_reason":"stop","message":{"content":""}}]}"#;
    let empty = server(&[("200 OK", blank)]);
    let mut settings = remote(Kind::OpenrouterChat, &empty.url);
    assert_eq!(run(&settings), Err(Error::Empty));
    assert_eq!(settings.check(), Ok(()));
    settings.allow_empty = true;
    assert_eq!(run(&settings), Ok(String::new()));

    let cut = r#"{"choices":[{"finish_reason":"length","message":{"content":"Пр"}}]}"#;
    let cut = server(&[("200 OK", cut)]);
    assert_eq!(
        run(&remote(Kind::OpenrouterChat, &cut.url)),
        Err(Error::Incomplete)
    );
}

#[test]
fn http_is_for_this_computer_and_private_addresses() {
    for url in [
        "http://127.0.0.1:19650/v1",
        "http://localhost/v1",
        "http://[::1]:80/v1",
        "http://192.168.1.5/v1",
        "http://10.0.0.2:8000/v1",
        "http://100.100.1.1/v1",
        "https://api.openai.com/v1",
    ] {
        assert!(target(url).is_ok(), "{url}");
    }
    for url in [
        "http://api.openai.com/v1",
        "http://8.8.8.8/v1",
        "http://nas.local/v1",
    ] {
        assert_eq!(target(url), Err(Address::Insecure), "{url}");
    }
    for url in [
        "",
        "ftp://127.0.0.1/",
        "http://127.0.0.1@evil.example/",
        "localhost:1",
    ] {
        assert_eq!(target(url), Err(Address::Invalid), "{url}");
    }
}

#[test]
fn subtitle_credits_are_dropped_only_on_their_own() {
    let trim = trim_credit_tail;
    assert_eq!(trim("Всё. Субтитры сделал DimaTorzok"), "Всё.");
    assert_eq!(trim("Продолжение следует..."), "");
    assert_eq!(trim("Да\nПродолжение  следует."), "Да");
    let kept = "Он сказал: продолжение следует";
    assert_eq!(trim(kept), kept);
}

#[test]
fn kwispr_settings_are_read_without_running_the_file() {
    let file = r#"# Kwispr
export KWISPR_BACKEND=openrouter-chat
KWISPR_API_URL="https://openrouter.ai/api/v1/chat/completions"
KWISPR_MODEL=google/gemini-2.5-flash # comment
KWISPR_API_KEY='sk-or-fake'
KWISPR_TRANSCRIPTION_PROMPT='Write it down.
Both lines.'
KWISPR_VOCABULARY=Kwispr,\ Codex
KWISPR_CHAT_MAX_TOKENS=8192
KWISPR_CHAT_ALLOW_EMPTY=1
KWISPR_LANGUAGE=
"#;
    let found = import::parse(file).unwrap();
    assert!(!found.enabled && !found.fallback);
    assert_eq!(found.kind, Kind::OpenrouterChat);
    assert_eq!(found.model, "google/gemini-2.5-flash");
    assert_eq!(found.api_key, "sk-or-fake");
    assert_eq!(found.chat_prompt, "Write it down.\nBoth lines.");
    assert_eq!(found.vocabulary, "Kwispr, Codex");
    assert_eq!((found.max_tokens, found.allow_empty), (8192, true));

    let old = import::parse("OPENAI_API_KEY=sk-fake\n").unwrap();
    assert_eq!(
        (old.url.as_str(), old.api_key.as_str()),
        (DEFAULT_URL, "sk-fake")
    );
    let local = import::parse(
        "KWISPR_API_URL=http://127.0.0.1:19650/v1/audio/transcriptions\nKWISPR_LOCAL_STT_CONFIGURED=1\n",
    )
    .unwrap();
    assert!(target(&local.url).unwrap().this_computer && local.is_local_stt());
    assert!(import::parse("KWISPR_SOUNDS=1\nKWISPR_API_KEY=sk-REPLACE_ME\n").is_none());
}

#[test]
fn the_key_stays_in_a_private_file_and_old_files_load() {
    use crate::config::{self, Config};
    use std::os::unix::fs::PermissionsExt as _;

    let path = std::env::temp_dir().join(format!("kwispr-remote-{}.toml", std::process::id()));
    std::fs::write(&path, "# mine\nhotkey = \"F9\"\n").unwrap();
    let old = Config::load(&path).unwrap();
    assert_eq!(old.remote, Remote::default());
    let mut new = old.clone();
    new.remote = remote(Kind::OpenrouterChat, "https://openrouter.ai/x");
    config::persist(&path, &old, &new).unwrap();
    assert_eq!(Config::load(&path).unwrap(), new);
    assert!(std::fs::read_to_string(&path).unwrap().contains("# mine"));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(!new.print().contains("sk-fake"));
    // Another setting changed afterwards keeps the table whole.
    let mut later = new.clone();
    later.fillers = false;
    config::persist(&path, &new, &later).unwrap();
    assert_eq!(Config::load(&path).unwrap(), later);
    std::fs::remove_file(path).unwrap();
}
