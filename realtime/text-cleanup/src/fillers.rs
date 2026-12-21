//! Filler and stutter rules. Precision comes first: a word is removed only when
//! punctuation or neighbours show that it carries no meaning.

use crate::text::Token;

/// What is on one side of a word.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side<'a> {
    /// Start of text, line or sentence.
    Start,
    /// A comma, colon, semicolon or dash.
    Comma,
    /// A neighbouring word (or number, etc.) with no punctuation between.
    Word(&'a str),
    /// `.`, `…` or the end of text or line.
    Stop,
    /// `?` or `!`.
    Loud,
}

fn left(tokens: &[Token], i: usize) -> Side<'_> {
    let t = &tokens[i];
    if i == 0 || t.newline_before() {
        return Side::Start;
    }
    let p = &tokens[i - 1];
    if p.ends_sentence() {
        Side::Start
    } else if p.is_punct() {
        if i == 1 || tokens[i - 2].ends_sentence() || p.newline_before() {
            Side::Start
        } else {
            Side::Comma
        }
    } else if p.trail.contains([',', ';', ':', '—', '–']) || t.lead.contains(['—', '–']) {
        Side::Comma
    } else {
        Side::Word(if p.word.is_empty() { &p.core } else { &p.word })
    }
}

fn right(tokens: &[Token], i: usize) -> Side<'_> {
    let t = &tokens[i];
    if t.trail.contains(['?', '!']) {
        Side::Loud
    } else if t.ends_sentence() {
        Side::Stop
    } else if t.trail.contains([',', ';', ':', '—', '–']) {
        Side::Comma
    } else {
        match tokens.get(i + 1) {
            None => Side::Stop,
            Some(n) if n.newline_before() => Side::Stop,
            Some(n) if n.is_punct() => Side::Comma,
            Some(n) if n.word.is_empty() => Side::Word(&n.core),
            Some(n) => Side::Word(&n.word),
        }
    }
}

/// The word after position `i`, looking through punctuation.
fn next_word(tokens: &[Token], i: usize) -> &str {
    tokens.get(i + 1).map_or("", |t| &t.word)
}

fn prev_word(tokens: &[Token], i: usize) -> &str {
    i.checked_sub(1).map_or("", |p| &tokens[p].word)
}

/// The word is quoted or bracketed as a whole: it is being mentioned.
fn mentioned(first: &Token, last: &Token) -> bool {
    first.lead.contains(['«', '“', '„', '"', '\'', '(', '['])
        && last.trail.contains(['»', '”', '"', '\'', ')', ']'])
}

/// "э", "ээ", "эм", "мм", "э-э", "м-м".
fn hesitation_shape(word: &str) -> bool {
    let letters: String = word.chars().filter(|&c| c != '-').collect();
    let e = letters.trim_end_matches('м');
    let m = letters.len() - e.len();
    if e.is_empty() {
        m >= "мм".len()
    } else {
        e.chars().all(|c| c == 'э')
    }
}

const LETTER_CONTEXT: &[&str] = &[
    "буква",
    "буквы",
    "букву",
    "буквой",
    "букве",
    "звук",
    "звука",
    "звуком",
    "через",
    "витамин",
    "гепатит",
    "пункт",
    "группа",
    "группы",
    "класс",
    "вариант",
    "тип",
    "типа",
    "корпус",
    "блок",
    "подъезд",
];

const NUMBER_WORDS: &[&str] = &[
    "ноль",
    "один",
    "одна",
    "два",
    "две",
    "три",
    "четыре",
    "пять",
    "шесть",
    "семь",
    "восемь",
    "девять",
    "десять",
    "двадцать",
    "тридцать",
    "сорок",
    "пятьдесят",
    "шестьдесят",
    "семьдесят",
    "восемьдесят",
    "девяносто",
    "сто",
    "двести",
    "триста",
    "пятьсот",
    "тысяча",
    "тысяч",
    "пол",
    "пару",
    "несколько",
    "сколько",
    "кв",
    "куб",
];

fn is_single_letter(word: &str) -> bool {
    word.chars().count() == 1
}

