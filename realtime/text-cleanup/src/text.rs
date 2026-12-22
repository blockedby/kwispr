//! Lossless tokenization into whitespace-separated chunks, and the repair of
//! punctuation, spacing and capitals after words are removed.

const OPENERS: &str = "«“„\"'([{";
const CLOSERS: &str = "»”\"')]}";
const PUNCT: &str = ".,!?;:…»”“\"')]}—–-";

#[derive(Clone, Debug)]
pub(crate) struct Token {
    /// Whitespace before the chunk.
    pub ws: String,
    /// Opening quotes, brackets and dashes glued to the chunk.
    pub lead: String,
    /// Everything between `lead` and `trail`.
    pub core: String,
    /// Trailing punctuation.
    pub trail: String,
    /// Lowercased `core` with ё folded to е if it is a Cyrillic word, else empty.
    pub word: String,
}

impl Token {
    pub fn ends_sentence(&self) -> bool {
        self.trail.contains(['.', '!', '?', '…'])
    }

    /// A chunk made of punctuation only, such as a spaced dash.
    pub fn is_punct(&self) -> bool {
        self.core.is_empty()
    }

    pub fn capitalized(&self) -> bool {
        self.core.chars().next().is_some_and(char::is_uppercase)
    }

    pub fn newline_before(&self) -> bool {
        self.ws.contains(['\n', '\r'])
    }
}

pub(crate) struct Doc {
    pub tokens: Vec<Token>,
    tail: String,
}

fn is_cyrillic(c: char) -> bool {
    matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
}

pub(crate) fn fold(word: &str) -> String {
    word.chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'ё' { 'е' } else { c })
        .collect()
}

fn token(ws: &str, chunk: &str) -> Token {
    let body = chunk.trim_start_matches(|c| OPENERS.contains(c) || "—–-".contains(c));
    let lead = &chunk[..chunk.len() - body.len()];
    let core = body.trim_end_matches(|c| PUNCT.contains(c));
    let trail = &body[core.len()..];
    let word = if !core.is_empty() && core.chars().all(|c| is_cyrillic(c) || c == '-') {
        fold(core)
    } else {
        String::new()
    };
    Token {
        ws: ws.to_owned(),
        lead: lead.to_owned(),
        core: core.to_owned(),
        trail: trail.to_owned(),
        word,
    }
}

pub(crate) fn parse(input: &str) -> Doc {
    let mut tokens = Vec::new();
    let mut rest = input;
    loop {
        let chunk_start = rest.trim_start();
        let ws = &rest[..rest.len() - chunk_start.len()];
        if chunk_start.is_empty() {
            return Doc {
                tokens,
                tail: ws.to_owned(),
            };
        }
        let end = chunk_start
            .find(char::is_whitespace)
            .unwrap_or(chunk_start.len());
        tokens.push(token(ws, &chunk_start[..end]));
        rest = &chunk_start[end..];
    }
}

/// Words that usually open a clause: a comma before them is worth keeping.
const CLAUSE_STARTERS: &[&str] = &[
    "а",
    "но",
    "что",
    "чтобы",
    "который",
    "которая",
    "которое",
    "которые",
    "которого",
    "которой",
    "которым",
    "где",
    "куда",
    "когда",
    "если",
    "потому",
    "хотя",
    "пока",
    "поэтому",
    "зато",
    "однако",
    "как",
    "он",
    "она",
    "оно",
    "они",
    "я",
    "мы",
    "ты",
    "вы",
    "это",
    "то",
    "тогда",
    "так",
    "там",
];

/// Words after which a comma next to a filler belongs to the filler.
const NO_COMMA_AFTER: &[&str] = &[
    "я",
    "ты",
    "он",
    "она",
    "мы",
    "вы",
    "они",
    "это",
    "и",
    "а",
    "но",
    "да",
    "что",
    "в",
    "на",
    "с",
    "к",
    "у",
    "по",
    "за",
    "из",
    "о",
    "от",
    "до",
    "для",
    "не",
    "как",
    "то",
    "вот",
    "ну",
    "или",
    "если",
    "когда",
    "уже",
    "еще",
    "мне",
];

fn capitalize(s: &mut String) {
    if let Some(first) = s.chars().next() {
        if first.is_lowercase() {
            let upper: String = first.to_uppercase().collect();
            s.replace_range(..first.len_utf8(), &upper);
        }
    }
}

