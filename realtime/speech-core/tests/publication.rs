//! `GigaAmPublicationTest`, `GigaAmLoopTest`, the shared boundary cases and the session rules,
//! all without a model.

use serde_json::Value;
use speech_core::publication::{
    duration_boundary, emission_words, has_loop, next_sentence_boundary, LedgerOutput, Publisher,
    TokenLedger,
};
use speech_core::{Error, Event, Result, StreamingSession};
use std::collections::BTreeMap;

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn ends(pieces: &[&str]) -> Vec<usize> {
    pieces
        .iter()
        .scan(0, |n, p| {
            *n += p.encode_utf16().count();
            Some(*n)
        })
        .collect()
}

fn boundary(text: &str, cursor: usize, pieces: &[&str], endpoint: bool) -> Option<usize> {
    next_sentence_boundary(&utf16(text), cursor, &ends(pieces), endpoint)
}

#[test]
fn sentence_end_waits_for_following_word_and_then_drains_in_order() {
    assert_eq!(boundary("Да.", 0, &["Да", "."], false), None);
    let pieces = ["Да", ".", " нет", "?"];
    assert_eq!(boundary("Да. нет?", 0, &pieces, false), Some(3));
    assert_eq!(boundary("Да. нет?", 3, &pieces, false), None);
    assert_eq!(boundary("Да. нет?", 3, &pieces, true), Some(8));
}

#[test]
fn complete_ellipsis_and_quote_tokens_stay_in_one_sentence() {
    assert_eq!(
        boundary("Да... нет", 0, &["Да", "...", " нет"], false),
        Some(5)
    );
    let dots = ["Да", ".", ".", ".", " нет"];
    assert_eq!(boundary("Да... нет", 0, &dots, false), Some(5));
    assert_eq!(
        boundary("Да\". нет", 0, &["Да", "\".", " нет"], false),
        Some(4)
    );
}

#[test]
fn decimal_and_date_dots_do_not_finalize_numbers() {
    let time = ["В", " ", "1", "5", ".", "3", "0"];
    assert_eq!(boundary("В 15.30", 0, &time, true), None);
    let date = [
        "Дата", " ", "0", "9", ".", "1", "2", ".", "2", "0", "2", "6", ".",
    ];
    assert_eq!(boundary("Дата 09.12.2026.", 0, &date, true), Some(16));
}

#[test]
fn emission_intervals_follow_tokens_and_merge_shared_frames() {
    let text = utf16("Да. как дела?");
    let boundaries = ends(&["Да", ".", " как", " де", "ла", "?"]);
    let words = emission_words(
        &text,
        0,
        text.len(),
        &boundaries,
        &[0, 1, 1, 4, 5, 6],
        40,
        100,
        100,
        380,
    );
    let got: Vec<_> = words
        .iter()
        .map(|w| (w.text.as_str(), w.start_ms, w.end_ms))
        .collect();
    assert_eq!(got, [("Да. как", 100, 180), ("дела?", 260, 380)]);
}

#[test]
fn duration_split_chooses_first_complete_word_boundary_after_five_seconds() {
    let found = duration_boundary(
        &utf16("Пять секунд новая"),
        0,
        &ends(&["Пять", " секунд", " новая"]),
        &[0, 100, 130],
        0,
        125,
    );
    assert_eq!(found, Some(11));
}

#[test]
fn offsets_are_utf16_units() {
    // U+1F600 is two units in Java and one `char` or four bytes in Rust.
    assert_eq!(boundary("😀. да", 0, &["😀", ".", " да"], false), Some(3));
}

#[test]
fn detects_completed_cycles_across_sentence_boundaries() {
    for text in [
        "До этого. Пришла, пришла! Пришла пришла.",
        "Hmm okay. Hmm, OKAY! hmm okay…",
        "Раз два раз два раз два тр",
    ] {
        assert!(has_loop(&utf16(text)), "{text}");
    }
}

#[test]
fn ignores_incomplete_suffix_and_ordinary_repetition() {
    for text in [
        "да да да да",
        "да да да давай.",
        "Hmm okay. Hmm okay.",
        "Раз два раз два три два.",
        "Да да да да. Дальше другая фраза.",
        "…?!",
    ] {
        assert!(!has_loop(&utf16(text)), "{text}");
    }
}

/// Replays scripted tokens; packet `n` releases the next `partition[n]` of them.
struct Script {
    pieces: Vec<String>,
    frames: Vec<u64>,
    partition: Vec<usize>,
    packet: usize,
    released: usize,
    acknowledged: usize,
    stripped: bool,
}

impl Script {
    fn new(pieces: &[&str], frames: &[u64], partition: &[usize]) -> Self {
        Self {
            pieces: pieces.iter().map(|p| p.replace('\u{2581}', " ")).collect(),
            frames: frames.to_vec(),
            partition: partition.to_vec(),
            packet: 0,
            released: 0,
            acknowledged: 0,
            stripped: false,
        }
    }

    fn render(&self, count: usize) -> (Vec<u16>, Vec<usize>) {
        let (mut text, mut ends) = (Vec::new(), Vec::new());
        for i in self.acknowledged..self.acknowledged + count {
            let mut piece = self.pieces[i].as_str();
            if !self.stripped && i == self.acknowledged {
                piece = piece.strip_prefix(' ').unwrap_or(piece);
            }
            text.extend(piece.encode_utf16());
            ends.push(text.len());
        }
        (text, ends)
    }
}

