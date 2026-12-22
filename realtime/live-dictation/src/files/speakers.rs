//! Which speaker says which word: the turns of a diarization model laid over the timed words
//! of recognition.

use std::collections::{BTreeMap, HashMap};

use speech_core::{
    Turn, Word,
    remote::{Engine, LoadError, RemoteDiarizer},
    wire,
};

use crate::{
    config::Config,
    models::{
        self,
        catalog::{Catalog, DIARIZER},
        store::Presence,
    },
};

/// A diarization of one recording: fed from its start, piece by piece.
pub trait Diarizer {
    fn push(&mut self, samples: &[f32]) -> Result<(), String>;
    /// Every turn of what was fed.
    fn finish(&mut self) -> Result<Vec<Turn>, String>;
}

/// Starts one with the current settings, or says in the user's words why it cannot.
pub type Loader = Box<dyn Fn(&Config) -> Result<Box<dyn Diarizer>, String> + Send + Sync>;

impl Diarizer for RemoteDiarizer {
    fn push(&mut self, samples: &[f32]) -> Result<(), String> {
        RemoteDiarizer::push(self, samples).map_err(|e| failed(&e))
    }

    fn finish(&mut self) -> Result<Vec<Turn>, String> {
        RemoteDiarizer::finish(self).map_err(|e| failed(&e))
    }
}

fn failed(error: &dyn std::fmt::Display) -> String {
    log::warn!("diarization: {error}");
    "движок разделения остановился".into()
}

/// The diarization model in an engine of its own, where recognition is set to run.
pub fn engine(catalog: Catalog, engine: Engine) -> Loader {
    Box::new(move |config| {
        let store = models::store_of(config);
        let model = (catalog.helper(DIARIZER))
            .filter(|m| store.presence(m) == Presence::Installed)
            .ok_or("модель не скачана")?;
        let mut load = wire::Load {
            model: store
                .path(model, &model.parts[0])
                .to_string_lossy()
                .into_owned(),
            language: String::new(),
            live: false,
            memory_mib: model.memory_mib,
            device: config.compute.clone(),
        };
        let mut loaded = RemoteDiarizer::load(&engine, &load);
        // The processor is fast enough where the card is full.
        if matches!(loaded, Err(LoadError::NoMemory(_))) {
            load.device = "cpu".into();
            loaded = RemoteDiarizer::load(&engine, &load);
        }
        match loaded {
            Ok(diarizer) => Ok(Box::new(diarizer) as Box<dyn Diarizer>),
            Err(error) => {
                log::warn!("diarizer: {error}");
                Err("модель разделения не загрузилась".into())
            }
        }
    })
}

/// A silence that may hide another voice: a word outside every turn takes a turn no farther
/// than this, or the speaker of the word before it across no longer a pause.
const PAUSE_MS: u64 = 800;

/// Turns by start time, with the latest end up to each, so that a word looks only around
/// itself even in a recording of hours.
struct Turns {
    turns: Vec<Turn>,
    ends: Vec<u64>,
}

impl Turns {
    fn new(mut turns: Vec<Turn>) -> Self {
        turns.sort_by_key(|t| (t.start_ms, t.speaker));
        let ends = turns
            .iter()
            .scan(0, |latest, t| {
                *latest = t.end_ms.max(*latest);
                Some(*latest)
            })
            .collect();
        Self { turns, ends }
    }

    /// Those that come within `PAUSE_MS` of the stretch.
    fn near(&self, start: u64, end: u64) -> impl Iterator<Item = &Turn> {
        let from = start.saturating_sub(PAUSE_MS);
        let until = (self.turns).partition_point(|t| t.start_ms <= end.saturating_add(PAUSE_MS));
        let first = self.ends[..until].partition_point(|&latest| latest < from);
        self.turns[first..until]
            .iter()
            .filter(move |t| t.end_ms >= from)
    }

