//! The second pass: once the key is released, the full GigaAM-v4 recognizes the whole
//! recording, and its text replaces the live one unless something is wrong with it. It has
//! its own thread and engine process, so a slow or broken one never delays a dictation.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use speech_core::{
    Event, StreamingSession,
    remote::{Engine, LoadError, RemoteSession},
};

use crate::{
    models::{Source, Spec},
    recognizer::Loader,
};

/// An engine that has not answered by now is hung. The dictation does not wait this long:
/// its own limit is `time_limit`.
const HUNG: Duration = Duration::from_secs(60);

/// Lengths recognized once after loading, in seconds. A graphics driver compiles a model's
/// shaders when it first meets a size, which took up to 4 s and lost the first second
/// passes; its cache makes this quick from then on.
const WARM_UP: [usize; 5] = [2, 5, 10, 20, 40];

/// Faint noise: silence is not recognized at all.
fn noise(seconds: usize) -> Vec<f32> {
    let mut state = 1u32;
    (0..seconds * speech_core::SAMPLE_RATE as usize)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as f32 / u32::MAX as f32 - 0.5) * 0.02
        })
        .collect()
}

fn warm_up(session: &mut dyn StreamingSession) -> speech_core::Result<()> {
    for seconds in WARM_UP {
        session.reset();
        session.push(&noise(seconds))?;
        session.finish()?;
    }
    Ok(())
}

/// How long the live text waits for the better one. A graphics card takes under 0.2 s for
/// 15 s of speech and 0.6 s for a minute, a processor about 1 s for 30 s; the rest is room
/// for a busy machine.
pub fn time_limit(samples: usize, accelerated: bool) -> Duration {
    let seconds = samples as f64 / f64::from(speech_core::SAMPLE_RATE);
    let (base, per_second) = if accelerated {
        (1.0, 0.05)
    } else {
        (2.0, 0.15)
    };
    Duration::from_secs_f64(base + per_second * seconds)
}

fn words(text: &str) -> usize {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .count()
}

/// Whether the second text has dropped a large part of the first: two words or more, with
/// fewer than seven of every ten left. The full model sometimes does that.
///
/// Both are the recognizers' raw texts. On 760 recorded clips this stopped all three
/// replacements that lost two or more spoken words and wrongly rejected none of the 118
/// improvements except an empty one. It cannot see words that are merely wrong.
pub fn lost_words(live: &str, full: &str) -> bool {
    let (live, full) = (words(live), words(full));
    live >= full + 2 && full * 10 < live * 7
}

/// The second text if it may replace the live one, else why not.
pub fn judge(live: &str, full: Result<String, String>) -> Result<String, String> {
    let full = full?;
    if words(&full) == 0 {
        Err("the second pass heard nothing".into())
    } else if lost_words(live, &full) {
        Err(format!(
            "the second pass lost words: {} of {} left",
            words(&full),
            words(live)
        ))
    } else {
        Ok(full)
    }
}

/// What the window says about the second model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum State {
    /// Not wanted, so not in memory.
    #[default]
    Off,
    Loading,
    Ready,
    Failed(String),
}

pub enum Output {
    State(State),
    Refined {
        id: u64,
        text: Result<String, String>,
    },
}

enum Command {
    Use(Option<Spec>),
    Refine(u64, Vec<f32>),
}

#[derive(Clone)]
pub struct Refiner {
    commands: mpsc::Sender<Command>,
    /// The newest dictation asked about; older ones are not worth the work.
    latest: Arc<AtomicU64>,
}

/// Loads the second model in an engine of its own.
pub fn loader(engine: Engine) -> Loader {
    Arc::new(move |spec| {
        let Source::Gguf(request) = &spec.source else {
            return Err(LoadError::Failed("not a model of the engine".into()));
        };
        let started = Instant::now();
        let mut session = RemoteSession::load(&engine, request)?;
        session.set_reply_timeout(HUNG);
        warm_up(&mut session).map_err(|e| LoadError::Failed(e.to_string()))?;
        log::info!(
            "second pass ready in {} ms on {}",
            started.elapsed().as_millis(),
            session.device
        );
        Ok(Box::new(session) as Box<dyn StreamingSession>)
    })
}

