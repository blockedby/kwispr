//! Takes over the API settings of the older Kwispr from its `config.env`. The file is only
//! read, never run as a script, and nothing leaves it until the user asks.

use std::{collections::HashMap, path::PathBuf};

use super::{DEFAULT_URL, Kind, Remote};

pub fn path() -> PathBuf {
    std::env::var_os("KWISPR_CONFIG_FILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::config_home().join("kwispr/config.env"))
}

/// The assignments of a shell file, with its quoting and without expansion.
fn assignments(text: &str) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let mut chars = text.chars().peekable();
    while chars.peek().is_some() {
        // One statement: words until an unquoted end of line.
        let mut words = vec![String::new()];
        while let Some(c) = chars.next() {
            let word = words.last_mut().expect("never empty");
            match c {
                '\n' | ';' => break,
                ' ' | '\t' | '\r' => {
                    if !word.is_empty() {
                        words.push(String::new());
                    }
                }
                '#' if word.is_empty() => {
                    for c in chars.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                    break;
                }
                '\'' => {
                    for c in chars.by_ref() {
                        if c == '\'' {
                            break;
                        }
                        word.push(c);
                    }
                }
                '$' if chars.peek() == Some(&'\'') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        match c {
                            '\'' => break,
                            '\\' => word.extend(chars.next().map(|c| match c {
                                'n' => '\n',
                                't' => '\t',
                                'r' => '\r',
                                other => other,
                            })),
                            c => word.push(c),
                        }
                    }
                }
                '"' => {
                    while let Some(c) = chars.next() {
                        match c {
                            '"' => break,
                            '\\' => match chars.next() {
                                Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                                Some('\n') | None => {}
                                Some(c) => word.extend(['\\', c]),
                            },
                            c => word.push(c),
                        }
                    }
                }
                '\\' => word.extend(chars.next().filter(|c| *c != '\n')),
                c => word.push(c),
            }
        }
        for word in words.iter().filter(|w| *w != "export") {
            if let Some((name, value)) = word.split_once('=') {
                found.insert(name.to_owned(), value.to_owned());
            }
        }
    }
    found
}

/// The settings of such a file, switched off; `None` if it says nothing about an API.
pub fn parse(text: &str) -> Option<Remote> {
    let values = assignments(text);
    let get = |name: &str| values.get(name).filter(|v| !v.is_empty()).cloned();
    let key = get("KWISPR_API_KEY")
        .or_else(|| get("OPENAI_API_KEY"))
        .filter(|k| k != "sk-REPLACE_ME");
    if key.is_none() && get("KWISPR_API_URL").is_none() && get("KWISPR_BACKEND").is_none() {
        return None;
    }
    let kind = match get("KWISPR_BACKEND").as_deref() {
        Some("openrouter-chat") => Kind::OpenrouterChat,
        Some("openai-transcriptions") | None => Kind::OpenaiTranscriptions,
        Some(_) => return None,
    };
    let on = |name: &str| get(name).as_deref() == Some("1");
    let text = |name: &str| get(name).unwrap_or_default();
    Some(Remote {
        enabled: false,
        fallback: false,
        kind,
        url: get("KWISPR_API_URL").unwrap_or_else(|| DEFAULT_URL.into()),
        model: get("KWISPR_MODEL").unwrap_or_else(|| "whisper-1".into()),
        api_key: key.unwrap_or_default(),
        language: text("KWISPR_LANGUAGE"),
        whisper_prompt: text("KWISPR_WHISPER_PROMPT"),
        chat_prompt: text("KWISPR_TRANSCRIPTION_PROMPT"),
        vocabulary: text("KWISPR_VOCABULARY"),
        max_tokens: get("KWISPR_CHAT_MAX_TOKENS")
            .and_then(|v| v.parse().ok())
            .filter(|n| *n <= 32768)
            .unwrap_or(0),
        reasoning_effort: text("KWISPR_CHAT_REASONING_EFFORT"),
        allow_empty: on("KWISPR_CHAT_ALLOW_EMPTY"),
        http_referer: text("KWISPR_HTTP_REFERER"),
        app_title: text("KWISPR_APP_TITLE"),
        max_attempts: get("KWISPR_STT_MAX_ATTEMPTS")
            .and_then(|v| v.parse().ok())
            .filter(|n| (1..=5).contains(n))
            .unwrap_or(3),
        local_stt: on("KWISPR_LOCAL_STT_CONFIGURED"),
        preserve_audio_tail: on("KWISPR_PRESERVE_AUDIO_TAIL"),
        allowed_languages: text("KWISPR_WHISPER_ALLOWED_LANGUAGES")
            .to_lowercase()
            .replace(' ', ""),
    })
}

/// What Kwispr has to offer now.
pub fn read() -> Option<Remote> {
    parse(&std::fs::read_to_string(path()).ok()?)
}