    /// Who says a stretch: the one heard alone for most of it. Speech of one person alone
    /// is the only firm evidence, so where people talk at once throughout, `previous` goes
    /// on if they are one of them and a sentence is not handed to whoever cuts in.
    fn speaker(&self, start: u64, end: u64, previous: Option<u32>) -> Option<u32> {
        let end = end.max(start + 1);
        let near: Vec<&Turn> = self.near(start, end).collect();
        let mut bounds: Vec<u64> = (near.iter())
            .flat_map(|t| [t.start_ms.clamp(start, end), t.end_ms.clamp(start, end)])
            .chain([start, end])
            .collect();
        bounds.sort_unstable();
        bounds.dedup();
        // Per speaker, the time they are heard alone and the time they are heard at all.
        let mut heard: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
        for pair in bounds.windows(2) {
            let mut talking: Vec<u32> = (near.iter())
                .filter(|t| t.start_ms < pair[1] && t.end_ms > pair[0])
                .map(|t| t.speaker)
                .collect();
            talking.sort_unstable();
            talking.dedup();
            for &speaker in &talking {
                let (alone, all) = heard.entry(speaker).or_default();
                let length = pair[1] - pair[0];
                *all += length;
                if talking.len() == 1 {
                    *alone += length;
                }
            }
        }
        // The longest, and `previous` among equals.
        let most = |time: fn(&(u64, u64)) -> u64| {
            (heard.iter())
                .map(|(&speaker, times)| (speaker, time(times)))
                .max_by_key(|&(speaker, time)| {
                    (time, Some(speaker) == previous, u32::MAX - speaker)
                })
        };
        // A sliver at the edge of a turn is not being heard alone.
        most(|t| t.0)
            .filter(|&(_, alone)| alone * 4 >= end - start)
            .map(|(speaker, _)| speaker)
            .or_else(|| previous.filter(|p| heard.contains_key(p)))
            .or_else(|| most(|t| t.1).map(|(speaker, _)| speaker))
            .or_else(|| nearest(near.into_iter(), start, end, previous))
    }
}

fn nearest<'a>(
    turns: impl Iterator<Item = &'a Turn>,
    start: u64,
    end: u64,
    previous: Option<u32>,
) -> Option<u32> {
    let away = |t: &Turn| {
        t.start_ms
            .saturating_sub(end)
            .max(start.saturating_sub(t.end_ms))
    };
    turns
        .min_by_key(|t| (away(t), Some(t.speaker) != previous))
        .map(|t| t.speaker)
}

/// Less than this in a whole recording is a blip of the model and not a person. It is kept
/// this low on purpose: somebody with a few short replies must stay.
const BLIP_MS: u64 = 200;

/// The turns without the speakers who are only a blip, if anybody else is left.
fn without_blips(turns: &[Turn]) -> Vec<Turn> {
    let mut time: HashMap<u32, u64> = HashMap::new();
    for t in turns {
        *time.entry(t.speaker).or_default() += t.end_ms.saturating_sub(t.start_ms);
    }
    let kept: Vec<Turn> = (turns.iter())
        .filter(|t| time[&t.speaker] >= BLIP_MS)
        .copied()
        .collect();
    if kept.is_empty() {
        turns.to_vec()
    } else {
        kept
    }
}

/// The turns of the `count` speakers who talk most. The model cannot be told how many there
/// are, so a known number only merges the extra ones away; it cannot split one into two.
fn most_talkative(turns: &[Turn], count: u32) -> Vec<Turn> {
    let mut time: HashMap<u32, u64> = HashMap::new();
    for t in turns {
        *time.entry(t.speaker).or_default() += t.end_ms.saturating_sub(t.start_ms);
    }
    let mut speakers: Vec<(u32, u64)> = time.into_iter().collect();
    speakers.sort_by_key(|&(speaker, time)| (u64::MAX - time, speaker));
    speakers.truncate(count as usize);
    turns
        .iter()
        .filter(|t| speakers.iter().any(|s| s.0 == t.speaker))
        .copied()
        .collect()
}

/// The people of a recording, laid over its words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Speakers {
    /// The speaker of every word, numbered from 1 in the order they are first heard; `None`
    /// where the diarization heard nobody.
    pub words: Vec<Option<u32>>,
    /// The diarization's own id of speaker 1, 2, …: whose turns to listen to, should a voice
    /// be told by name.
    pub ids: Vec<u32>,
}

