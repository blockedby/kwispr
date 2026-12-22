//! The user's own words, and the one path text takes after recognition: cleaned, then with
//! developer terms in Latin. Dictation, `--wav` and the check line of the window all use it.

use serde::{Deserialize, Serialize};
use text_cleanup::{Terms, UserTerm, clean};

use crate::config::Config;

/// One of the user's own words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnWord {
    /// What to write, verbatim.
    pub written: String,
    /// How the recognizer spells it; empty leaves that to be guessed from `written`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heard: Vec<String>,
}

impl OwnWord {
    fn term(&self) -> UserTerm {
        UserTerm {
            written: self.written.clone(),
            heard: self.heard.clone(),
        }
    }

    /// Nothing is listed and nothing can be guessed: only the capitals get restored.
    pub fn unguessable(&self) -> bool {
        self.heard.is_empty() && Terms::user_only(&[self.term()]).forms().is_empty()
    }
}

/// What turns recognized text into the text to paste. Building the terms takes about a
/// millisecond, so it is built when the settings change and not for every result.
pub struct Vocabulary {
    cleanup: text_cleanup::Config,
    english: bool,
    words: Vec<OwnWord>,
    terms: Terms,
}

impl Vocabulary {
    pub fn new(config: &Config) -> Self {
        let words: Vec<UserTerm> = config.words.iter().map(OwnWord::term).collect();
        Self {
            cleanup: config.cleanup(),
            english: config.english_terms,
            words: config.words.clone(),
            terms: if config.english_terms {
                Terms::with_user(&words)
            } else {
                Terms::user_only(&words)
            },
        }
    }

    pub fn built_from(&self, config: &Config) -> bool {
        self.cleanup == config.cleanup()
            && self.english == config.english_terms
            && self.words == config.words
    }

    /// `raw` is always the whole accumulated text.
    pub fn apply(&self, raw: &str) -> String {
        self.terms.apply(&clean(raw, &self.cleanup))
    }
}

/// Why a word of the editor cannot be saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Empty,
    NoLetters,
    Duplicate(String),
    /// A heard form without a letter or digit.
    BadForm(String),
    /// A heard form that already leads to another word.
    Taken {
        form: String,
        by: String,
    },
}

impl Problem {
    pub fn message(&self) -> String {
        match self {
            Self::Empty => "Напишите, как писать это слово.".into(),
            Self::NoLetters => "В слове нужна хотя бы одна буква или цифра.".into(),
            Self::Duplicate(word) => format!("Слово «{word}» уже есть в списке."),
            Self::BadForm(form) => format!("В варианте «{form}» нет букв."),
            Self::Taken { form, by } => format!("«{form}» уже слышится как «{by}»."),
        }
    }
}

/// Equal for spellings that the matcher takes for the same words.
fn key(text: &str) -> String {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The word the editor's two fields make, if it may stand in the list in place of the
/// entry `editing`. Heard forms are separated by commas or semicolons.
pub fn check(
    words: &[OwnWord],
    editing: Option<usize>,
    written: &str,
    heard: &str,
) -> Result<OwnWord, Problem> {
    let written = tidy(written);
    if written.is_empty() {
        return Err(Problem::Empty);
    }
    if !written.chars().any(char::is_alphanumeric) {
        return Err(Problem::NoLetters);
    }
    let others = || {
        words
            .iter()
            .enumerate()
            .filter(move |(i, _)| Some(*i) != editing)
            .map(|(_, word)| word)
    };
    // "C", "C++" and "C#" differ only in signs, so the written forms are compared whole.
    let folded = |s: &str| s.to_lowercase().replace('ё', "е");
    if let Some(same) = others().find(|w| folded(&w.written) == folded(&written)) {
        return Err(Problem::Duplicate(same.written.clone()));
    }
    let mut forms: Vec<String> = Vec::new();
    for form in heard.split([',', ';', '\n']).map(tidy) {
        if form.is_empty() {
            continue;
        }
        let k = key(&form);
        if k.is_empty() {
            return Err(Problem::BadForm(form));
        }
        if let Some(other) = others().find(|w| w.heard.iter().any(|h| key(h) == k)) {
            return Err(Problem::Taken {
                form,
                by: other.written.clone(),
            });
        }
        if !forms.iter().any(|f| key(f) == k) {
            forms.push(form);
        }
    }
    Ok(OwnWord {
        written,
        heard: forms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(written: &str, heard: &[&str]) -> OwnWord {
        OwnWord {
            written: written.into(),
            heard: heard.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn the_editor_refuses_empty_and_repeated_entries() {
        let words = [word("Vercel", &["версель"]), word("C++", &[])];
        assert_eq!(check(&words, None, "  ", "x"), Err(Problem::Empty));
        assert_eq!(check(&words, None, "—", ""), Err(Problem::NoLetters));
        assert_eq!(
            check(&words, None, "VERCEL", ""),
            Err(Problem::Duplicate("Vercel".into()))
        );
        assert!(check(&words, None, "C#", "").is_ok());
        assert_eq!(
            check(&words, None, "Versal", "Версель"),
            Err(Problem::Taken {
                form: "Версель".into(),
                by: "Vercel".into()
            })
        );
        assert_eq!(
            check(&words, None, "Kwispr", "!!"),
            Err(Problem::BadForm("!!".into()))
        );
        // An entry being edited does not clash with itself.
        assert_eq!(
            check(&words, Some(0), " Vercel ", "версель,  весел ; Весел,,"),
            Ok(word("Vercel", &["версель", "весел"]))
        );
    }

    #[test]
    fn the_switch_keeps_the_users_words() {
        let mut config = Config {
            words: vec![word("Kwispr", &["квиспер"])],
            ..Config::default()
        };
        let raw = "открой пул реквест в квиспер";
        let on = Vocabulary::new(&config);
        assert_eq!(on.apply(raw), "открой pull request в Kwispr");
        config.english_terms = false;
        assert!(!on.built_from(&config));
        assert_eq!(
            Vocabulary::new(&config).apply(raw),
            "открой пул реквест в Kwispr"
        );
    }

    #[test]
    fn a_word_without_a_form_is_told_apart() {
        assert!(word("Ядро", &[]).unguessable());
        assert!(!word("Ядро", &["ведро"]).unguessable());
        assert!(!word("Vercel", &[]).unguessable());
    }

    /// `cargo test --release -- --ignored --nocapture long_dictation`
    #[test]
    #[ignore = "a measurement"]
    fn long_dictation() {
        let sentence = "Ну, короче, открой пул реквест на гитхабе и проверь бэкенд перед деплоем. ";
        let words = (0..50)
            .map(|i| word(&format!("Product{i}x"), &[]))
            .collect();
        let config = Config {
            words,
            ..Config::default()
        };
        let start = std::time::Instant::now();
        let vocabulary = Vocabulary::new(&config);
        println!("build with 50 words: {:?}", start.elapsed());
        for repeats in [10, 70, 140] {
            let raw = sentence.repeat(repeats);
            let start = std::time::Instant::now();
            for _ in 0..50 {
                std::hint::black_box(vocabulary.apply(std::hint::black_box(&raw)));
            }
            let whole = start.elapsed() / 50;
            let start = std::time::Instant::now();
            for _ in 0..50 {
                std::hint::black_box(clean(std::hint::black_box(&raw), &config.cleanup()));
            }
            println!(
                "{} chars: clean+terms {whole:?}, clean alone {:?}",
                raw.chars().count(),
                start.elapsed() / 50
            );
        }
    }
}