impl TokenLedger for Script {
    fn frame_ms(&self) -> u64 {
        40
    }

    fn max_segment_frames(&self) -> u64 {
        125
    }

    fn accept(&mut self, _pcm: &[f32], last: bool) -> Result<LedgerOutput> {
        if !last {
            self.released += self.partition.get(self.packet).copied().unwrap_or(0);
            self.packet += 1;
        }
        let pending = self.acknowledged..self.released;
        let (text, token_end_chars) = self.render(pending.len());
        Ok(LedgerOutput {
            text,
            tokens: pending.clone().map(|i| i as u32).collect(),
            frames: self.frames[pending].to_vec(),
            token_end_chars,
            total_tokens_emitted: self.released as u64,
        })
    }

    fn acknowledge_prefix(&mut self, count: usize) -> usize {
        let removed = self.render(count).0.len();
        self.stripped |= count > 0;
        self.acknowledged += count;
        removed
    }

    fn reset(&mut self) {
        (self.packet, self.released, self.acknowledged) = (0, 0, 0);
        self.stripped = false;
    }
}

/// Latest final text per segment.
fn collect(events: Vec<Event>, finals: &mut BTreeMap<(u32, u32), String>) {
    for event in events {
        if let Event::Final(t) = event {
            assert!(t.start_ms <= t.end_ms);
            finals.insert((t.segment.generation, t.segment.index), t.text);
        }
    }
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect()
}

fn numbers(value: &Value) -> Vec<u64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect()
}

#[test]
fn shared_boundary_cases_hold_for_every_partition() {
    let file: Value =
        serde_json::from_str(include_str!("publication-boundary-cases.json")).unwrap();
    let cases = file["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 5);
    for case in cases {
        for partition in case["packetPartitions"].as_array().unwrap() {
            let partition: Vec<usize> = numbers(partition).iter().map(|&n| n as usize).collect();
            let script = Script::new(
                &strings(&case["pieces"]),
                &numbers(&case["frames"]),
                &partition,
            );
            let mut session = Publisher::new(script);
            let mut finals = BTreeMap::new();
            // Loud packets long enough to cover every frame, so no silence endpoint fires.
            let packet = vec![0.1; 16_000];
            for _ in &partition {
                collect(session.push(&packet).unwrap(), &mut finals);
            }
            collect(session.finish().unwrap(), &mut finals);
            assert!(session.finish().unwrap().is_empty());
            let got: Vec<&str> = finals.values().map(String::as_str).collect();
            assert_eq!(
                got,
                strings(&case["expectedFinalTextsAfterFlush"]),
                "{} {partition:?}",
                case["name"]
            );
        }
    }
}

#[test]
fn residual_partial_arrives_with_the_final() {
    let script = Script::new(&["▁Да", ".", "▁нет"], &[10, 11, 25], &[3]);
    let events = Publisher::new(script).push(&[0.1; 32_000]).unwrap();
    assert!(matches!(&events[..], [Event::Final(a), Event::Partial(b)]
        if a.text == "Да." && b.text == "нет" && b.segment.index == 1));
}

#[test]
fn silence_finalizes_after_a_second_without_tokens() {
    let mut session = Publisher::new(Script::new(&["▁Да"], &[1], &[1]));
    assert!(matches!(
        &session.push(&[0.1; 3_200]).unwrap()[..],
        [Event::Partial(_)]
    ));
    // 1.2 s of silence is needed; the token gap of 1 s is already met then.
    assert!(matches!(
        &session.push(&[0.0; 16_000]).unwrap()[..],
        [Event::Partial(_)]
    ));
    assert!(matches!(
        &session.push(&[0.0; 3_200]).unwrap()[..],
        [Event::Final(_)]
    ));
}

#[test]
fn finish_blocks_input_until_reset_and_ids_are_not_reused() {
    let mut session = Publisher::new(Script::new(&["▁Да"], &[1], &[1]));
    session.push(&[0.1; 3_200]).unwrap();
    let first = session.finish().unwrap();
    assert!(matches!(session.push(&[0.0; 1]), Err(Error::Finished)));
    assert!(matches!(session.push(&[f32::NAN]), Err(Error::Finished)));
    session.reset();
    assert!(matches!(
        session.push(&[f32::NAN]),
        Err(Error::InvalidInput(_))
    ));
    session.push(&[0.1; 3_200]).unwrap();
    let second = session.finish().unwrap();
    let id = |events: &[Event]| match &events[0] {
        Event::Final(t) => t.segment,
        Event::Partial(t) => t.segment,
    };
    assert_ne!(id(&first), id(&second));
}

#[test]
fn a_repeating_decoder_restarts_the_stream() {
    let pieces = ["▁да", "▁да", "▁да", "▁да", "▁да"];
    let script = Script::new(&pieces, &[1, 2, 3, 4, 5], &[5]);
    let mut session = Publisher::new(script);
    let events = session.push(&[0.1; 3_200]).unwrap();
    assert!(matches!(&events[..], [Event::Final(t)] if t.text == "да да да да да"));
    assert_eq!(session.loop_recoveries(), 1);
}