/// `words` are in time order, `turns` in any. `count` is how many people there are, if that
/// is known.
pub fn assign(words: &[Word], turns: &[Turn], count: Option<u32>) -> Speakers {
    let all = Turns::new(turns.to_vec());
    let kept = match count.filter(|&n| n > 0) {
        Some(n) => Turns::new(most_talkative(&without_blips(turns), n)),
        None => Turns::new(without_blips(turns)),
    };
    let mut ids: Vec<u32> = Vec::new();
    let mut previous: Option<(u32, u64)> = None;
    let words = words
        .iter()
        .map(|word| {
            let (start, end) = (word.start_ms, word.end_ms);
            let before = previous.map(|p| p.0);
            let speaker = kept
                .speaker(start, end, before)
                // Somebody merged away spoke here: the nearest of those who are left.
                .or_else(|| {
                    all.speaker(start, end, None)?;
                    nearest(kept.turns.iter(), start, end, None)
                })
                // A word the diarization missed in the middle of speech.
                .or_else(|| {
                    previous
                        .filter(|p| start.saturating_sub(p.1) < PAUSE_MS)
                        .map(|p| p.0)
                })?;
            previous = Some((speaker, end));
            let number = ids.iter().position(|&id| id == speaker);
            Some(
                number.unwrap_or_else(|| {
                    ids.push(speaker);
                    ids.len() - 1
                }) as u32
                    + 1,
            )
        })
        .collect();
    Speakers { words, ids }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(speaker: u32, start_ms: u64, end_ms: u64) -> Turn {
        Turn {
            speaker,
            start_ms,
            end_ms,
        }
    }

    fn words(times: &[(u64, u64)]) -> Vec<Word> {
        times
            .iter()
            .map(|&(start_ms, end_ms)| Word {
                text: "да".into(),
                start_ms,
                end_ms,
            })
            .collect()
    }

    #[test]
    fn speakers_are_numbered_as_they_are_first_heard() {
        let turns = [
            turn(2, 5_000, 6_000),
            turn(7, 0, 2_000),
            turn(2, 2_000, 4_000),
        ];
        let said = words(&[(100, 500), (2_100, 2_500), (5_100, 5_500)]);
        let speakers = assign(&said, &turns, None);
        assert_eq!(speakers.words, [Some(1), Some(2), Some(2)]);
        assert_eq!(speakers.ids, [7, 2]);
    }

    #[test]
    fn a_blip_is_nobody_and_a_short_reply_is_somebody() {
        let turns = [
            turn(1, 0, 60_000),
            turn(3, 70_000, 70_020),
            turn(2, 80_000, 80_400),
        ];
        let said = words(&[(100, 400), (70_000, 70_200), (80_000, 80_300)]);
        assert_eq!(assign(&said, &turns, None).ids, [1, 2]);
    }

    #[test]
    fn a_word_goes_to_who_covers_most_of_it() {
        let turns = [turn(1, 0, 1_100), turn(2, 1_100, 3_000)];
        let said = words(&[(200, 600), (1_000, 1_600), (2_000, 2_000)]);
        assert_eq!(
            assign(&said, &turns, None).words,
            [Some(1), Some(2), Some(2)]
        );
    }

    #[test]
    fn talking_at_once_does_not_cut_a_sentence() {
        // The second starts while the first is still talking, then goes on alone.
        let turns = [turn(1, 0, 3_000), turn(2, 1_000, 6_000)];
        let said = words(&[(200, 700), (1_200, 1_700), (2_900, 3_300), (3_500, 4_000)]);
        assert_eq!(
            assign(&said, &turns, None).words,
            [Some(1), Some(1), Some(2), Some(2)]
        );
    }

    #[test]
    fn a_word_heard_alone_in_part_goes_to_that_speaker() {
        // Cut in on for the second half of the word; the last word has only a sliver alone.
        let turns = [turn(1, 0, 1_000), turn(2, 500, 3_000)];
        let said = words(&[(0, 400), (300, 900), (480, 1_000)]);
        assert_eq!(assign(&said, &turns, None).words, [Some(1); 3]);
    }

    #[test]
    fn short_gaps_are_bridged_and_silence_names_nobody() {
        let turns = [turn(1, 1_000, 2_000), turn(2, 10_000, 11_000)];
        let said = words(&[
            (500, 800),
            (2_500, 2_800),
            // Too far from both turns but right after the word before.
            (3_100, 3_400),
            (6_000, 6_500),
            (9_500, 9_800),
        ]);
        assert_eq!(
            assign(&said, &turns, None).words,
            [Some(1), Some(1), Some(1), None, Some(2)]
        );
        assert_eq!(assign(&said, &[], None).words, [None; 5]);
    }

    #[test]
    fn a_long_turn_is_found_behind_many_short_ones() {
        let mut turns = vec![turn(1, 0, 100_000)];
        turns.extend((1..40).map(|i| turn(2, i * 1_000, i * 1_000 + 100)));
        let said = words(&[(50_000, 50_400)]);
        assert_eq!(assign(&said, &turns, None).words, [Some(1)]);
    }

    #[test]
    fn a_known_number_of_speakers_merges_the_extra_ones() {
        let turns = [
            turn(1, 0, 10_000),
            turn(3, 10_000, 10_500),
            turn(2, 14_000, 20_000),
        ];
        let said = words(&[(100, 500), (10_100, 10_400), (15_000, 15_500)]);
        assert_eq!(
            assign(&said, &turns, None).words,
            [Some(1), Some(2), Some(3)]
        );
        assert_eq!(
            assign(&said, &turns, Some(2)).words,
            [Some(1), Some(1), Some(2)]
        );
        assert_eq!(
            assign(&said, &turns, Some(8)).words,
            [Some(1), Some(2), Some(3)]
        );
        // Far from everybody who is left, a merged speaker still gets one of them.
        let lone = [turn(1, 0, 9_000), turn(2, 60_000, 60_500)];
        let said = words(&[(60_100, 60_400)]);
        assert_eq!(assign(&said, &lone, Some(1)).words, [Some(1)]);
    }

    /// The matching step of `scripts/speaker-bench.py`, on the files it leaves in a folder.
    #[test]
    #[ignore = "needs the recordings and results of scripts/speaker-bench.py"]
    fn speaker_bench() {
        let folder = std::env::var("KWISPR_SPEAKER_BENCH").expect("the bench folder");
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let Some(stem) = path.to_str().and_then(|p| p.strip_suffix(".words.tsv")) else {
                continue;
            };
            let read = |name: String| std::fs::read_to_string(name).unwrap();
            let number = |field: &str| field.parse::<u64>().unwrap();
            let turns: Vec<Turn> = read(format!("{stem}.turns.tsv"))
                .lines()
                .map(|line| {
                    let f: Vec<&str> = line.split('\t').collect();
                    turn(number(f[0]) as u32, number(f[1]), number(f[2]))
                })
                .collect();
            let words: Vec<Word> = read(format!("{stem}.words.tsv"))
                .lines()
                .map(|line| {
                    let f: Vec<&str> = line.splitn(3, '\t').collect();
                    Word {
                        start_ms: number(f[0]),
                        end_ms: number(f[1]),
                        text: f[2].into(),
                    }
                })
                .collect();
            let speakers = assign(&words, &turns, None);
            let ids: Vec<String> = (speakers.ids.iter().enumerate())
                .map(|(n, id)| format!("{}:{id}", n + 1))
                .collect();
            let mut out = ids.join(" ") + "\n";
            for (word, speaker) in words.iter().zip(&speakers.words) {
                let number = speaker.map(|s| s.to_string()).unwrap_or_default();
                out += &format!(
                    "{}\t{}\t{number}\t{}\n",
                    word.start_ms, word.end_ms, word.text
                );
            }
            std::fs::write(format!("{stem}.said.tsv"), out).unwrap();
        }
    }
}
