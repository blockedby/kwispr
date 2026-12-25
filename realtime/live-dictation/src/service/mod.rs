//! Speech recognition for other programs, apart from how they ask for it: the HTTP server
//! is one caller. It has its own thread and model, so it never waits in the way of a
//! dictation; while one runs, it stands aside between pieces of a recording.

pub mod audio;
#[cfg(test)]
pub mod tests;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use speech_core::{Event, StreamingSession, Transcript, Word, pieces, remote::LoadError};

use crate::{
    config::Config,
    models::{
        self, Source, Spec,
        catalog::{Catalog, Kind, Model, REFINER},
        store::{Presence, Store},
    },
    recognizer::{Loader, release_memory},
    remote,
    words::Vocabulary,
};

/// Requests being uploaded, waiting or recognized at once.
pub const PLACES: usize = 4;
/// A model nobody has asked for this long leaves memory.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// Longer recordings are cut at quiet places into pieces of at most this, in samples. Every
/// model takes as much, and a dictation waits no longer than one piece takes.
pub const PIECE: usize = 20 * speech_core::SAMPLE_RATE as usize;
/// What a live model is fed at once, as in dictation.
const PACKET: usize = 2560;
/// How often the worker looks around while it waits.
const TICK: Duration = Duration::from_millis(20);
/// Names clients send by habit; they mean the default model.
const ANY: [&str; 4] = [
    "default",
    "whisper-1",
    "gpt-4o-transcribe",
    "gpt-4o-mini-transcribe",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Every place is taken.
    Busy,
    UnknownModel(String),
    NotInstalled(String),
    /// Neither the full GigaAM-v4 nor the model of the app is installed.
    NoModel,
    /// The model does not speak the asked language.
    Language(String),
    /// The model did not load.
    Load(String),
    Recognition,
    /// The API did not give a text.
    Api(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(f, "too many requests are waiting; try again later"),
            Self::UnknownModel(id) => write!(f, "unknown model {id:?}; see GET /v1/models"),
            Self::NotInstalled(id) => write!(
                f,
                "model {id:?} is not installed; download it in the settings of Kwispr Live"
            ),
            Self::NoModel => write!(f, "no speech model is installed"),
            Self::Language(model) => write!(f, "model {model:?} does not recognize this language"),
            Self::Load(why) => write!(f, "the model did not load: {why}"),
            Self::Recognition => write!(f, "recognition failed"),
            Self::Api(why) => write!(f, "the API failed: {why}"),
        }
    }
}

impl std::error::Error for Error {}

