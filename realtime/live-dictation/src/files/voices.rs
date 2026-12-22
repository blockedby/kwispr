//! Voices the user asked to be remembered, and whether a speaker of a file is one of them.
//! A print identifies a real person, so it is kept only on request, in a file of its own
//! that nobody else can read, and never goes into a log, a result or the API.

use std::{
    fs,
    io::{self, Write as _},
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use speech_core::{Turn, voice};

use crate::{
    config::Config,
    models::{
        self,
        catalog::{Catalog, VOICES},
        store::Presence,
    },
};

/// Prints of another model or version cannot be compared with these.
const VERSION: &str = "vox2-lm-16k-onnx";
/// A speaker is told by this many stretches at most, and a person is kept as this many.
const PROBES: usize = 6;
const KEPT: usize = 12;
/// A stretch is cut at this; longer adds little.
const LONGEST_MS: u64 = 6_000;

/// How alike a speaker must be to a remembered voice, how far ahead of the next one, and
/// from how many stretches. Measured by `scripts/voice-bench.py`; a wrong name is worse
/// than none.
const SIMILARITY: f32 = 0.62;
const LEAD: f32 = 0.10;
const HEARD: usize = 2;

/// The prints of one speaker. Its `Debug` shows only how many there are.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Prints(pub Vec<Vec<f32>>);

impl std::fmt::Debug for Prints {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Prints({})", self.0.len())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Person {
    name: String,
    prints: Prints,
}

#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    model: String,
    version: String,
    people: Vec<Person>,
}

/// The file of remembered voices.
#[derive(Debug, Clone)]
pub struct Store(PathBuf);

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    /// `voices.json` in the app's data directory.
    pub fn default_path() -> PathBuf {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::config::home().join(".local/share"))
            .join("kwispr-live/voices.json")
    }

    fn read(&self) -> io::Result<Vec<Person>> {
        let text = match fs::read(&self.0) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        // The text of a parse error could quote the prints.
        let kept: Kept = serde_json::from_slice(&text)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        Ok(if kept.model == VOICES && kept.version == VERSION {
            kept.people
        } else {
            Vec::new()
        })
    }

    /// Whole or not at all, and only for the owner from the first byte.
    fn write(&self, people: Vec<Person>) -> io::Result<()> {
        if people.is_empty() {
            return match fs::remove_file(&self.0) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let folder = self.0.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        let text = serde_json::to_vec(&Kept {
            model: VOICES.into(),
            version: VERSION.into(),
            people,
        })?;
        let new = self.0.with_extension(format!("new-{}", std::process::id()));
        let _ = fs::remove_file(&new);
        let written = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)
            .and_then(|mut file| file.write_all(&text).and_then(|()| file.sync_all()))
            .and_then(|()| fs::rename(&new, &self.0));
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        written
    }

    pub fn names(&self) -> Vec<String> {
        self.read()
            .map(|people| people.into_iter().map(|p| p.name).collect())
            .unwrap_or_default()
    }

    /// Keeps these prints under `name`, beside what was kept of that name before.
    pub fn remember(&self, name: &str, prints: &Prints) -> io::Result<()> {
        if name.is_empty() || prints.0.is_empty() {
            return Ok(());
        }
        let mut people = self.read()?;
        match people.iter_mut().find(|p| same(&p.name, name)) {
            Some(person) => {
                person.prints.0.extend(prints.0.iter().cloned());
                let extra = person.prints.0.len().saturating_sub(KEPT);
                person.prints.0.drain(..extra);
            }
            None => people.push(Person {
                name: name.into(),
                prints: prints.clone(),
            }),
        }
        self.write(people)
    }

    pub fn forget(&self, name: &str) -> io::Result<()> {
        let mut people = self.read()?;
        people.retain(|p| !same(&p.name, name));
        self.write(people)
    }

    pub fn forget_all(&self) -> io::Result<()> {
        self.write(Vec::new())
    }

    /// The remembered name of each speaker, or `None` where there is any doubt: too little
    /// speech, not alike enough, two people about as alike, or two speakers of one file
    /// that sound like the same person.
    pub fn recognize(&self, speakers: &[Prints]) -> Vec<Option<String>> {
        let people = self.read().unwrap_or_default();
        let claims: Vec<Option<(usize, f32)>> = speakers
            .iter()
            .map(|speaker| {
                if speaker.0.len() < HEARD {
                    return None;
                }
                let mut scores: Vec<(usize, f32)> = (people.iter().enumerate())
                    .map(|(i, person)| (i, score(speaker, &person.prints)))
                    .collect();
                scores.sort_by(|a, b| b.1.total_cmp(&a.1));
                let &(person, best) = scores.first()?;
                let next = scores.get(1).map_or(-1., |s| s.1);
                (best >= SIMILARITY && best - next >= LEAD).then_some((person, best))
            })
            .collect();
        claims
            .iter()
            .enumerate()
            .map(|(i, claim)| {
                let (person, best) = (*claim)?;
                // Another with a claim on the name must be clearly behind.
                let alone = claims.iter().enumerate().all(|(j, other)| {
                    j == i || other.is_none_or(|(p, s)| p != person || best - s >= LEAD)
                });
                alone.then(|| people[person].name.clone())
            })
            .collect()
    }
}