/// What is left over from a run of removed tokens.
#[derive(Default)]
struct Run {
    first_ws: Option<String>,
    newlines: String,
    openers: String,
    closers: String,
    terminator: String,
    comma: bool,
    capital: bool,
}

impl Run {
    fn add(&mut self, t: &Token) {
        self.first_ws.get_or_insert_with(|| t.ws.clone());
        if t.newline_before() {
            self.newlines.push_str(&t.ws);
        }
        // A quote or bracket opened and closed inside the run disappears.
        self.openers
            .extend(t.lead.chars().filter(|&c| OPENERS.contains(c)));
        for c in t.trail.chars().filter(|&c| CLOSERS.contains(c)) {
            if self.openers.pop().is_none() {
                self.closers.push(c);
            }
        }
        let term: String = t.trail.chars().filter(|c| ".!?…".contains(*c)).collect();
        if !term.is_empty() {
            self.terminator = term;
        }
        self.comma |= t.trail.contains(',');
        self.capital |= t.capitalized();
    }

    /// Fixes the punctuation of the last kept token. Returns whether the next
    /// token starts a sentence.
    fn close_left(&self, left: Option<&mut Token>, next: Option<&Token>) -> bool {
        let Some(left) = left else { return true };
        left.trail.push_str(&self.closers);
        let line_start = !self.newlines.is_empty();
        if left.ends_sentence() || left.is_punct() || line_start {
            return true;
        }
        if !self.terminator.is_empty() {
            let kept = left.trail.trim_end_matches([',', ';', ':', '—', '–', '-']);
            left.trail = format!("{kept}{}", self.terminator);
            return true;
        }
        match next {
            None => {
                if left.trail.ends_with(',') {
                    left.trail.pop();
                }
            }
            Some(next) if self.comma => {
                let clause = CLAUSE_STARTERS.contains(&next.word.as_str())
                    && !NO_COMMA_AFTER.contains(&left.word.as_str());
                if left.trail.ends_with(',') && !clause {
                    left.trail.pop();
                } else if left.trail.is_empty() && clause {
                    left.trail.push(',');
                }
            }
            Some(_) => {}
        }
        false
    }
}

impl Doc {
    /// Drops the marked tokens and repairs their surroundings.
    pub fn remove(&mut self, marks: &[bool]) -> bool {
        if !marks.contains(&true) {
            return false;
        }
        let mut kept: Vec<Token> = Vec::with_capacity(self.tokens.len());
        let mut run = Run::default();
        for (mut t, &removed) in std::mem::take(&mut self.tokens).into_iter().zip(marks) {
            if removed {
                run.add(&t);
                continue;
            }
            if run.first_ws.is_some() {
                let dash =
                    t.is_punct() && t.trail.is_empty() && t.lead.starts_with(['—', '–', '-']);
                // A dash that only followed the removed words goes with them.
                if dash && kept.last().is_none_or(Token::ends_sentence) {
                    run.add(&t);
                    continue;
                }
                let mut starts = run.close_left(kept.last_mut(), Some(&t));
                // Direct speech: `сказал: «Ну, поехали»`.
                starts |=
                    !run.openers.is_empty() && kept.last().is_some_and(|l| l.trail.ends_with(':'));
                if starts && run.capital && !t.word.is_empty() {
                    capitalize(&mut t.core);
                }
                if t.newline_before() {
                    run.newlines.push_str(&t.ws);
                }
                t.ws = match (&run.first_ws, kept.is_empty()) {
                    (Some(ws), true) => ws.clone(),
                    (Some(ws), false) if run.newlines.is_empty() => ws.clone(),
                    _ => run.newlines.clone(),
                };
                t.lead.insert_str(0, &run.openers);
                run = Run::default();
            }
            kept.push(t);
        }
        if run.first_ws.is_some() {
            run.close_left(kept.last_mut(), None);
            self.tail.insert_str(0, &run.newlines);
        }
        self.tokens = kept;
        true
    }

    pub fn render(&self) -> String {
        if self.tokens.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for t in &self.tokens {
            for part in [&t.ws, &t.lead, &t.core, &t.trail] {
                out.push_str(part);
            }
        }
        out.push_str(&self.tail);
        out
    }
}
