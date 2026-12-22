//! Guesses how a Russian speaker pronounces an English name, for user terms
//! given without spoken forms.
//!
//! This is spelling-based: there is no pronunciation dictionary, so names whose
//! spelling misleads ("Vite", "Azure", "Linux") may be guessed wrong. The user
//! can always list the forms.

/// Upper bound of guesses per word.
const LIMIT: usize = 48;

/// A Bloom filter of the Russian words people ordinarily write, built by
/// `scripts/common-words-filter.py`. Guesses found in it are dropped; a false
/// positive (about 1%) only loses a guess.
const COMMON_WORDS: &[u8] = include_bytes!("common-words.bloom");

pub(super) fn is_common_word(word: &str) -> bool {
    let fnv = |seed: u64| {
        word.bytes()
            .fold(0xcbf2_9ce4_8422_2325 ^ seed, |h: u64, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            })
    };
    let (first, step) = (fnv(0), fnv(0x5bd1_e995) | 1);
    let size = COMMON_WORDS.len() as u64 * 8;
    (0..7u64).all(|i| {
        let bit = first.wrapping_add(i.wrapping_mul(step)) % size;
        COMMON_WORDS[(bit / 8) as usize] & (1 << (bit % 8)) != 0
    })
}

const LETTERS: [&[&str]; 26] = [
    &["эй"],
    &["би"],
    &["си"],
    &["ди"],
    &["и"],
    &["эф"],
    &["джи"],
    &["эйч", "аш"],
    &["ай"],
    &["джей"],
    &["кей", "кэй"],
    &["эл"],
    &["эм"],
    &["эн"],
    &["о", "оу"],
    &["пи"],
    &["кью"],
    &["ар", "эр"],
    &["эс"],
    &["ти"],
    &["ю"],
    &["ви"],
    &["дабл ю"],
    &["икс", "экс"],
    &["уай"],
    &["зед", "зет"],
];

fn is_vowel(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u' | b'y')
}

/// Spellings of the sound at `i` and how many letters they take.
fn sound(w: &[u8], i: usize) -> (&'static [&'static str], usize) {
    let c = w[i];
    let at = |k: usize| w.get(i + k).copied().unwrap_or(0);
    let rest = &w[i..];
    // "magic e": vowel, one consonant, final e.
    let long = rest.len() == 3 && rest[2] == b'e' && !is_vowel(rest[1]);
    let groups: [(&[u8], &'static [&'static str]); 27] = [
        (b"tion", &["шн", "шен"]),
        (b"ur", &["ёр", "ур"]),
        (b"igh", &["ай"]),
        (b"sch", &["ш", "ск"]),
        (b"tch", &["ч"]),
        (b"sh", &["ш"]),
        (b"ch", &["ч", "к"]),
        (b"ph", &["ф"]),
        (b"th", &["т", "з"]),
        (b"ck", &["к"]),
        (b"kn", &["н"]),
        (b"wh", &["в"]),
        (b"qu", &["кв"]),
        (b"ee", &["и"]),
        (b"ea", &["и", "е"]),
        (b"oo", &["у"]),
        (b"ou", &["ау", "у"]),
        (b"ow", &["оу", "ау"]),
        (b"oa", &["оу", "о"]),
        (b"oi", &["ой"]),
        (b"oy", &["ой"]),
        (b"ai", &["ей", "эй", "ай"]),
        (b"ay", &["ей", "эй"]),
        (b"ey", &["ей", "и"]),
        (b"aw", &["о"]),
        (b"au", &["о", "ау"]),
        (b"ew", &["ью", "ю"]),
    ];
    for (spelling, out) in groups {
        if rest.starts_with(spelling) {
            return (out, spelling.len());
        }
    }
    if rest == b"er" {
        return (&["ер", "эр"], 2);
    }
    if rest == b"le" && i > 0 {
        return (&["л", "ль", "ел"], 2);
    }
    if c.is_ascii_alphabetic() && !is_vowel(c) && at(1) == c {
        let (out, _) = sound(&w[..=i], i);
        return (out, 2);
    }
    let out: &[&str] = match c {
        b'a' if long => &["эй", "ей"],
        b'a' if i == 0 => &["а", "э"],
        b'a' => &["а", "э", "е"],
        b'b' => &["б"],
        b'c' if matches!(at(1), b'e' | b'i' | b'y') => &["с", "ц"],
        b'c' => &["к"],
        b'd' => &["д"],
        b'e' if i > 1 && i + 1 == w.len() => &[""],
        b'e' if i == 0 => &["э", "е", "и"],
        b'e' => &["е", "э"],
        b'f' => &["ф"],
        b'g' if matches!(at(1), b'e' | b'i' | b'y') => &["дж", "г"],
        b'g' => &["г"],
        b'h' => &["х"],
        b'i' if long => &["ай"],
        b'i' if at(1) == b'r' => &["и", "ё"],
        b'i' => &["и", "ай"],
        b'j' => &["дж"],
        b'k' => &["к"],
        b'l' => &["л", "ль"],
        b'm' => &["м"],
        b'n' => &["н"],
        b'o' if long => &["оу", "о"],
        b'o' => &["о"],
        b'p' => &["п"],
        b'r' => &["р"],
        b's' if i > 0 && is_vowel(w[i - 1]) && is_vowel(at(1)) => &["з", "с"],
        b's' => &["с"],
        b't' => &["т"],
        b'u' if long => &["ю", "у"],
        b'u' => &["у", "а", "ю"],
        b'v' => &["в"],
        b'w' => &["в", "у"],
        b'x' => &["кс"],
        b'y' if i == 0 => &["й"],
        b'y' if i + 1 == w.len() => &["и", "ай"],
        b'y' => &["и", "ай"],
        b'z' => &["з"],
        _ => &[""],
    };
    (out, 1)
}