pub struct Request {
    /// Mono at [`speech_core::SAMPLE_RATE`].
    pub samples: Vec<f32>,
    /// `None` is the default.
    pub model: Option<String>,
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcription {
    /// Cleaned and with the user's words, as dictation pastes it.
    pub text: String,
    pub model: String,
}

/// GigaAM knows Russian; since v4 English as well.
fn gigaam_speaks(id: &str, language: &str) -> bool {
    let language = language.split('-').next().unwrap_or_default();
    language == "ru" || language == "en" && id.starts_with("gigaam-v4")
}

struct Job {
    spec: Spec,
    samples: Vec<f32>,
    reply: mpsc::Sender<Result<Vec<Timed>, Error>>,
}

/// A final caption and where in the recording its own clock starts, in milliseconds.
type Timed = (u64, Transcript);

struct Shared {
    /// The settings dictation works with now.
    config: Mutex<Config>,
    catalog: Catalog,
    dictating: AtomicBool,
    /// The model is to leave memory.
    release: AtomicBool,
    places: AtomicUsize,
    /// When the last request was over.
    used: Mutex<Option<Instant>>,
}

#[derive(Clone)]
pub struct Service {
    shared: Arc<Shared>,
    jobs: mpsc::Sender<Job>,
}

/// One of the [`PLACES`]; freed when dropped.
pub struct Place {
    service: Service,
}

impl Drop for Place {
    fn drop(&mut self) {
        let shared = &self.service.shared;
        *shared.used.lock().expect("no panic while holding it") = Some(Instant::now());
        shared.places.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Service {
    pub fn new(config: Config, catalog: Catalog, load: Loader) -> Self {
        Self::with_idle(config, catalog, load, IDLE)
    }

    fn with_idle(config: Config, catalog: Catalog, load: Loader, idle: Duration) -> Self {
        let shared = Arc::new(Shared {
            config: Mutex::new(config),
            catalog,
            dictating: AtomicBool::new(false),
            release: AtomicBool::new(false),
            places: AtomicUsize::new(0),
            used: Mutex::default(),
        });
        let (jobs, queue) = mpsc::channel();
        let seen = shared.clone();
        std::thread::Builder::new()
            .name("service".into())
            .spawn(move || work(&seen, &queue, &load, idle))
            .expect("the service thread starts");
        Self { shared, jobs }
    }

    /// Follows the app: its settings and whether something is being dictated.
    pub fn follow(&self, config: &Config, dictating: bool) {
        self.shared.dictating.store(dictating, Ordering::SeqCst);
        let mut held = self
            .shared
            .config
            .lock()
            .expect("no panic while holding it");
        if *held != *config {
            held.clone_from(config);
        }
    }

    /// Returns once nothing is being dictated: dictation comes first.
    pub fn wait_for_dictation(&self) {
        stand_aside(&self.shared);
    }

    /// Whether no other program has asked for anything for this long.
    pub fn unused_for(&self, time: Duration) -> bool {
        let used = *self.shared.used.lock().expect("no panic while holding it");
        self.shared.places.load(Ordering::SeqCst) == 0 && used.is_none_or(|at| at.elapsed() >= time)
    }

    /// Frees the model's memory; the next request loads it again.
    pub fn release(&self) {
        self.shared.release.store(true, Ordering::SeqCst);
    }

    /// The settings in use now.
    pub fn config(&self) -> Config {
        self.settings().0
    }

    fn settings(&self) -> (Config, Store) {
        let config = self
            .shared
            .config
            .lock()
            .expect("no panic while holding it");
        (config.clone(), models::store_of(&config))
    }

    /// The installed models, the default one first.
    pub fn models(&self) -> Vec<Model> {
        let (config, store) = self.settings();
        let default = self.default_id(&config, &store);
        let mut models: Vec<Model> = (self.shared.catalog.models.iter())
            .filter(|m| store.presence(m) == Presence::Installed)
            .cloned()
            .collect();
        models.sort_by_key(|m| Some(&m.id) != default.as_ref());
        models
    }

    /// The ids a request may name, the default one first. The API is among them while it
    /// is the user's choice.
    pub fn ids(&self) -> Vec<String> {
        let api = self
            .settings()
            .0
            .remote
            .enabled
            .then(|| remote::ID.to_owned());
        api.into_iter()
            .chain(self.models().into_iter().map(|m| m.id))
            .collect()
    }

    /// The name of the model that answers a request now.
    pub fn answers(&self) -> Option<String> {
        if self.settings().0.remote.enabled {
            return Some("через API".into());
        }
        self.local()
    }

    /// The name of the default model on this computer, which files go to.
    pub fn local(&self) -> Option<String> {
        let (config, store) = self.settings();
        let id = self.default_id(&config, &store)?;
        self.shared.catalog.get(&id).map(|m| m.name.clone())
    }

    fn default_id(&self, config: &Config, store: &Store) -> Option<String> {
        [REFINER, &config.model]
            .into_iter()
            .filter_map(|id| self.shared.catalog.get(id))
            .find(|m| store.presence(m) == Presence::Installed)
            .map(|m| m.id.clone())
    }

    /// Takes a place in the queue, before the work of receiving a recording.
    pub fn admit(&self) -> Result<Place, Error> {
        self.shared
            .places
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < PLACES).then_some(n + 1)
            })
            .map_err(|_| Error::Busy)?;
        Ok(Place {
            service: self.clone(),
        })
    }
}

/// The model chosen for a request and how to load it.
#[derive(Clone)]
pub struct Chosen {
    pub id: String,
    spec: Spec,
}

