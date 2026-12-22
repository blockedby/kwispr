//! Writes spoken English developer terms in Latin: "пул реквест" -> "pull request".

mod builtin;
mod guess;

use std::collections::HashMap;
use std::sync::Arc;

/// A user's own term.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserTerm {
    /// What to write, verbatim.
    pub written: String,
    /// How the recognizer spells it. Empty: guessed from `written`.
    pub heard: Vec<String>,
}

#[derive(Debug)]
struct Entry {
    written: Arc<str>,
    /// Capitalise at the start of a sentence.
    common: bool,
    /// The text already is `written`, possibly in another case.
    identity: bool,
    /// Character offsets in the key where the text may have a space or hyphen.
    splits: Vec<usize>,
    /// If not empty, the next word must be one of these.
    followed_by: Arc<[String]>,
    /// If not empty, the previous word must be one of these.
    preceded_by: Arc<[String]>,
}

#[derive(Debug, Default)]
struct Table {
    /// Folded form without separators. The first matching entry wins.
    entries: HashMap<String, Vec<Entry>>,
    /// The most words one form spans.
    longest: usize,
}

/// A term vocabulary. Immutable; cloning is cheap.
#[derive(Clone, Debug)]
pub struct Terms {
    table: Arc<Table>,
}

fn fold_char(c: char) -> impl Iterator<Item = char> {
    c.to_lowercase().map(|c| if c == 'ё' { 'е' } else { c })
}

fn fold(s: &str) -> String {
    s.chars().flat_map(fold_char).collect()
}

fn is_word(c: char) -> bool {
    // Combining marks (stress) belong to their word.
    c.is_alphanumeric() || ('\u{300}'..='\u{36f}').contains(&c)
}

/// Case forms of a Russian noun, as `(form, is plural)`.
fn decline(noun: &str, imperative_plural: bool) -> Vec<(String, bool)> {
    let mut chars = noun.chars();
    let Some(last) = chars.next_back() else {
        return Vec::new();
    };
    let stem = chars.as_str();
    let mut out = vec![(noun.to_owned(), false)];
    let mut add = |base: &str, singular: &[&str], plural: &[&str]| {
        out.extend(singular.iter().map(|e| (format!("{base}{e}"), false)));
        out.extend(plural.iter().map(|e| (format!("{base}{e}"), true)));
    };
    match last {
        'й' => add(
            stem,
            &["я", "ю", "ем", "е"],
            &["и", "ев", "ям", "ями", "ях"],
        ),
        'а' => add(stem, &["ы", "е", "у", "ой"], &["ам", "ами", "ах"]),
        'ж' | 'ш' | 'ч' | 'щ' => {
            add(
                noun,
                &["а", "у", "ем", "ом", "е"],
                &["ей", "ам", "ами", "ах"],
            );
            if imperative_plural {
                add(noun, &[], &["и"]);
            }
        }
        'к' | 'г' | 'х' => add(
            noun,
            &["а", "у", "ом", "е"],
            &["и", "ов", "ам", "ами", "ах"],
        ),
        'б' | 'в' | 'д' | 'з' | 'л' | 'м' | 'н' | 'п' | 'р' | 'с' | 'т' | 'ф' | 'ц' => {
            add(
                noun,
                &["а", "у", "ом", "е"],
                &["ы", "ов", "ам", "ами", "ах"],
            );
        }
        _ => {}
    }
    out
}

impl Table {
    /// Adds a form given as folded parts.
    fn add(&mut self, parts: &[&str], entry: impl FnOnce(Vec<usize>) -> Entry, user: bool) {
        let mut key = String::new();
        let mut splits = Vec::new();
        let mut len = 0;
        for part in parts {
            if len > 0 {
                splits.push(len);
            }
            len += part.chars().count();
            key.push_str(part);
        }
        if key.is_empty() {
            return;
        }
        self.longest = self.longest.max(parts.len());
        let entry = entry(splits);
        let list = self.entries.entry(key).or_default();
        if user {
            // The user's entry replaces the builtin ones.
            list.clear();
            list.push(entry);
        } else if let Some(old) = list.iter_mut().find(|e| {
            e.written == entry.written
                && e.followed_by == entry.followed_by
                && e.preceded_by == entry.preceded_by
        }) {
            old.splits.extend(entry.splits);
        } else {
            list.push(entry);
        }
    }

    fn add_identity(&mut self, written: &str, user: bool) {
        let folded = fold(written);
        let parts: Vec<&str> = folded
            .split(|c| !is_word(c))
            .filter(|p| !p.is_empty())
            .collect();
        let written: Arc<str> = written.into();
        self.add(
            &parts,
            |splits| Entry {
                written,
                common: false,
                identity: true,
                splits,
                followed_by: Arc::from([]),
                preceded_by: Arc::from([]),
            },
            user,
        );
    }

