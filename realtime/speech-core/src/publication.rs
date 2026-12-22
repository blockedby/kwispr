//! Publication policy over model token boundaries: a port of `GigaAmPublication` and of the
//! endpoint, duration and loop rules in `GigaAMV4Asr`. No acoustic state is changed here.
//!
//! All text offsets are UTF-16 code units, as in the Java reference.

use crate::{Error, Event, Result, SegmentId, StreamingSession, Transcript, Word, SAMPLE_RATE};
use unicode_general_category::{get_general_category, GeneralCategory as Category};

/// Silence that ends a phrase, in samples.
const QUIET_SAMPLES: u64 = 19_200;
/// Time without a new token that must accompany the silence.
const QUIET_TOKEN_GAP_MS: u64 = 1_000;
/// Mean square below this is silence.
const QUIET_ENERGY: f64 = 0.000004;
/// A quiet moment after this long also restarts the model stream.
const REFRESH_MS: u64 = 60_000;

/// The unacknowledged part of a model's output.
#[derive(Debug, Clone, Default)]
pub struct LedgerOutput {
    pub text: Vec<u16>,
    pub tokens: Vec<u32>,
    /// Emission frame of each token, counted from the last model reset.
    pub frames: Vec<u64>,
    /// End offset of each token inside `text`.
    pub token_end_chars: Vec<usize>,
    pub total_tokens_emitted: u64,
}

/// What a streaming transducer must offer to be published by [`Publisher`].
pub trait TokenLedger: Send {
    /// Duration of one emission frame.
    fn frame_ms(&self) -> u64;
    /// Longest caption, in emission frames, before splitting at a word boundary.
    fn max_segment_frames(&self) -> u64;
    /// Feeds audio. `last` flushes the tail; no audio is accepted afterwards until `reset`.
    fn accept(&mut self, pcm: &[f32], last: bool) -> Result<LedgerOutput>;
    /// Drops whole published tokens and returns the number of UTF-16 units removed.
    fn acknowledge_prefix(&mut self, count: usize) -> usize;
    fn reset(&mut self);
}

/// `Character.isWhitespace`, which differs from `char::is_whitespace` around non-breaking spaces.
fn is_java_whitespace(c: u16) -> bool {
    matches!(c, 0x09..=0x0D | 0x1C..=0x20 | 0x1680 | 0x2000..=0x2006 | 0x2008..=0x200A | 0x2028 | 0x2029 | 0x205F | 0x3000)
}

fn is_letter(category: Category) -> bool {
    use Category::*;
    matches!(
        category,
        UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter
    )
}

/// `Character.isLetterOrDigit` over one UTF-16 unit (surrogates are neither).
fn is_letter_or_digit(c: u16) -> bool {
    char::from_u32(c.into()).is_some_and(|c| {
        let category = get_general_category(c);
        is_letter(category) || category == Category::DecimalNumber
    })
}

/// Regex `[\p{L}\p{N}]`.
fn is_word_char(c: char) -> bool {
    let category = get_general_category(c);
    is_letter(category)
        || matches!(
            category,
            Category::DecimalNumber | Category::LetterNumber | Category::OtherNumber
        )
}

fn lossy(text: &[u16]) -> String {
    String::from_utf16_lossy(text)
}

fn first_token_after(ends: &[usize], offset: usize) -> Option<usize> {
    ends.iter().position(|&end| end > offset)
}

/// Word intervals of `text[from..to]`; words sharing an emission frame are merged.
#[allow(clippy::too_many_arguments)]
pub fn emission_words(
    text: &[u16],
    from: usize,
    to: usize,
    ends: &[usize],
    frames: &[u64],
    frame_ms: u64,
    origin: u64,
    start: u64,
    end: u64,
) -> Vec<Word> {
    // Regex `\S+` without the Unicode flag: only ASCII whitespace separates.
    let blank = |c: &u16| matches!(c, 0x09..=0x0D | 0x20);
    let mut words: Vec<Word> = Vec::new();
    let mut offset = from;
    for word in text[from..to].split(blank) {
        let at = offset;
        offset += word.len() + 1;
        if word.is_empty() {
            continue;
        }
        let (Some(first), Some(last)) = (
            first_token_after(ends, at),
            first_token_after(ends, at + word.len() - 1),
        ) else {
            return Vec::new();
        };
        if last < first {
            return Vec::new();
        }
        let a = (origin + frames[first] * frame_ms).clamp(start, end);
        let b = (origin + (frames[last] + 1) * frame_ms).clamp(a, end);
        if b <= a {
            return Vec::new();
        }
        match words.last_mut() {
            Some(previous) if previous.end_ms > a => {
                previous.text.push(' ');
                previous.text.push_str(&lossy(word));
                previous.end_ms = previous.end_ms.max(b);
            }
            _ => words.push(Word {
                text: lossy(word),
                start_ms: a,
                end_ms: b,
            }),
        }
    }
    words
}