/// The model a request names; the habitual names mean the default.
fn named(name: Option<&str>) -> Option<&str> {
    name.map(str::trim)
        .filter(|name| !name.is_empty() && !ANY.contains(name))
}

impl Service {
    /// Settles which installed model answers, never the API; `None` and the habitual names are the default.
    pub fn choose(&self, name: Option<&str>, language: Option<&str>) -> Result<Chosen, Error> {
        let (config, store) = self.settings();
        let catalog = &self.shared.catalog;
        let id = named(name);
        let model = match id {
            Some(id) => {
                let model = catalog
                    .get(id)
                    .ok_or_else(|| Error::UnknownModel(id.into()))?;
                if store.presence(model) != Presence::Installed {
                    return Err(Error::NotInstalled(id.into()));
                }
                model
            }
            None => self
                .default_id(&config, &store)
                .and_then(|id| catalog.get(&id))
                .ok_or(Error::NoModel)?,
        };
        let mut spec = models::spec(&config, &store, model);
        let language = language.filter(|l| !l.is_empty());
        if let Some(language) = language
            && model.id.starts_with("gigaam")
            && !gigaam_speaks(&model.id, language)
        {
            return Err(Error::Language(model.id.clone()));
        }
        if let Source::Gguf(load) = &mut spec.source {
            // The whole recording is there, so no model has to guess from a part of it.
            load.live = false;
            if let Some(language) = language
                && model.kind == Kind::Gguf
            {
                load.language = language.to_owned();
            }
        }
        Ok(Chosen {
            id: model.id.clone(),
            spec,
        })
    }

    /// Waits for the model's turn and recognizes.
    fn send(&self, chosen: &Chosen, samples: Vec<f32>) -> Result<Vec<Timed>, Error> {
        let (reply, answer) = mpsc::channel();
        self.jobs
            .send(Job {
                spec: chosen.spec.clone(),
                samples,
                reply,
            })
            .map_err(|_| Error::Recognition)?;
        answer.recv().map_err(|_| Error::Recognition)?
    }

    /// The raw words of one stretch of a long file, timed from its start. Requests of
    /// other programs take their turns between stretches.
    pub fn words(&self, chosen: &Chosen, samples: Vec<f32>) -> Result<Vec<Word>, Error> {
        let whole = samples.len() as u64 * 1000 / u64::from(speech_core::SAMPLE_RATE);
        let mut words = Vec::new();
        for (offset, caption) in self.send(chosen, samples)? {
            if caption.words.is_empty() {
                // Only the bounds of what was recognized are known.
                let end = caption.end_ms.min(whole.saturating_sub(offset));
                words.push(Word {
                    start_ms: offset + caption.start_ms.min(end),
                    end_ms: offset + end,
                    text: caption.text,
                });
            } else {
                words.extend(caption.words.into_iter().map(|w| Word {
                    start_ms: offset + w.start_ms,
                    end_ms: offset + w.end_ms,
                    text: w.text,
                }));
            }
        }
        Ok(words)
    }
}

impl Place {
    /// Waits for its turn and recognizes. Never downloads anything.
    pub fn transcribe(self, request: Request) -> Result<Transcription, Error> {
        let service = &self.service;
        let config = service.settings().0;
        // The API hears a recording only if the user chose it, or the request names it.
        let api = match named(request.model.as_deref()) {
            None => config.remote.enabled,
            Some(id) => id == remote::ID && config.remote.configured(),
        };
        if api {
            return through_api(&config, request);
        }
        let chosen = service.choose(request.model.as_deref(), request.language.as_deref())?;
        let vocabulary = Vocabulary::new(&config);
        let raw: Vec<String> = (service.send(&chosen, request.samples)?)
            .into_iter()
            .map(|(_, caption)| caption.text)
            .collect();
        Ok(Transcription {
            text: vocabulary.apply(&raw.join(" ")).trim().to_owned(),
            model: chosen.id,
        })
    }
}