    fn add_builtin(&mut self) {
        for &(written, spoken) in builtin::TERMS {
            let (lower_name, written) = match written.strip_prefix('=') {
                Some(w) => (true, w),
                None => (false, written),
            };
            let common = !lower_name && !written.chars().any(char::is_uppercase);
            let (singular, plural) = match written.split_once(',') {
                Some((s, p)) => (s.to_owned(), p.to_owned()),
                None if common => (written.to_owned(), format!("{written}s")),
                None => (written.to_owned(), written.to_owned()),
            };
            let (singular, plural): (Arc<str>, Arc<str>) = (singular.into(), plural.into());
            for form in spoken.split(';') {
                let (before, form) = form.split_once('<').unwrap_or(("", form));
                let (form, after) = form.split_once('>').unwrap_or((form, ""));
                let context = |list: &str| -> Arc<[String]> {
                    list.trim()
                        .split('|')
                        .filter(|w| !w.is_empty())
                        .map(fold)
                        .collect()
                };
                let (preceded_by, followed_by) = (context(before), context(after));
                let form = fold(form.trim());
                let (form, declined, imperative) =
                    match (form.strip_suffix('*'), form.strip_suffix('!')) {
                        (Some(f), _) => (f, true, true),
                        (_, Some(f)) => (f, true, false),
                        _ => (form.as_str(), false, false),
                    };
                let mut heads: Vec<Vec<&str>> = vec![Vec::new()];
                for part in form.split(' ') {
                    heads = heads
                        .iter()
                        .flat_map(|head| {
                            part.split('|').map(move |alt| {
                                let mut next = head.clone();
                                next.push(alt);
                                next
                            })
                        })
                        .collect();
                }
                for mut parts in heads {
                    let Some(last) = parts.pop() else { continue };
                    let cases = if declined {
                        decline(last, imperative)
                    } else {
                        vec![(last.to_owned(), false)]
                    };
                    for (case, is_plural) in cases {
                        let mut all = parts.clone();
                        all.push(&case);
                        let written = if is_plural { &plural } else { &singular };
                        self.add(
                            &all,
                            |splits| Entry {
                                written: written.clone(),
                                common,
                                identity: false,
                                splits,
                                followed_by: followed_by.clone(),
                                preceded_by: preceded_by.clone(),
                            },
                            false,
                        );
                    }
                }
            }
        }
        for name in builtin::CASE {
            self.add_identity(name, false);
        }
    }

    fn add_user(&mut self, terms: &[UserTerm]) {
        for term in terms {
            let written: Arc<str> = term.written.trim().into();
            if written.is_empty() {
                continue;
            }
            let guessed = term.heard.is_empty();
            let forms = if guessed {
                guess::guess(&written)
            } else {
                term.heard.clone()
            };
            for form in &forms {
                let folded = fold(form);
                let mut parts: Vec<&str> = folded
                    .split(|c| !is_word(c))
                    .filter(|p| !p.is_empty())
                    .collect();
                let Some(last) = parts.pop() else { continue };
                let inflect = !(parts.is_empty() && builtin::ORDINARY.contains(&last))
                    && last.chars().count() >= 4;
                let cases = if inflect {
                    decline(last, false)
                } else {
                    vec![(last.to_owned(), false)]
                };
                for (i, (case, _)) in cases.iter().enumerate() {
                    // An ending must not turn a guess into an ordinary word.
                    if guessed && i > 0 && parts.is_empty() && guess::is_common_word(case) {
                        continue;
                    }
                    let mut all = parts.clone();
                    all.push(case);
                    // A guess or an added ending never overrides another
                    // entry: only what the user listed does.
                    let explicit = !guessed && i == 0;
                    let key: String = all.concat();
                    if !explicit && !guessed && self.entries.contains_key(&key) {
                        continue;
                    }
                    let written = written.clone();
                    self.add(
                        &all,
                        |splits| Entry {
                            written,
                            common: false,
                            identity: false,
                            splits,
                            followed_by: Arc::from([]),
                            preceded_by: Arc::from([]),
                        },
                        true,
                    );
                }
            }
            self.add_identity(&written, true);
        }
    }
}

/// A run of letters and digits.
struct Word {
    start: usize,
    end: usize,
    folded: String,
    /// Part of a URL, path, address or code.
    protected: bool,
}

