//! Obscene word detection: stems anchored to word boundaries and known
//! prefixes, never a bare substring search (except for one unambiguous root).

use crate::text::{fold, Token};

/// Prefixes that may precede the "ху" root.
const HU_PREFIXES: &[&str] = &[
    "", "а", "в", "вы", "до", "за", "из", "ис", "на", "не", "недо", "ни", "о", "от", "пере", "по",
    "под", "при", "про", "рас", "раз", "с", "у",
];

/// Prefixes that may precede the "еб" root. Consonant prefixes need ъ (or the
/// ь misspelling), which keeps "себя" and "себе" out.
const EB_PREFIXES: &[&str] = &[
    "", "а", "взъ", "въ", "вы", "до", "за", "из", "изъ", "на", "не", "недо", "ни", "о", "объ",
    "отъ", "по", "под", "подъ", "пере", "при", "про", "разъ", "съ", "у",
];

/// Beginnings of what may follow "еб". "ебонит", "ебола", "Ебург" match none.
const EB_NEXT: &[&str] = &[
    "а", "ет", "еш", "ем", "ен", "ис", "ит", "иш", "им", "ла", "ло", "ли", "лы", "лю", "ля", "ну",
    "не", "ок", "ки", "ищ", "уч", "ут", "ус", "ся", "сь", "ырь", "ыва",
];

/// Whole forms that may follow "еб".
const EB_END: &[&str] = &["", "у", "и", "л", "ы"];

/// Stems that must start the word, optionally after one of the prefixes.
const STEMS: &[(&[&str], &[&str])] = &[
    (&["", "вы", "на", "по", "про", "с"], &["бляд", "блят"]),
    (
        &["", "за", "от"],
        &["мудак", "мудач", "мудил", "мудозв", "мудох"],
    ),
    (
        &[""],
        &["пидор", "пидар", "пидр", "гандон", "залуп", "мандавош"],
    ),
    (&["", "вз", "за", "на", "по"], &["дроч"]),
];

const EXACT: &[&str] = &[
    "бля",
    "манда",
    "мандой",
    "мудень",
    "муде",
    "епта",
    "ебт",
    "сука",
    "суки",
    "суке",
    "суку",
    "сукой",
    "суками",
    "суках",
    "сукин",
    "сукина",
    "сукины",
    "сукиного",
    "сучара",
    "сучий",
    "сучья",
    "сученок",
];

/// Whether a single word is obscene. Case and ё/е do not matter.
pub fn is_profane(word: &str) -> bool {
    let word = fold(word);
    word.split('-').any(profane_part)
}

/// Ordinary words that begin like a stem: the egg dish "дрочёна" and the old
/// headdress "пидорка".
const ALLOW: &[&str] = &["дрочен", "пидорк"];

fn profane_part(w: &str) -> bool {
    if ALLOW.iter().any(|a| w.starts_with(a)) {
        return false;
    }
    if EXACT.contains(&w) || w.contains("пизд") || w.contains("пизж") {
        return true;
    }
    let stem = STEMS.iter().any(|(prefixes, stems)| {
        prefixes.iter().any(|p| {
            w.strip_prefix(p)
                .is_some_and(|rest| stems.iter().any(|s| rest.starts_with(s)))
        })
    });
    stem || is_hu(w) || is_eb(w)
}

fn is_hu(w: &str) -> bool {
    HU_PREFIXES.iter().any(|p| {
        w.strip_prefix(p)
            .and_then(|r| r.strip_prefix("ху"))
            .is_some_and(|r| r.starts_with(['й', 'е', 'я', 'ю', 'и']))
    })
}

fn is_eb(w: &str) -> bool {
    // Compounds: "долбоеб", "мудоебы".
    if ["долбоеб", "долбаеб", "мудоеб", "коноеб"]
        .iter()
        .any(|s| w.starts_with(s))
    {
        return true;
    }
    EB_PREFIXES.iter().any(|p| {
        let rest = match p.strip_suffix('ъ') {
            // "сьебал" is a common misspelling of "съебал".
            Some(stem) => w
                .strip_prefix(stem)
                .and_then(|r| r.strip_prefix(['ъ', 'ь'])),
            None => w.strip_prefix(p),
        };
        rest.and_then(|r| r.strip_prefix("еб"))
            .is_some_and(|r| EB_END.contains(&r) || EB_NEXT.iter().any(|n| r.starts_with(n)))
    })
}

/// Words that are removed together with a following "хуй".
const HU_PREPOSITIONS: &[&str] = &["на", "по", "ни", "до", "за"];

pub(crate) fn removals(tokens: &[Token]) -> Vec<bool> {
    let mut marks: Vec<bool> = tokens
        .iter()
        .map(|t| !t.word.is_empty() && is_profane(&t.word))
        .collect();
    for i in 1..tokens.len() {
        let (prev, t) = (&tokens[i - 1], &tokens[i]);
        if marks[i]
            && ["хуй", "хуя", "хую"].contains(&t.word.as_str())
            && HU_PREPOSITIONS.contains(&prev.word.as_str())
            && prev.trail.is_empty()
        {
            marks[i - 1] = true;
        }
        // "сукин сын" goes as a whole.
        let (prev, t) = (&tokens[i - 1], &tokens[i]);
        if marks[i - 1]
            && prev.word.starts_with("сукин")
            && ["сын", "сына", "сыну", "сыном", "дети", "детей"].contains(&t.word.as_str())
            && prev.trail.is_empty()
        {
            marks[i] = true;
        }
    }
    marks
}

pub(crate) fn mask(tokens: &mut [Token]) -> bool {
    let mut changed = false;
    for t in tokens {
        if !t.word.is_empty() && is_profane(&t.word) {
            let mut chars = t.core.chars();
            let first = chars.next();
            t.core = first
                .into_iter()
                .chain(chars.map(|c| if c == '-' { '-' } else { '*' }))
                .collect();
            t.word.clear();
            changed = true;
        }
    }
    changed
}
