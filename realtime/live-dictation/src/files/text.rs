//! Timed words as readable text: phrases, paragraphs, subtitles, and the files a finished
//! result is saved to. Cleanup and the user's words change the text of a phrase and never
//! its times.

use std::{
    fs::{self, File},
    io::{self, Write as _},
    ops::Range,
    path::{Path, PathBuf},
};

use speech_core::Word;

use crate::words::Vocabulary;

/// A sentence or a part of one; a subtitle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phrase {
    pub start_ms: u64,
    pub end_ms: u64,
    /// As recognized.
    pub text: String,
    /// Who says it, once speakers are told apart.
    pub speaker: Option<u32>,
}

/// A pause that ends a phrase, and one that ends a paragraph after a whole sentence.
const PHRASE_PAUSE: u64 = 800;
const PARAGRAPH_PAUSE: u64 = 2_000;
/// So long a silence ends one even in the middle of a sentence.
const LONG_PAUSE: u64 = 5_000;
/// Two lines of subtitles, and how long they may stay.
const PHRASE_CHARS: usize = 84;
const PHRASE_MS: u64 = 7_000;
/// A paragraph ends with the first sentence past this, and in any case at twice it.
const PARAGRAPH_CHARS: usize = 420;

fn ends_sentence(text: &str) -> bool {
    text.trim_end_matches(['»', '"', ')'])
        .ends_with(['.', '!', '?', '…'])
}

/// Adds words to the phrases collected so far.
pub fn extend(phrases: &mut Vec<Phrase>, words: &[Word]) {
    extend_speaking(phrases, words, &[]);
}