/// Whether a whitespace-free chunk looks like a URL, path, address or code.
fn is_code(chunk: &str) -> bool {
    let body = chunk
        .trim_start_matches(|c| "«“„\"'([{—–".contains(c))
        .trim_end_matches(|c| ".,!?;:…»”“\"')]}—–".contains(c));
    if body.contains([
        '/', '\\', '@', '_', '=', '<', '>', '#', '$', '|', '~', '{', '}', '*', '+', '&', '%', '^',
    ]) {
        return true;
    }
    let mut chars = body.chars();
    let first = chars.next();
    // "--flag", ".env"
    if matches!(first, Some('-' | '.'))
        && body
            .chars()
            .find(|&c| c != '-' && c != '.')
            .is_some_and(is_word)
    {
        return true;
    }
    let all: Vec<char> = body.chars().collect();
    all.windows(3)
        .any(|w| matches!(w[1], '.' | ':') && is_word(w[0]) && is_word(w[2]))
}

fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut in_backticks = false;
    let mut offset = 0;
    for piece in text.split_inclusive(char::is_whitespace) {
        let chunk = piece.trim_end_matches(char::is_whitespace);
        let code = is_code(chunk) || chunk.contains('`');
        let mut start = None;
        for (i, c) in chunk.char_indices().chain([(chunk.len(), ' ')]) {
            if is_word(c) {
                start.get_or_insert(i);
                continue;
            }
            if let Some(s) = start.take() {
                out.push(Word {
                    start: offset + s,
                    end: offset + i,
                    folded: fold(&chunk[s..i]),
                    protected: code || in_backticks,
                });
            }
            if c == '`' {
                in_backticks = !in_backticks;
            }
        }
        offset += piece.len();
    }
    out
}

/// Whether two words may be parts of one term.
fn joinable(between: &str) -> bool {
    matches!(between, "-" | "‐" | "‑")
        || (!between.is_empty()
            && between
                .chars()
                .all(|c| c.is_whitespace() && !"\n\r\u{2028}\u{2029}".contains(c)))
}

fn starts_sentence(before: &str) -> bool {
    let rest = before
        .trim_end_matches(|c: char| (c.is_whitespace() && c != '\n') || "«“„\"'([{—–-".contains(c));
    rest.is_empty() || rest.ends_with(['.', '!', '?', '…', '\n'])
}

/// "деплой" is also an imperative: "деплой это", "не деплой".
fn is_imperative(words: &[Word], i: usize) -> bool {
    const OBJECTS: &[&str] = &[
        "это",
        "его",
        "ее",
        "их",
        "все",
        "мне",
        "нам",
        "сразу",
        "туда",
        "сюда",
    ];
    words[i].folded == "деплой"
        && (words
            .get(i + 1)
            .is_some_and(|w| OBJECTS.contains(&w.folded.as_str()))
            || (i > 0 && words[i - 1].folded == "не"))
}

/// "деплой войск" is military.
fn is_troop_deployment(words: &[Word], i: usize) -> bool {
    const TROOPS: &[&str] = &[
        "войск",
        "войска",
        "сил",
        "десанта",
        "армии",
        "бригады",
        "контингента",
        "ракет",
    ];
    ["деплой", "деплоя", "деплою", "деплоем", "деплое", "деплои"]
        .contains(&words[i].folded.as_str())
        && words
            .get(i + 1)
            .is_some_and(|w| TROOPS.contains(&w.folded.as_str()))
}

/// "мейн-кун" is a cat.
fn is_maine_coon(words: &[Word], i: usize) -> bool {
    matches!(words[i].folded.as_str(), "мейн" | "мэйн")
        && words
            .get(i + 1)
            .is_some_and(|w| w.folded.starts_with("кун"))
}

/// Latin that is quoted by itself or follows or precedes another lower-case
/// Latin word ("import json") is likely code, and keeps its case.
fn is_quoted_code(text: &str, words: &[Word], i: usize, n: usize) -> bool {
    let (start, end) = (words[i].start, words[i + n - 1].end);
    let quote = |c: Option<char>| matches!(c, Some('"' | '\'' | '«' | '»' | '“' | '”'));
    if quote(text[..start].chars().next_back()) && quote(text[end..].chars().next()) {
        return true;
    }
    let code = |w: &Word, between: &str| {
        between == " "
            && text[w.start..w.end].bytes().all(|c| c.is_ascii_lowercase())
            && !builtin::CASE.iter().any(|name| fold(name) == w.folded)
    };
    let previous = i.checked_sub(1).map(|p| &words[p]);
    previous.is_some_and(|w| code(w, &text[w.end..start]))
        || words
            .get(i + n)
            .is_some_and(|w| code(w, &text[end..w.start]))
}