/// On the caller's own thread: a slow server holds up no local recognition.
fn through_api(config: &Config, request: Request) -> Result<Transcription, Error> {
    let mut settings = config.remote.clone();
    if let Some(language) = request.language.filter(|l| !l.is_empty()) {
        settings.language = language;
    }
    let started = Instant::now();
    let raw = settings
        .transcribe(&request.samples, None, &AtomicBool::new(false))
        .map_err(|e| {
            log::warn!("request through the API: {e}");
            Error::Api(e.to_string())
        })?;
    log::info!(
        "request: {} ms through the API",
        started.elapsed().as_millis()
    );
    Ok(Transcription {
        text: Vocabulary::new(config).apply(&raw).trim().to_owned(),
        model: remote::ID.into(),
    })
}

type Held = Option<(Spec, Box<dyn StreamingSession>)>;

fn unload(held: &mut Held) {
    if let Some((spec, session)) = held.take() {
        drop(session);
        release_memory();
        log::info!("model {} for requests unloaded", spec.id);
    }
}

/// Dictation comes first.
fn stand_aside(shared: &Shared) {
    while shared.dictating.load(Ordering::SeqCst) {
        std::thread::sleep(TICK);
    }
}

fn work(shared: &Shared, queue: &mpsc::Receiver<Job>, load: &Loader, idle: Duration) {
    let mut held: Held = None;
    let mut used = Instant::now();
    loop {
        let job = queue.recv_timeout(TICK.max(idle.min(Duration::from_millis(200))));
        if shared.release.swap(false, Ordering::SeqCst) {
            unload(&mut held);
        }
        match job {
            Ok(job) => {
                let started = Instant::now();
                let seconds = job.samples.len() as f32 / speech_core::SAMPLE_RATE as f32;
                let result = recognize(shared, load, &mut held, &job);
                match &result {
                    Ok(_) => log::info!(
                        "request: {seconds:.1} s of audio, {} ms with {}",
                        started.elapsed().as_millis(),
                        job.spec.id
                    ),
                    Err(error) => log::warn!("request: {error}"),
                }
                let _ = job.reply.send(result);
                used = Instant::now();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if used.elapsed() >= idle {
                    unload(&mut held);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn recognize(
    shared: &Shared,
    load: &Loader,
    held: &mut Held,
    job: &Job,
) -> Result<Vec<Timed>, Error> {
    stand_aside(shared);
    if held.as_ref().is_none_or(|(spec, _)| *spec != job.spec) {
        unload(held);
        let session = load(&job.spec).map_err(|e| {
            Error::Load(match e {
                LoadError::NoEngine(_) => "the recognition engine is not installed".into(),
                LoadError::NoMemory(_) => "not enough memory".into(),
                LoadError::Failed(_) => "see the log of Kwispr Live".into(),
            })
        })?;
        *held = Some((job.spec.clone(), session));
    }
    let (_, session) = held.as_mut().expect("loaded above");
    run(shared, session.as_mut(), &job.samples).map_err(|error| {
        log::error!("{error}");
        // Loaded afresh for the next request.
        unload(held);
        Error::Recognition
    })
}

fn finals(captions: &mut Vec<Timed>, offset: u64, events: Vec<Event>) {
    captions.extend(events.into_iter().filter_map(|event| match event {
        Event::Final(t) if !t.text.is_empty() => Some((offset, t)),
        _ => None,
    }));
}

/// The captions of a recording of any length: nothing of it is left out.
fn run(
    shared: &Shared,
    session: &mut dyn StreamingSession,
    samples: &[f32],
) -> speech_core::Result<Vec<Timed>> {
    let mut captions = Vec::new();
    session.reset();
    if session.live() {
        for packet in samples.chunks(PACKET) {
            stand_aside(shared);
            finals(&mut captions, 0, session.push(packet)?);
        }
        stand_aside(shared);
        finals(&mut captions, 0, session.finish()?);
    } else {
        let mut before = 0;
        for piece in pieces(samples, PIECE) {
            stand_aside(shared);
            session.reset();
            let offset = before as u64 * 1000 / u64::from(speech_core::SAMPLE_RATE);
            before += piece.len();
            finals(&mut captions, offset, session.push(piece)?);
            finals(&mut captions, offset, session.finish()?);
        }
    }
    Ok(captions)
}