fn message(error: &LoadError) -> &'static str {
    match error {
        LoadError::NoEngine(_) => "Движок распознавания не установлен",
        LoadError::NoMemory(_) => "Для уточнения не хватает памяти",
        LoadError::Failed(_) => "Уточняющая модель не загрузилась",
    }
}

struct Worker<O> {
    load: Loader,
    output: O,
    spec: Option<Spec>,
    session: Option<Box<dyn StreamingSession>>,
}

impl<O: FnMut(Output)> Worker<O> {
    fn load(&mut self) {
        let Some(spec) = &self.spec else {
            (self.output)(Output::State(State::Off));
            return;
        };
        (self.output)(Output::State(State::Loading));
        let state = match (self.load)(spec) {
            Ok(session) => {
                self.session = Some(session);
                State::Ready
            }
            Err(error) => {
                log::warn!("second pass: {error}");
                State::Failed(message(&error).into())
            }
        };
        (self.output)(Output::State(state));
    }

    fn recognize(&mut self, audio: &[f32]) -> Result<String, String> {
        let session = self
            .session
            .as_mut()
            .ok_or("the second model is not loaded")?;
        session.reset();
        let mut events = session.push(audio).map_err(|e| e.to_string())?;
        events.extend(session.finish().map_err(|e| e.to_string())?);
        Ok(events
            .iter()
            .filter_map(|event| match event {
                Event::Final(t) => Some(t.text.as_str()),
                Event::Partial(_) => None,
            })
            .collect::<Vec<_>>()
            .join(" "))
    }

    fn handle(&mut self, command: Command, latest: &AtomicU64) {
        match command {
            Command::Use(spec) => {
                if spec == self.spec && self.session.is_some() {
                    (self.output)(Output::State(State::Ready));
                    return;
                }
                // Its memory is freed before anything else is asked for.
                self.session = None;
                self.spec = spec;
                self.load();
            }
            Command::Refine(id, audio) => {
                if id < latest.load(Ordering::SeqCst) {
                    return;
                }
                let text = self.recognize(&audio);
                let broken = text.is_err() && self.session.is_some();
                (self.output)(Output::Refined { id, text });
                if broken {
                    // A crashed or hung engine is replaced for the next time.
                    self.session = None;
                    self.load();
                }
            }
        }
    }
}

impl Refiner {
    pub fn spawn(load: Loader, output: impl FnMut(Output) + Send + 'static) -> Self {
        let (commands, receiver) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let newest = latest.clone();
        std::thread::Builder::new()
            .name("refiner".into())
            .spawn(move || {
                let mut worker = Worker {
                    load,
                    output,
                    spec: None,
                    session: None,
                };
                for command in receiver {
                    worker.handle(command, &newest);
                }
            })
            .expect("the refiner thread starts");
        Self { commands, latest }
    }

    /// Keeps this model in memory, or none. The same one is not loaded twice.
    pub fn keep(&self, spec: Option<Spec>) {
        let _ = self.commands.send(Command::Use(spec));
    }