/// The same with the speaker of every word, as `speakers::assign` tells them: a phrase is
/// one person's.
pub fn extend_speaking(phrases: &mut Vec<Phrase>, words: &[Word], speakers: &[Option<u32>]) {
    let speakers = speakers.iter().copied().chain(std::iter::repeat(None));
    for (word, speaker) in words
        .iter()
        .zip(speakers)
        .filter(|(w, _)| !w.text.is_empty())
    {
        match phrases.last_mut() {
            Some(last)
                if last.speaker == speaker
                    && !ends_sentence(&last.text)
                    && word.start_ms.saturating_sub(last.end_ms) < PHRASE_PAUSE
                    && last.text.chars().count() + word.text.chars().count() < PHRASE_CHARS
                    && word.end_ms.saturating_sub(last.start_ms) <= PHRASE_MS =>
            {
                last.text.push(' ');
                last.text.push_str(&word.text);
                last.end_ms = last.end_ms.max(word.end_ms);
            }
            _ => phrases.push(Phrase {
                start_ms: word.start_ms,
                end_ms: word.end_ms,
                text: word.text.clone(),
                speaker,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paragraph {
    pub start_ms: u64,
    pub speaker: Option<u32>,
    pub text: String,
    /// The phrases it is made of.
    pub phrases: Range<usize>,
}

/// What speaker `number` is called: the typed name, or their number.
pub fn label(names: &[String], number: u32) -> String {
    match names.get(number.saturating_sub(1) as usize) {
        Some(name) if !name.is_empty() => name.clone(),
        _ => format!("Говорящий {number}"),
    }
}

fn cleaned<'a>(
    phrases: &'a [Phrase],
    vocabulary: &'a Vocabulary,
) -> impl Iterator<Item = (usize, &'a Phrase, String)> {
    phrases.iter().enumerate().filter_map(|(index, phrase)| {
        let text = vocabulary.apply(&phrase.text).trim().to_owned();
        text.chars()
            .any(char::is_alphanumeric)
            .then_some((index, phrase, text))
    })
}

pub fn paragraphs(phrases: &[Phrase], vocabulary: &Vocabulary) -> Vec<Paragraph> {
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut end = 0;
    for (index, phrase, text) in cleaned(phrases, vocabulary) {
        let next = paragraphs.last().is_none_or(|p| {
            let length = p.text.chars().count();
            let pause = phrase.start_ms.saturating_sub(end);
            p.speaker != phrase.speaker
                || pause >= LONG_PAUSE
                || pause >= PARAGRAPH_PAUSE && ends_sentence(&p.text)
                || length >= PARAGRAPH_CHARS && ends_sentence(&p.text)
                || length >= PARAGRAPH_CHARS * 2
        });
        end = phrase.end_ms;
        match paragraphs.last_mut() {
            Some(last) if !next => {
                last.text.push(' ');
                last.text.push_str(&text);
                last.phrases.end = index + 1;
            }
            _ => paragraphs.push(Paragraph {
                start_ms: phrase.start_ms,
                speaker: phrase.speaker,
                text,
                phrases: index..index + 1,
            }),
        }
    }
    paragraphs
}

/// `1:02:03`, or `02:03` within the first hour.
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{:02}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Txt,
    Markdown,
    Srt,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Txt => "txt",
            Self::Markdown => "md",
            Self::Srt => "srt",
        }
    }
}

pub fn plain(
    phrases: &[Phrase],
    names: &[String],
    vocabulary: &Vocabulary,
    stamps: bool,
) -> String {
    let mut out: Vec<String> = Vec::new();
    for p in paragraphs(phrases, vocabulary) {
        let text = match p.speaker {
            Some(speaker) => format!("{}: {}", label(names, speaker), p.text),
            None => p.text,
        };
        out.push(if stamps {
            format!("[{}] {text}", clock(p.start_ms))
        } else {
            text
        });
    }
    out.join("\n\n")
}

fn srt_time(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn srt(phrases: &[Phrase], names: &[String], vocabulary: &Vocabulary) -> String {
    cleaned(phrases, vocabulary)
        .enumerate()
        .map(|(i, (_, p, text))| {
            let text = match p.speaker {
                Some(speaker) => format!("{}: {text}", label(names, speaker)),
                None => text,
            };
            format!(
                "{}\n{} --> {}\n{text}\n\n",
                i + 1,
                srt_time(p.start_ms),
                // A subtitle of no length is never shown.
                srt_time(p.end_ms.max(p.start_ms + 200)),
            )
        })
        .collect()
}

pub fn render(
    format: Format,
    title: &str,
    phrases: &[Phrase],
    names: &[String],
    vocabulary: &Vocabulary,
    stamps: bool,
) -> String {
    match format {
        Format::Txt => plain(phrases, names, vocabulary, stamps) + "\n",
        Format::Markdown => {
            let mut out = format!("# {title}\n");
            for p in paragraphs(phrases, vocabulary) {
                out.push('\n');
                if stamps {
                    out.push_str(&format!("**{}** ", clock(p.start_ms)));
                }
                if let Some(speaker) = p.speaker {
                    out.push_str(&format!("**{}:** ", label(names, speaker)));
                }
                out.push_str(&p.text);
                out.push('\n');
            }
            out
        }
        Format::Srt => srt(phrases, names, vocabulary),
    }
}

fn json(title: &str, model: &str, phrases: &[Phrase], names: &[String]) -> String {
    let segments: Vec<_> = phrases
        .iter()
        .map(|p| {
            let mut segment = serde_json::json!({
                "start_ms": p.start_ms,
                "end_ms": p.end_ms,
                "speaker": p.speaker,
                "text": p.text,
            });
            if let Some(speaker) = p.speaker {
                segment["speaker_name"] = label(names, speaker).into();
            }
            segment
        })
        .collect();
    serde_json::json!({"source": title, "model": model, "segments": segments}).to_string()
}

/// The XDG documents folder.
pub fn documents(home: &Path, config_home: &Path) -> PathBuf {
    let dirs = fs::read_to_string(config_home.join("user-dirs.dirs")).unwrap_or_default();
    dirs.lines()
        .find_map(|line| line.trim().strip_prefix("XDG_DOCUMENTS_DIR="))
        .map(|value| value.trim_matches('"'))
        .map(|value| match value.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(value),
        })
        // The folder switched off is written as the home itself.
        .filter(|path| path.is_absolute() && path != home)
        .unwrap_or_else(|| home.join("Documents"))
}

/// `name`, or `name (2)` and so on, whichever `create` finds free.
fn free<T>(
    parent: &Path,
    name: &str,
    extension: &str,
    create: impl Fn(&Path) -> io::Result<T>,
) -> io::Result<(PathBuf, T)> {
    for number in 1..1000 {
        let mut file = name.to_owned();
        if number > 1 {
            file.push_str(&format!(" ({number})"));
        }
        if !extension.is_empty() {
            file.push('.');
            file.push_str(extension);
        }
        let path = parent.join(file);
        match create(&path) {
            Ok(made) => return Ok((path, made)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// A result read back from its `transcript.json`.
pub struct Saved {
    pub title: String,
    pub model: String,
    pub phrases: Vec<Phrase>,
    pub names: Vec<String>,
    /// The files beside it, as they were written if nobody changed them.
    pub written: Vec<Written>,
}

/// `None` if this is not a result of ours.
pub fn load(path: &Path, vocabulary: &Vocabulary) -> Option<Saved> {
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let mut names: Vec<String> = Vec::new();
    let mut phrases = Vec::new();
    for segment in value["segments"].as_array()? {
        // Far more people than any recording has: a broken file.
        let speaker = segment["speaker"]
            .as_u64()
            .filter(|&s| (1..=999).contains(&s));
        let speaker = speaker.map(|s| s as u32);
        if let (Some(number), Some(name)) = (speaker, segment["speaker_name"].as_str())
            && name != label(&[], number)
        {
            names.resize(names.len().max(number as usize), String::new());
            names[number as usize - 1] = name.into();
        }
        phrases.push(Phrase {
            start_ms: segment["start_ms"].as_u64()?,
            end_ms: segment["end_ms"].as_u64()?,
            text: segment["text"].as_str()?.into(),
            speaker,
        });
    }
    let title = value["source"].as_str()?.to_owned();
    let model = value["model"].as_str()?.to_owned();
    let folder = path.parent()?;
    let written = outputs(&title, &model, &phrases, &names, vocabulary)
        .into_iter()
        .map(|(name, content)| Written {
            path: if name.ends_with(".json") {
                path.to_owned()
            } else {
                folder.join(name)
            },
            content,
        })
        .collect();
    Some(Saved {
        title,
        model,
        phrases,
        names,
        written,
    })
}

/// Writes a new file at `wanted` or beside it; nothing that exists is replaced.
pub fn write_new(wanted: &Path, content: &str) -> io::Result<PathBuf> {
    let parent = wanted.parent().unwrap_or(Path::new("."));
    let lossy = |part: Option<&std::ffi::OsStr>| {
        part.map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let (path, mut file) = free(
        parent,
        &lossy(wanted.file_stem()),
        &lossy(wanted.extension()),
        |path| File::create_new(path),
    )?;
    if let Err(error) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.flush())
    {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

/// A file written for a result, and what was put into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    content: String,
}

/// The files of a result, in the order `Written` keeps them.
fn outputs(
    title: &str,
    model: &str,
    phrases: &[Phrase],
    names: &[String],
    vocabulary: &Vocabulary,
) -> [(&'static str, String); 4] {
    let render = |format, stamps| render(format, title, phrases, names, vocabulary, stamps);
    [
        ("transcript.txt", render(Format::Txt, false)),
        ("transcript.md", render(Format::Markdown, true)),
        ("transcript.srt", render(Format::Srt, false)),
        ("transcript.json", json(title, model, phrases, names)),
    ]
}

/// Saves a finished result into a folder of its own under `root`.
pub fn save(
    root: &Path,
    title: &str,
    model: &str,
    phrases: &[Phrase],
    names: &[String],
    vocabulary: &Vocabulary,
) -> io::Result<(PathBuf, Vec<Written>)> {
    fs::create_dir_all(root)?;
    let stem = Path::new(title)
        .file_stem()
        .map_or_else(|| title.into(), |s| s.to_string_lossy().into_owned());
    // Room for the number within the limit of a file name.
    let mut stem: String = stem.chars().take(100).collect();
    if stem.trim_matches('.').is_empty() {
        stem = "Запись".into();
    }
    let (folder, ()) = free(root, &stem, "", |path| fs::create_dir(path))?;
    let mut written = Vec::new();
    for (name, content) in outputs(title, model, phrases, names, vocabulary) {
        let path = write_new(&folder.join(name), &content)?;
        written.push(Written { path, content });
    }
    Ok((folder, written))
}

/// Brings the files of `save` up to date. One that was changed since is left as it is and
/// the new text goes beside it; one that was taken away stays away.
pub fn rewrite(
    written: &mut [Written],
    title: &str,
    model: &str,
    phrases: &[Phrase],
    names: &[String],
    vocabulary: &Vocabulary,
) -> io::Result<()> {
    let new = outputs(title, model, phrases, names, vocabulary);
    for (file, (_, content)) in written.iter_mut().zip(new) {
        if content == file.content {
            continue;
        }
        match fs::read(&file.path) {
            Ok(found) if found == file.content.as_bytes() => {
                // Whole or not at all.
                let beside = write_new(&file.path.with_extension("new"), &content)?;
                fs::rename(beside, &file.path)?;
            }
            Ok(_) => file.path = write_new(&file.path, &content)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        file.content = content;
    }
    Ok(())
}

pub fn save_message(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => "Нет места для результата: освободите диск.".into(),
        Some(libc::EACCES | libc::EPERM | libc::EROFS) => {
            "Нет прав на запись в папку результата.".into()
        }
        _ => format!("Не удалось сохранить результат ({error})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn word(start_ms: u64, end_ms: u64, text: &str) -> Word {
        Word {
            text: text.into(),
            start_ms,
            end_ms,
        }
    }

    fn sample() -> Vec<Phrase> {
        let mut phrases = Vec::new();
        extend(
            &mut phrases,
            &[
                word(120, 200, "Ну,"),
                word(200, 400, "короче,"),
                word(400, 900, "привет."),
                word(1_000, 1_300, "Это"),
                word(1_300, 1_800, "проверка."),
            ],
        );
        extend(&mut phrases, &[word(3_723_004, 3_723_004, "Конец")]);
        phrases
    }

    #[test]
    fn subtitles_keep_their_times_when_fillers_go() {
        let vocabulary = Vocabulary::new(&Config {
            fillers: true,
            ..Config::default()
        });
        let srt = render(Format::Srt, "a", &sample(), &[], &vocabulary, false);
        assert!(
            srt.starts_with("1\n00:00:00,120 --> 00:00:00,900\nПривет."),
            "{srt}"
        );
        assert!(srt.contains("3\n01:02:03,004 --> 01:02:03,204\nКонец\n\n"));
        let text = plain(&sample(), &[], &vocabulary, true);
        assert_eq!(text, "[00:00] Привет. Это проверка.\n\n[1:02:03] Конец");
    }

    #[test]
    fn a_change_of_speaker_ends_a_phrase_and_a_paragraph() {
        let mut phrases = Vec::new();
        extend_speaking(
            &mut phrases,
            &[
                word(0, 200, "а"),
                word(200, 400, "потом"),
                word(400, 600, "нет"),
            ],
            &[Some(1), Some(1), Some(2)],
        );
        let said: Vec<_> = phrases
            .iter()
            .map(|p| (p.speaker, p.text.as_str()))
            .collect();
        assert_eq!(said, [(Some(1), "а потом"), (Some(2), "нет")]);
        let paragraphs = paragraphs(&phrases, &Vocabulary::new(&Config::default()));
        assert_eq!(paragraphs.len(), 2);
        assert_eq!(paragraphs[1].speaker, Some(2));
    }

    #[test]
    fn every_format_names_the_speakers() {
        let vocabulary = Vocabulary::new(&Config::default());
        let mut phrases = Vec::new();
        extend_speaking(
            &mut phrases,
            &[word(0, 200, "Да."), word(1_000, 1_200, "Нет.")],
            &[Some(1), Some(2)],
        );
        let names = ["Катя".to_owned()];
        let of = |format| render(format, "a", &phrases, &names, &vocabulary, false);
        assert_eq!(of(Format::Txt), "Катя: Да.\n\nГоворящий 2: Нет.\n");
        assert_eq!(
            of(Format::Markdown),
            "# a\n\n**Катя:** Да.\n\n**Говорящий 2:** Нет.\n"
        );
        assert!(of(Format::Srt).contains("\nКатя: Да.\n\n2\n"));
        assert!(json("a", "m", &phrases, &names).contains(r#""speaker_name":"Катя""#));
        assert!(!json("a", "m", &sample(), &names).contains("speaker_name"));
    }

    #[test]
    fn only_untouched_files_are_rewritten() {
        let root = std::env::temp_dir().join(format!("kwispr-rewrite-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let vocabulary = Vocabulary::new(&Config::default());
        let mut phrases = Vec::new();
        extend_speaking(&mut phrases, &[word(0, 200, "Да.")], &[Some(1)]);
        let (folder, mut written) = save(&root, "a.ogg", "m", &phrases, &[], &vocabulary).unwrap();
        fs::write(folder.join("transcript.md"), "мои правки").unwrap();
        fs::remove_file(folder.join("transcript.srt")).unwrap();
        fs::write(folder.join("other.txt"), "чужой").unwrap();
        let names = ["Катя".to_owned()];
        rewrite(&mut written, "a.ogg", "m", &phrases, &names, &vocabulary).unwrap();
        let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
        assert_eq!(read("transcript.txt"), "Катя: Да.\n");
        assert_eq!(read("transcript.md"), "мои правки");
        assert!(read("transcript (2).md").contains("Катя"));
        assert!(!folder.join("transcript.srt").exists());
        assert_eq!(read("other.txt"), "чужой");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 5);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nothing_is_overwritten() {
        let root = std::env::temp_dir().join(format!("kwispr-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let vocabulary = Vocabulary::new(&Config::default());
        let (first, _) = save(&root, "call.mkv", "m", &sample(), &[], &vocabulary).unwrap();
        let (second, _) = save(&root, "call.ogg", "m", &sample(), &[], &vocabulary).unwrap();
        assert_eq!(first, root.join("call"));
        assert_eq!(second, root.join("call (2)"));
        let taken = first.join("transcript.txt");
        let beside = write_new(&taken, "новое").unwrap();
        assert_eq!(beside, first.join("transcript (2).txt"));
        assert_ne!(fs::read_to_string(taken).unwrap(), "новое");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_documents_folder_follows_xdg() {
        let dir = std::env::temp_dir().join(format!("kwispr-xdg-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let home = Path::new("/home/u");
        assert_eq!(documents(home, &dir), home.join("Documents"));
        fs::write(
            dir.join("user-dirs.dirs"),
            "XDG_DOCUMENTS_DIR=\"$HOME/Документы\"\n",
        )
        .unwrap();
        assert_eq!(documents(home, &dir), home.join("Документы"));
        fs::remove_dir_all(dir).unwrap();
    }
}