fn hesitation(tokens: &[Token], i: usize) -> bool {
    let t = &tokens[i];
    if !hesitation_shape(&t.word) || mentioned(t, t) {
        return false;
    }
    // Unpunctuated "эм" is usually the name of the letter М: "эм пять".
    let punctuated = !t.trail.is_empty() || i > 0 && !matches!(left(tokens, i), Side::Word(_));
    if t.word == "эм" && !punctuated {
        return false;
    }
    let prev = prev_word(tokens, i);
    let next = next_word(tokens, i);
    let glued = matches!(left(tokens, i), Side::Word(_));
    if (glued && LETTER_CONTEXT.contains(&prev)) || next == "оборотное" || prev == "оборотное"
    {
        return false;
    }
    if t.word == "э" {
        // A capital "Э" inside a sentence or a list of letters names the letter.
        let capital_inside = t.capitalized() && matches!(left(tokens, i), Side::Word(_));
        let in_list = (is_single_letter(prev) && !["я", "и", "а"].contains(&prev))
            || (is_single_letter(next) && !["я", "и", "а"].contains(&next));
        return !(capital_inside || in_list);
    }
    if t.word.chars().all(|c| c == 'м') {
        // Millimetres, or an all-caps abbreviation.
        let after_number = glued
            && (tokens[i - 1].core.chars().any(|c| c.is_ascii_digit())
                || NUMBER_WORDS.contains(&prev));
        let unit_context = ["в", "во", "на", "до", "от"].contains(&prev);
        let caps = t.core.chars().all(char::is_uppercase);
        return !(after_number || unit_context || caps);
    }
    true
}

/// Words that, after "ну", make it part of an expression.
const NU_KEEP_NEXT: &[&str] = &[
    "и",
    "что",
    "нет",
    "не",
    "да",
    "конечно",
    "ладно",
    "а",
    "уж",
    "как",
    "же",
    "хорошо",
    "ты",
    "вы",
    "тебя",
    "вас",
    "его",
    "их",
    "сколько",
    "где",
    "когда",
    "кто",
    "куда",
    "зачем",
    "почему",
    "так",
    "разве",
    "неужели",
    "все",
    "пожалуйста",
    "погоди",
    "постой",
    "ну",
    "давай",
    "привет",
    "пока",
    "спасибо",
    "здравствуйте",
];

fn comparative(word: &str) -> bool {
    ["ее", "ей", "ше", "же", "че", "ще"]
        .iter()
        .any(|s| word.ends_with(s))
}

/// Set off on both sides: by punctuation or a sentence border.
fn set_off(l: Side, r: Side) -> bool {
    matches!(l, Side::Start | Side::Comma) && matches!(r, Side::Comma | Side::Stop)
}

/// A filler that answers nothing: "Где он? Вот." keeps its "Вот".
fn answers_question(tokens: &[Token], i: usize) -> bool {
    i > 0 && tokens[i - 1].trail.contains('?')
}

/// Whether the single-word filler at `i` can go.
fn single(tokens: &[Token], i: usize) -> bool {
    let t = &tokens[i];
    if mentioned(t, t) {
        return false;
    }
    let (l, r) = (left(tokens, i), right(tokens, i));
    if !set_off(l, r) {
        return false;
    }
    let alone = l == Side::Start && r == Side::Stop;
    if alone && answers_question(tokens, i) {
        return false;
    }
    let prev = prev_word(tokens, i);
    let next = next_word(tokens, i);
    match t.word.as_str() {
        "ну" if l == Side::Start => r == Side::Stop || !NU_KEEP_NEXT.contains(&next),
        "ну" => next != "ну" && prev != "ну",
        "вот" => {
            let pointing = [
                "вот",
                "держи",
                "держите",
                "возьми",
                "возьмите",
                "пожалуйста",
                "именно",
            ];
            let demonstrative = ["эт", "тот", "та", "те", "так", "тут", "здесь", "там"]
                .iter()
                .any(|s| next.starts_with(s));
            r == Side::Stop || !(pointing.contains(&next) || l == Side::Start && demonstrative)
        }
        // Also the comparative of "короткий".
        "короче" => {
            next != "чем" && !comparative(prev) && !(r == Side::Comma && comparative(next))
        }
        // "типа того" is an answer; "два типа" is a noun.
        "типа" => next != "того" && !(r == Side::Stop && NUMBER_WORDS.contains(&prev)),
        _ => false,
    }
}