/// End of the first sentence after `cursor`, or `None` while the evidence is incomplete.
pub fn next_sentence_boundary(
    text: &[u16],
    cursor: usize,
    ends: &[usize],
    endpoint: bool,
) -> Option<usize> {
    let start_of = |index: usize| if index == 0 { 0 } else { ends[index - 1] };
    for index in 0..ends.len() {
        let end = ends[index];
        if end <= cursor {
            continue;
        }
        let fragment = &text[start_of(index).max(cursor)..end];
        let Some(terminal) = fragment
            .iter()
            .rposition(|&c| c == u16::from(b'.') || c == u16::from(b'!') || c == u16::from(b'?'))
        else {
            continue;
        };
        if fragment[terminal + 1..]
            .iter()
            .any(|&c| is_letter_or_digit(c))
        {
            continue;
        }
        let mut boundary = end;
        let mut next = index + 1;
        // Consume complete ellipsis/quote punctuation tokens before looking for the next word.
        while next < ends.len() {
            let following = &text[start_of(next)..ends[next]];
            if following
                .iter()
                .any(|&c| is_letter_or_digit(c) || is_java_whitespace(c))
            {
                break;
            }
            boundary = ends[next];
            next += 1;
        }
        if next == ends.len() {
            if endpoint {
                return Some(boundary);
            }
            continue;
        }
        // A dot followed directly by another digit is part of 15.30 / 09.12, not an endpoint.
        let next_start = start_of(next);
        if next_start < text.len() && is_java_whitespace(text[next_start]) {
            return Some(boundary);
        }
    }
    None
}

/// First word boundary once a segment spans `maximum_frames`.
pub fn duration_boundary(
    text: &[u16],
    cursor: usize,
    ends: &[usize],
    frames: &[u64],
    first_frame: u64,
    maximum_frames: u64,
) -> Option<usize> {
    for index in 0..frames.len() {
        if frames[index].saturating_sub(first_frame) < maximum_frames {
            continue;
        }
        let start = if index == 0 { 0 } else { ends[index - 1] };
        if let Some(position) =
            (start.max(cursor + 1)..ends[index]).find(|&p| is_java_whitespace(text[p]))
        {
            return Some(position);
        }
    }
    None
}

/// Detects a decoder loop: one word four times or a pair three times at the end.
/// Only completed words count, because the last subword may still grow.
pub fn has_loop(text: &[u16]) -> bool {
    let tail = &text[text.len().saturating_sub(256)..];
    let mut words = Vec::new();
    let mut current = String::new();
    let mut offset = 0;
    for c in char::decode_utf16(tail.iter().copied()) {
        let c = c.unwrap_or('\u{FFFD}');
        if is_word_char(c) {
            current.push(c);
        } else if !current.is_empty() {
            // Terminated by this character, so it does not reach the end of the tail.
            words.push(current.to_lowercase());
            current.clear();
        }
        offset += c.len_utf16();
    }
    debug_assert_eq!(offset, tail.len());
    (1..=2).any(|period| {
        let count = if period == 1 { 4 } else { 6 };
        words.len() >= count
            && (words.len() - count + period..words.len()).all(|i| words[i] == words[i - period])
    })
}

/// Turns a [`TokenLedger`] into a [`StreamingSession`].
pub struct Publisher<L> {
    ledger: L,
    generation: u32,
    segment: u32,
    origin_ms: Option<u64>,
    latest_end_ms: u64,
    samples: u64,
    committed_chars: usize,
    last_token_end_ms: u64,
    last_token_count: u64,
    silence_samples: u64,
    recent_finals: Vec<u16>,
    loop_recoveries: u32,
    finished: bool,
}

impl<L: TokenLedger> Publisher<L> {
    pub fn new(mut ledger: L) -> Self {
        ledger.reset();
        Self {
            ledger,
            generation: 1,
            segment: 0,
            origin_ms: None,
            latest_end_ms: 0,
            samples: 0,
            committed_chars: 0,
            last_token_end_ms: 0,
            last_token_count: 0,
            silence_samples: 0,
            recent_finals: Vec::new(),
            loop_recoveries: 0,
            finished: false,
        }
    }

    /// How many times a repeating decoder forced a model restart.
    pub fn loop_recoveries(&self) -> u32 {
        self.loop_recoveries
    }

    fn quiet_endpoint(&self) -> bool {
        self.silence_samples >= QUIET_SAMPLES
            && self.latest_end_ms - self.last_token_end_ms >= QUIET_TOKEN_GAP_MS
    }