    pub fn refine(&self, id: u64, audio: Vec<f32>) {
        self.latest.fetch_max(id, Ordering::SeqCst);
        let _ = self.commands.send(Command::Refine(id, audio));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use speech_core::{SegmentId, Transcript, wire};
    use std::sync::Mutex;

    #[test]
    fn a_text_that_lost_words_is_refused() {
        let live = "Задипой это новосул и пришли ссылку.";
        assert!(lost_words(live, "За и пришли ссылку."));
        assert!(!lost_words(live, "Задеплой это на Vercel и пришли ссылку."));
        // Terms said in Latin take fewer words without losing anything.
        assert!(!lost_words(
            "открой пул реквест на гит хаб",
            "открой pull request на GitHub"
        ));
        // One word of a short phrase is not enough to tell.
        assert!(!lost_words("да нет", "да"));
        assert!(!lost_words("", "Спасибо."));
        assert_eq!(
            judge("раз два", Ok("Раз, два.".into())),
            Ok("Раз, два.".into())
        );
        assert!(judge("раз два", Ok(" . ".into())).is_err());
        assert!(judge("раз два три четыре", Ok("Раз.".into())).is_err());
        assert_eq!(judge("раз", Err("gone".into())), Err("gone".into()));
    }

    #[test]
    fn the_limit_grows_with_the_phrase_and_without_a_graphics_card() {
        let seconds = |s: usize, fast| time_limit(s * 16_000, fast).as_secs_f64();
        assert_eq!((seconds(0, true), seconds(30, true)), (1.0, 2.5));
        assert_eq!((seconds(0, false), seconds(30, false)), (2.0, 6.5));
    }

    /// Says how many samples it was given, or fails as told.
    struct Fake {
        heard: usize,
        fails: bool,
    }

    impl StreamingSession for Fake {
        fn push(&mut self, samples: &[f32]) -> speech_core::Result<Vec<Event>> {
            self.heard += samples.len();
            Ok(Vec::new())
        }
        fn finish(&mut self) -> speech_core::Result<Vec<Event>> {
            if self.fails {
                return Err(speech_core::Error::Runtime("the engine stopped".into()));
            }
            Ok(vec![Event::Final(Transcript {
                segment: SegmentId {
                    generation: 1,
                    index: 0,
                },
                start_ms: 0,
                end_ms: 0,
                text: self.heard.to_string(),
                stable_len: 0,
                words: Vec::new(),
            })])
        }
        fn reset(&mut self) {
            self.heard = 0;
        }
    }

    fn spec(id: &str) -> Spec {
        Spec {
            id: id.into(),
            source: Source::Gguf(wire::Load {
                model: id.into(),
                language: String::new(),
                live: false,
                memory_mib: 0,
            }),
        }
    }

    fn rig(
        plan: Vec<Result<bool, LoadError>>,
    ) -> (Refiner, mpsc::Receiver<String>, Arc<Mutex<usize>>) {
        let loads: Arc<Mutex<usize>> = Arc::default();
        let counted = loads.clone();
        let plan = Mutex::new(plan.into_iter());
        let load: Loader = Arc::new(move |_| {
            *counted.lock().unwrap() += 1;
            plan.lock()
                .unwrap()
                .next()
                .unwrap_or(Ok(false))
                .map(|fails| Box::new(Fake { heard: 0, fails }) as Box<dyn StreamingSession>)
        });
        let (sender, said) = mpsc::channel();
        let refiner = Refiner::spawn(load, move |output| {
            let line = match output {
                Output::State(state) => format!("{state:?}"),
                Output::Refined { id, text } => format!("{id} {text:?}"),
            };
            let _ = sender.send(line);
        });
        (refiner, said, loads)
    }

    fn expect(said: &mpsc::Receiver<String>, lines: &[&str]) {
        for line in lines {
            assert_eq!(said.recv_timeout(Duration::from_secs(5)).unwrap(), *line);
        }
    }

    #[test]
    fn it_is_loaded_once_and_dropped_when_not_wanted() {
        let (refiner, said, loads) = rig(Vec::new());
        refiner.refine(1, vec![0.0; 10]);
        expect(&said, &["1 Err(\"the second model is not loaded\")"]);
        refiner.keep(Some(spec("full")));
        expect(&said, &["Loading", "Ready"]);
        refiner.keep(Some(spec("full")));
        expect(&said, &["Ready"]);
        // Each recording is heard by itself.
        refiner.refine(2, vec![0.0; 320]);
        refiner.refine(3, vec![0.0; 160]);
        refiner.keep(None);
        let mut lines = Vec::new();
        while lines.last().is_none_or(|l| l != "Off") {
            lines.push(said.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        // The older one may be skipped, having been overtaken before its turn.
        assert!(lines.contains(&"3 Ok(\"160\")".into()), "{lines:?}");
        assert_eq!(*loads.lock().unwrap(), 1);
    }

    #[test]
    fn failures_are_told_and_a_crashed_engine_is_replaced() {
        let (refiner, said, loads) = rig(vec![
            Err(LoadError::NoMemory("full".into())),
            Ok(true),
            Ok(false),
        ]);
        refiner.keep(Some(spec("full")));
        expect(
            &said,
            &["Loading", "Failed(\"Для уточнения не хватает памяти\")"],
        );
        refiner.keep(Some(spec("full")));
        expect(&said, &["Loading", "Ready"]);
        refiner.refine(1, vec![0.0; 10]);
        expect(
            &said,
            &[
                "1 Err(\"inference: the engine stopped\")",
                "Loading",
                "Ready",
            ],
        );
        refiner.refine(2, vec![0.0; 10]);
        expect(&said, &["2 Ok(\"10\")"]);
        assert_eq!(*loads.lock().unwrap(), 3);
    }
}