/// The closest kept print to each heard one, on average.
fn score(heard: &Prints, kept: &Prints) -> f32 {
    let closest = |a: &Vec<f32>| {
        (kept.0.iter())
            .map(|b| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>())
            .fold(-1., f32::max)
    };
    heard.0.iter().map(closest).sum::<f32>() / heard.0.len().max(1) as f32
}

/// Where `speaker` talks alone long enough to be told by it: up to [`PROBES`] stretches
/// spread over the recording, in milliseconds.
pub fn clean(turns: &[Turn], speaker: u32) -> Vec<(u64, u64)> {
    let shortest = voice::MIN_SAMPLES as u64 * 1000 / u64::from(speech_core::SAMPLE_RATE);
    let mut own: Vec<(u64, u64)> = (turns.iter())
        .filter(|t| t.speaker == speaker)
        .map(|t| (t.start_ms, t.end_ms))
        .collect();
    for other in turns.iter().filter(|t| t.speaker != speaker) {
        own = own
            .into_iter()
            .flat_map(|(a, b)| {
                [(a, b.min(other.start_ms)), (a.max(other.end_ms), b)]
                    .into_iter()
                    .filter(|(x, y)| x < y)
                    // Untouched, both halves are the whole stretch.
                    .take(if other.end_ms <= a || other.start_ms >= b {
                        1
                    } else {
                        2
                    })
            })
            .collect();
    }
    // A long stretch counts as several, so one long answer is enough to be told by.
    let mut own: Vec<(u64, u64)> = (own.into_iter())
        .flat_map(|(a, b)| {
            (a..b)
                .step_by(LONGEST_MS as usize)
                .map(move |from| (from, b.min(from + LONGEST_MS)))
        })
        .collect();
    own.retain(|(a, b)| b - a >= shortest);
    own.sort_unstable();
    let count = own.len().min(PROBES);
    (0..count).map(|i| own[i * own.len() / count]).collect()
}

/// The prints of one speaker of a file, each with the stretch it was made from, so that
/// speech moved to someone else is not remembered as theirs.
#[derive(Clone, Default)]
pub struct Stretches(pub Vec<(u64, u64, Vec<f32>)>);

impl std::fmt::Debug for Stretches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Stretches({})", self.0.len())
    }
}

/// What the queue needs to know voices.
pub struct Voices {
    pub store: Store,
    pub loader: Loader,
}

/// Makes prints of 16 kHz speech.
pub trait Embedder {
    fn embed(&mut self, samples: &[f32]) -> Result<Vec<f32>, String>;
}

/// An embedder, if its model is there.
pub type Loader = Box<dyn Fn(&Config) -> Option<Box<dyn Embedder>> + Send + Sync>;

impl Embedder for voice::VoiceModel {
    fn embed(&mut self, samples: &[f32]) -> Result<Vec<f32>, String> {
        voice::VoiceModel::embed(self, samples).map_err(|e| e.to_string())
    }
}