    fn publish(&mut self, output: &LedgerOutput, force: bool) -> Vec<Event> {
        let mut events = Vec::new();
        let origin = self.origin_ms.unwrap_or(0);
        let frame_ms = self.ledger.frame_ms();
        let (text, ends, frames) = (&output.text, &output.token_end_chars, &output.frames);
        let mut cursor = self.committed_chars;
        while cursor < text.len() {
            let mut first_char = cursor;
            while first_char < text.len() && is_java_whitespace(text[first_char]) {
                first_char += 1;
            }
            if first_char == text.len() {
                break;
            }
            let first_token = first_token_after(ends, first_char).unwrap_or(0);
            let first_frame = frames.get(first_token).copied().unwrap_or(0);
            let endpoint = force || self.quiet_endpoint();
            let sentence = next_sentence_boundary(text, first_char, ends, endpoint);
            let bounded = duration_boundary(
                text,
                first_char,
                ends,
                frames,
                first_frame,
                self.ledger.max_segment_frames(),
            );
            let boundary = sentence
                .into_iter()
                .chain(bounded)
                .min()
                .or(endpoint.then_some(text.len()));
            let is_final = boundary.is_some();
            let last_char = boundary.unwrap_or(text.len());
            let mut segment_text = &text[first_char..last_char];
            while let Some((&c, rest)) = segment_text.split_last() {
                if !is_java_whitespace(c) {
                    break;
                }
                segment_text = rest;
            }
            let last_token = ends
                .iter()
                .rposition(|&end| end <= last_char)
                .unwrap_or(0)
                .max(first_token);
            let start = (origin + first_frame * frame_ms).clamp(origin, self.latest_end_ms);
            let last_frame = frames.get(last_token).copied().unwrap_or(first_frame);
            let end = (origin + (last_frame + 1) * frame_ms).clamp(start, self.latest_end_ms);
            if segment_text.iter().any(|&c| is_letter_or_digit(c)) {
                let transcript = Transcript {
                    segment: SegmentId {
                        generation: self.generation,
                        index: self.segment,
                    },
                    start_ms: start,
                    end_ms: end,
                    text: lossy(segment_text),
                    stable_len: 0,
                    words: emission_words(
                        text,
                        first_char,
                        first_char + segment_text.len(),
                        ends,
                        frames,
                        frame_ms,
                        origin,
                        start,
                        end,
                    ),
                };
                if is_final {
                    self.segment += 1;
                    self.recent_finals.extend_from_slice(segment_text);
                    self.recent_finals.push(u16::from(b' '));
                    let excess = self.recent_finals.len().saturating_sub(128);
                    self.recent_finals.drain(..excess);
                    events.push(Event::Final(transcript));
                } else {
                    events.push(Event::Partial(transcript));
                }
            }
            if !is_final {
                break;
            }
            assert!(last_char > cursor, "publication did not advance");
            cursor = last_char;
        }
        let token_end = ends.iter().take_while(|&&end| end <= cursor).count();
        let removed = self.ledger.acknowledge_prefix(token_end);
        self.committed_chars = cursor
            .checked_sub(removed)
            .expect("acknowledgement crossed the publication boundary");
        events
    }
}

impl<L: TokenLedger> StreamingSession for Publisher<L> {
    fn push(&mut self, pcm: &[f32]) -> Result<Vec<Event>> {
        if self.finished {
            return Err(Error::Finished);
        }
        if !pcm.iter().all(|s| s.is_finite()) {
            return Err(Error::InvalidInput("non-finite sample".into()));
        }
        let rate = u64::from(SAMPLE_RATE);
        self.origin_ms.get_or_insert(self.samples * 1000 / rate);
        self.samples += pcm.len() as u64;
        self.latest_end_ms = self.samples * 1000 / rate;
        let energy = if pcm.is_empty() {
            0.0
        } else {
            pcm.iter()
                .map(|&s| f64::from(s) * f64::from(s))
                .sum::<f64>()
                / pcm.len() as f64
        };
        self.silence_samples = if energy < QUIET_ENERGY {
            self.silence_samples + pcm.len() as u64
        } else {
            0
        };
        let output = self.ledger.accept(pcm, false)?;
        let changed = output.total_tokens_emitted != self.last_token_count;
        if changed {
            self.last_token_count = output.total_tokens_emitted;
            self.last_token_end_ms = self.latest_end_ms;
        }
        let looping = changed && {
            let mut recent = self.recent_finals.clone();
            recent.extend_from_slice(&output.text[self.committed_chars..]);
            has_loop(&recent)
        };
        let quiet_refresh =
            self.quiet_endpoint() && self.latest_end_ms - self.origin_ms.unwrap_or(0) >= REFRESH_MS;
        if !looping && !quiet_refresh {
            let events = self.publish(&output, false);
            if self.quiet_endpoint() {
                self.recent_finals.clear();
            }
            return Ok(events);
        }

        if looping {
            self.loop_recoveries += 1;
        }
        // Drain pending frames first. The drained ledger already includes the current output.
        let drained = self.ledger.accept(&[], true)?;
        let events = self.publish(&drained, true);
        self.ledger.reset();
        self.origin_ms = Some(self.latest_end_ms);
        self.committed_chars = 0;
        self.last_token_count = 0;
        self.last_token_end_ms = self.latest_end_ms;
        self.silence_samples = 0;
        self.recent_finals.clear();
        Ok(events)
    }

    fn finish(&mut self) -> Result<Vec<Event>> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.finished = true;
        let output = self.ledger.accept(&[], true)?;
        Ok(self.publish(&output, true))
    }

    fn reset(&mut self) {
        self.ledger.reset();
        self.generation += 1;
        self.segment = 0;
        self.origin_ms = None;
        self.latest_end_ms = 0;
        self.samples = 0;
        self.committed_chars = 0;
        self.last_token_count = 0;
        self.last_token_end_ms = 0;
        self.silence_samples = 0;
        self.recent_finals.clear();
        self.finished = false;
    }
}