/// Spellings of one lower-case word, the most likely first.
fn word(w: &str) -> Vec<String> {
    let bytes = w.as_bytes();
    let mut parts: Vec<&[&str]> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let (out, len) = sound(bytes, i);
        parts.push(out);
        i += len;
    }
    // Breadth first by the number of non-default choices, so that the cap
    // keeps the likeliest spellings.
    let mut found: Vec<(Vec<usize>, usize)> = vec![(vec![0; parts.len()], 0)];
    let mut next = 0;
    while next < found.len() && found.len() < LIMIT {
        let (choice, from) = found[next].clone();
        for p in from..parts.len() {
            for alt in 1..parts[p].len() {
                if found.len() < LIMIT {
                    let mut c = choice.clone();
                    c[p] = alt;
                    found.push((c, p + 1));
                }
            }
        }
        next += 1;
    }
    found
        .iter()
        .map(|(choice, _)| parts.iter().zip(choice).map(|(p, &c)| p[c]).collect())
        .collect()
}

fn spell(letters: &str) -> Vec<String> {
    let mut all = vec![String::new()];
    for c in letters.bytes() {
        let names = LETTERS[usize::from(c.to_ascii_lowercase() - b'a')];
        all = all
            .iter()
            .flat_map(|head| {
                names.iter().map(move |n| {
                    if head.is_empty() {
                        (*n).to_owned()
                    } else {
                        format!("{head} {n}")
                    }
                })
            })
            .take(LIMIT)
            .collect();
    }
    all
}

/// Splits "OpenAI", "Next.js", "gRPC" into "Open" "AI", "Next" "js", "g" "RPC".
fn split(written: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for run in written.split(|c: char| !c.is_ascii_alphabetic()) {
        let b = run.as_bytes();
        let mut start = 0;
        for i in 1..b.len() {
            let upper = b[i].is_ascii_uppercase();
            let after_lower = b[i - 1].is_ascii_lowercase();
            let ends_acronym =
                b[i - 1].is_ascii_uppercase() && b.get(i + 1).is_some_and(u8::is_ascii_lowercase);
            if upper && (after_lower || ends_acronym) {
                out.push(&run[start..i]);
                start = i;
            }
        }
        if !run.is_empty() {
            out.push(&run[start..]);
        }
    }
    out
}

/// Spoken forms of `written`; parts are separated by spaces.
pub(super) fn guess(written: &str) -> Vec<String> {
    // Digits are read in too many ways to guess.
    if written.chars().any(|c| !c.is_ascii() || c.is_ascii_digit()) {
        return Vec::new();
    }
    let parts = split(written);
    if parts.is_empty() || parts.len() > 4 {
        return Vec::new();
    }
    let mut all = vec![String::new()];
    for part in parts {
        let lower = part.to_ascii_lowercase();
        let acronym = part.len() <= 5
            && (part.bytes().all(|c| c.is_ascii_uppercase()) || !lower.bytes().any(is_vowel));
        let options = if acronym {
            spell(part)
        } else if lower == "js" {
            vec!["джей эс".to_owned(), "жс".to_owned()]
        } else {
            word(&lower)
        };
        all = all
            .iter()
            .flat_map(|head| {
                options.iter().map(move |o| {
                    if head.is_empty() {
                        o.clone()
                    } else {
                        format!("{head} {o}")
                    }
                })
            })
            .take(LIMIT)
            .collect();
    }
    all.retain(|form| {
        let joined: String = form.split(' ').collect();
        joined.chars().count() >= 4
            && !is_common_word(&joined)
            && !super::builtin::ORDINARY.contains(&joined.as_str())
    });
    all
}