pub fn engine(catalog: Catalog) -> Loader {
    Box::new(move |config| {
        let store = models::store_of(config);
        let model =
            (catalog.helper(VOICES)).filter(|m| store.presence(m) == Presence::Installed)?;
        if !config.ort_library.is_file() {
            log::warn!("voices: no ONNX Runtime");
            return None;
        }
        voice::VoiceModel::load(&store.path(model, &model.parts[0]), 4)
            .map_err(|e| log::warn!("voice model: {e}"))
            .ok()
            .map(|model| Box::new(model) as Box<dyn Embedder>)
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// A print mostly along `axis`, `off` of it elsewhere.
    fn print(axis: usize, off: f32) -> Vec<f32> {
        let mut v = vec![0.; 8];
        v[axis] = (1. - off * off).sqrt();
        v[7] = off;
        v
    }

    fn heard(axis: usize) -> Prints {
        Prints(vec![print(axis, 0.1), print(axis, 0.2)])
    }

    fn store(name: &str) -> (Store, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("kwispr-voices-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        (Store::new(root.join("data/voices.json")), root)
    }

    #[test]
    fn voices_are_private_and_can_be_listed_and_forgotten() {
        let (store, root) = store("keep");
        assert!(store.names().is_empty());
        store.remember("Катя", &heard(0)).unwrap();
        store.remember("Олег", &heard(1)).unwrap();
        store.remember("катя", &heard(0)).unwrap();
        assert_eq!(store.names(), ["Катя", "Олег"]);
        let file = root.join("data/voices.json");
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read_dir(root.join("data")).unwrap().count(), 1);
        assert!(!format!("{:?}", heard(0)).contains('.'));
        for _ in 0..9 {
            store.remember("Катя", &heard(0)).unwrap();
        }
        assert_eq!(store.read().unwrap()[0].prints.0.len(), KEPT);
        store.forget("КАТЯ").unwrap();
        assert_eq!(store.names(), ["Олег"]);
        store.forget_all().unwrap();
        assert!(!file.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_name_is_given_only_without_doubt() {
        let (store, root) = store("doubt");
        store.remember("Катя", &heard(0)).unwrap();
        store.remember("Олег", &heard(1)).unwrap();
        let katya = Some("Катя".to_owned());
        assert_eq!(
            store.recognize(&[heard(0), heard(2)]),
            [katya.clone(), None]
        );
        // One stretch is not enough.
        assert_eq!(store.recognize(&[Prints(vec![print(0, 0.)])]), [None]);
        // Halfway between two people.
        let mut both = print(0, 0.);
        both[0] = 0.7;
        both[1] = 0.7;
        assert_eq!(store.recognize(&[Prints(vec![both.clone(), both])]), [None]);
        // Two speakers that sound like one person: neither, unless one is clearly closer.
        assert_eq!(store.recognize(&[heard(0), heard(0)]), [None, None]);
        let farther = Prints(vec![print(0, 0.7), print(0, 0.7)]);
        assert_eq!(store.recognize(&[heard(0), farther]), [katya, None]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prints_come_from_speech_alone_spread_over_the_file() {
        let turn = |speaker, start_ms, end_ms| Turn {
            speaker,
            start_ms,
            end_ms,
        };
        let mut turns = vec![turn(1, 0, 10_000), turn(2, 2_000, 9_000)];
        // Two seconds before the other cuts in, one second after: only the first is enough.
        assert_eq!(clean(&turns, 1), [(0, 2_000)]);
        assert_eq!(clean(&turns, 2), []);
        turns = (0..20)
            .map(|i| turn(1, i * 20_000, i * 20_000 + 8_000))
            .collect();
        let spread = clean(&turns, 1);
        assert_eq!(spread.len(), PROBES);
        assert_eq!(spread[0], (0, 6_000));
        assert!(spread[PROBES - 1].0 >= 300_000, "{spread:?}");
    }
}

#[cfg(test)]
mod bench {
    use speech_core::voice::VoiceModel;

    /// For `scripts/voice-bench.py`: prints of the raw 16 kHz `f32` files it lists.
    #[test]
    #[ignore = "needs the files of scripts/voice-bench.py and ONNX Runtime"]
    fn voice_bench() {
        let folder = std::env::var("KWISPR_VOICE_BENCH").expect("the bench folder");
        let model = std::env::var("KWISPR_VOICE_MODEL").expect("the model");
        let mut model = VoiceModel::load(model.as_ref(), 4).unwrap();
        let list = std::fs::read_to_string(format!("{folder}/list")).unwrap();
        let mut out = Vec::new();
        for name in list.lines() {
            let raw = std::fs::read(format!("{folder}/{name}")).unwrap();
            let samples = speech_core::wire::decode_samples(&raw);
            for value in model.embed(&samples).unwrap() {
                out.extend(value.to_le_bytes());
            }
        }
        std::fs::write(format!("{folder}/prints"), out).unwrap();
    }
}