impl Terms {
    /// The builtin vocabulary.
    pub fn builtin() -> Self {
        Self::build(true, &[])
    }

    /// The builtin vocabulary and the user's; the user's entries win.
    pub fn with_user(entries: &[UserTerm]) -> Self {
        Self::build(true, entries)
    }

    /// Only the user's entries.
    pub fn user_only(entries: &[UserTerm]) -> Self {
        Self::build(false, entries)
    }

    fn build(builtin: bool, user: &[UserTerm]) -> Self {
        let mut table = Table::default();
        if builtin {
            table.add_builtin();
        }
        table.add_user(user);
        Self {
            table: Arc::new(table),
        }
    }

    /// Every builtin spoken form, joined, for auditing against a dictionary.
    #[doc(hidden)]
    pub fn forms(&self) -> Vec<(String, String)> {
        self.table
            .entries
            .iter()
            .flat_map(|(key, list)| {
                list.iter().filter(|e| !e.identity).map(move |e| {
                    let context = if e.followed_by.is_empty() && e.preceded_by.is_empty() {
                        ""
                    } else {
                        " >"
                    };
                    (key.clone(), format!("{}{context}", e.written))
                })
            })
            .collect()
    }

    /// Rewrites the terms in `text`; everything else stays byte-identical.
    ///
    /// Call it on the whole accumulated text, after [`clean`](crate::clean).
    pub fn apply(&self, text: &str) -> String {
        let mut current = self.pass(text);
        // Builtin terms are Latin, so one pass is final. A user's entry that
        // writes Cyrillic could expose another match; settle it, bounded.
        for _ in 0..4 {
            let next = self.pass(&current);
            if next == current {
                break;
            }
            current = next;
        }
        current
    }

    fn pass(&self, text: &str) -> String {
        let words = words(text);
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        let mut i = 0;
        let mut key = String::new();
        let mut splits = Vec::new();
        while i < words.len() {
            let mut found = None;
            key.clear();
            splits.clear();
            let mut len = 0;
            for (n, word) in words[i..].iter().take(self.table.longest).enumerate() {
                if word.protected {
                    break;
                }
                if n > 0 {
                    if !joinable(&text[words[i + n - 1].end..word.start]) {
                        break;
                    }
                    splits.push(len);
                }
                len += word.folded.chars().count();
                key.push_str(&word.folded);
                let Some(list) = self.table.entries.get(&key) else {
                    continue;
                };
                let next = words.get(i + n + 1);
                let previous = i.checked_sub(1).map(|p| words[p].folded.as_str());
                let two = i
                    .checked_sub(2)
                    .map(|p| format!("{} {}", words[p].folded, words[p + 1].folded));
                let entry = list.iter().find(|e| {
                    splits.iter().all(|s| e.splits.contains(s))
                        && (e.followed_by.is_empty()
                            || next.is_some_and(|w| e.followed_by.contains(&w.folded)))
                        && (e.preceded_by.is_empty()
                            || e.preceded_by
                                .iter()
                                .any(|w| previous == Some(w) || two.as_ref() == Some(w)))
                });
                if let Some(entry) = entry {
                    found = Some((n + 1, entry));
                }
            }
            let Some((n, entry)) = found else {
                i += 1;
                continue;
            };
            let (start, end) = (words[i].start, words[i + n - 1].end);
            let heard = &text[start..end];
            // Latin text only gets its capitals back, and not inside an
            // identifier such as "my-react-app".
            let replace = if entry.identity {
                let identifier = |c: Option<char>| matches!(c, Some('-' | '.' | '\''));
                fold(heard) == fold(&entry.written)
                    && !is_quoted_code(text, &words, i, n)
                    && !identifier(text[..start].chars().next_back())
                    && !(identifier(text[end..].chars().next())
                        && text[end..]
                            .chars()
                            .nth(1)
                            .is_some_and(|c| c.is_ascii_alphanumeric()))
            } else {
                !(n == 1 && (is_imperative(&words, i) || is_maine_coon(&words, i)))
                    && !is_troop_deployment(&words, i)
            };
            if replace {
                out.push_str(&text[copied..start]);
                let mut chars = entry.written.chars();
                match chars.next() {
                    Some(first) if entry.common && starts_sentence(&text[..start]) => {
                        out.extend(first.to_uppercase());
                        out.push_str(chars.as_str());
                    }
                    _ => out.push_str(&entry.written),
                }
                copied = end;
            }
            i += n;
        }
        out.push_str(&text[copied..]);
        out
    }
}