/// "значит" means "therefore" too often: it goes only next to another filler.
fn znachit(tokens: &[Token], i: usize) -> bool {
    let t = &tokens[i];
    let (l, r) = (left(tokens, i), right(tokens, i));
    if t.word != "значит" || mentioned(t, t) || !set_off(l, r) || r == Side::Stop {
        return false;
    }
    let start = tokens[..i]
        .iter()
        .rposition(Token::ends_sentence)
        .map_or(0, |p| p + 1);
    let conditional = tokens[start..i]
        .iter()
        .any(|t| ["если", "раз", "когда", "коли"].contains(&t.word.as_str()));
    let filler_near = |j: usize| hesitation(tokens, j) || single(tokens, j);
    !conditional
        && next_word(tokens, i) != "так"
        && ((i > 0 && filler_near(i - 1)) || (i + 1 < tokens.len() && filler_near(i + 1)))
}

/// Multi-word fillers; all need punctuation or a sentence border on both sides.
const PHRASES: &[&[&str]] = &[
    &["как", "бы"],
    &["это", "самое"],
    &["так", "сказать"],
    &["так", "скажем"],
    &["в", "общем"],
    &["короче", "говоря"],
];

fn phrase(tokens: &[Token], i: usize) -> usize {
    for words in PHRASES {
        let n = words.len();
        let Some(span) = tokens.get(i..i + n) else {
            continue;
        };
        let matches = span.iter().zip(*words).all(|(t, w)| t.word == *w);
        let joined = span[..n - 1]
            .iter()
            .all(|t| t.trail.is_empty() && t.lead.is_empty());
        let glued = !span[1..].iter().any(Token::newline_before);
        if !(matches && joined && glued) || mentioned(&span[0], &span[n - 1]) {
            continue;
        }
        let (l, r) = (left(tokens, i), right(tokens, i + n - 1));
        if set_off(l, r) && !(l == Side::Start && r == Side::Stop && answers_question(tokens, i)) {
            return n;
        }
    }
    0
}

/// "Слушай, ..." opening a sentence, unless it asks to listen to something.
fn listen(tokens: &[Token], i: usize) -> bool {
    let t = &tokens[i];
    ["слушай", "слушайте"].contains(&t.word.as_str())
        && !mentioned(t, t)
        && left(tokens, i) == Side::Start
        && right(tokens, i) == Side::Comma
        && !["что", "как", "когда", "внимательно", "о", "кто"].contains(&next_word(tokens, i))
}

/// Words whose immediate repetition is a stutter. Anything that can be doubled
/// on purpose ("да да", "еле еле", "что что угодно", "его его брат") is absent.
const STUTTER: &[&str] = &[
    "я",
    "ты",
    "он",
    "она",
    "мы",
    "вы",
    "они",
    "мне",
    "это",
    "и",
    "но",
    "в",
    "на",
    "с",
    "к",
    "у",
    "по",
    "за",
    "из",
    "от",
    "для",
    "если",
    "когда",
];

/// Whether the word at `i` is repeated by the next one.
fn stutter(tokens: &[Token], i: usize) -> bool {
    let t = &tokens[i];
    let Some(n) = tokens.get(i + 1) else {
        return false;
    };
    t.word == n.word
        && STUTTER.contains(&t.word.as_str())
        && t.trail.is_empty()
        && n.lead.is_empty()
        && !n.newline_before()
        && !n.trail.contains(['!', '?'])
        && (t.capitalized() || !n.capitalized())
        // "витамин с с утра", "буква в в слове".
        && !(is_single_letter(&t.word) && LETTER_CONTEXT.contains(&prev_word(tokens, i)))
}

pub(crate) fn removals(tokens: &[Token]) -> Vec<bool> {
    let mut marks = vec![false; tokens.len()];
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i].word.is_empty() {
            i += 1;
            continue;
        }
        let n = phrase(tokens, i);
        if n > 0 {
            marks[i..i + n].fill(true);
            i += n;
            continue;
        }
        marks[i] = hesitation(tokens, i)
            || single(tokens, i)
            || znachit(tokens, i)
            || listen(tokens, i)
            || stutter(tokens, i);
        i += 1;
    }
    marks
}
