//! The recognition thread. It holds one model; audio queues without limit, so a slow push
//! delays captions but never drops sound. Another model is loaded beside the working one and
//! replaces it between dictations. If the two do not fit into memory, the old one goes first.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Instant,
};

use speech_core::{
    Event, ModelDescription, StreamingSession, create_session, device,
    remote::{Engine, LoadError, RemoteSession},
};

use crate::{
    cuda::{self, Cuda},
    models::{Source, Spec},
    state::Failure,
};

/// The packet the recognizer is fed with: 160 ms, as in the `transcribe` example.
const PACKET: usize = 2560;

/// The raw text of one dictation.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Text {
    finals: String,
    partial: String,
    /// Bytes of `partial` that will stay.
    stable: usize,
}

fn join(head: &str, tail: &str) -> String {
    match (head.is_empty(), tail.is_empty()) {
        (false, false) => format!("{head} {tail}"),
        (true, _) => tail.into(),
        _ => head.into(),
    }
}

impl Text {
    pub fn apply(&mut self, events: &[Event]) {
        for event in events {
            match event {
                Event::Partial(t) => {
                    self.partial.clone_from(&t.text);
                    self.stable = t.stable_len;
                }
                Event::Final(t) => {
                    self.finals = join(&self.finals, &t.text);
                    self.partial.clear();
                    self.stable = 0;
                }
            }
        }
    }

    /// Text that will not be revised.
    pub fn confirmed(&self) -> String {
        let stable = self.partial.get(..self.stable).unwrap_or_default();
        join(&self.finals, stable.trim_end())
    }

    pub fn all(&self) -> String {
        join(&self.finals, &self.partial)
    }
}

pub enum Output {
    /// A model is being loaded; the previous one, if any, keeps working.
    Loading(String),
    /// The model that recognizes from now on.
    Ready {
        id: String,
        live: bool,
        /// Where the model runs; `None` for GigaAM-v4 on the processor.
        device: Option<device::Info>,
        /// Why it is not where it was asked to be.
        note: Option<String>,
    },
    /// The old model was removed from memory to make room for `id`.
    Unloaded {
        id: String,
    },
    /// `id` could not be loaded; `active` still works.
    LoadFailed {
        id: String,
        message: String,
        active: Option<String>,
        /// Where the active model runs, which may have been loaded afresh.
        device: Option<device::Info>,
    },
    Text {
        id: u64,
        text: Text,
    },
    Done {
        id: u64,
        text: Text,
        /// Everything that was recorded, tail included.
        audio: Vec<f32>,
    },
    Failed {
        id: u64,
        failure: Failure,
    },
}

type Session = Box<dyn StreamingSession>;
type Loaded = Result<Session, LoadError>;

enum Command {
    Use(Spec),
    Loaded(Spec, Loaded),
    Start(u64),
    Audio(u64, Vec<f32>),
    Finish(u64),
    Cancel(u64),
}

/// Loads a model, warmed up.
pub type Loader = Arc<dyn Fn(&Spec) -> Loaded + Send + Sync>;

pub fn loader(engine: Engine, ort_library: std::path::PathBuf) -> Loader {
    Arc::new(move |spec| {
        let started = Instant::now();
        let loaded: Loaded = match &spec.source {
            Source::Silent => Ok(Box::new(Silent) as Session),
            Source::Gguf(request) => RemoteSession::load(&engine, request).map(|session| {
                if let Some(device) = &session.device {
                    log::info!("{} runs on {}", spec.id, device.encode());
                }
                Box::new(session) as Session
            }),
            // Without the library `ort` panics instead of returning an error.
            Source::Gigaam(description, Cuda::Off) => on_processor(description, &ort_library),
            Source::Gigaam(description, Cuda::Blocked(why)) => {
                on_processor(description, &ort_library).map(|s| cuda::noted(s, why))
            }
            Source::Gigaam(description, Cuda::On(target)) => {
                cuda::load(&engine, target, &description.directory)
                    .and_then(|s| warmed(s).map_err(|e| LoadError::Failed(e.to_string())))
                    .or_else(|error| {
                        log::warn!("CUDA failed, staying on the processor: {error}");
                        on_processor(description, &ort_library)
                            .map(|s| cuda::noted(s, cuda::FAILED))
                    })
            }
        };
        match &loaded {
            Ok(_) => log::info!(
                "model loaded in {} ms ({})",
                started.elapsed().as_millis(),
                spec.id
            ),
            Err(error) => log::error!("cannot load {}: {error}", spec.id),
        }
        loaded
    })
}

struct Silent;

impl StreamingSession for Silent {
    fn push(&mut self, _: &[f32]) -> speech_core::Result<Vec<Event>> {
        Ok(Vec::new())
    }
    fn finish(&mut self) -> speech_core::Result<Vec<Event>> {
        Ok(Vec::new())
    }
    fn reset(&mut self) {}
    fn live(&self) -> bool {
        false
    }
}

/// The first inference is slow; spend it here.
fn warmed(mut session: Session) -> speech_core::Result<Session> {
    session.push(&vec![0.0; PACKET * 4])?;
    session.finish()?;
    Ok(session)
}

fn on_processor(description: &ModelDescription, ort_library: &std::path::Path) -> Loaded {
    // Without the library `ort` panics instead of returning an error.
    if !ort_library.is_file() {
        return Err(LoadError::Failed(format!(
            "no ONNX Runtime at {}",
            ort_library.display()
        )));
    }
    std::panic::catch_unwind(|| warmed(create_session(description)?))
        .unwrap_or_else(|_| Err(speech_core::Error::Model("ONNX Runtime failed".into())))
        .map_err(|e| LoadError::Failed(e.to_string()))
}

/// For the user.
fn message(error: &LoadError) -> String {
    match error {
        LoadError::NoEngine(_) => {
            "Движок распознавания не установлен или ему не хватает библиотек".into()
        }
        LoadError::NoMemory(_) => "Не хватает памяти для этой модели".into(),
        LoadError::Failed(_) => "Модель не загрузилась".into(),
    }
}

#[derive(Clone)]
pub struct Recognizer {
    commands: mpsc::Sender<Command>,
    cancelled: Arc<AtomicU64>,
}

impl Recognizer {
    pub fn spawn(load: Loader, output: impl FnMut(Output) + Send + 'static) -> Self {
        let (commands, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicU64::new(0));
        let flag = cancelled.clone();
        let back = commands.clone();
        std::thread::Builder::new()
            .name("recognizer".into())
            .spawn(move || {
                let mut worker = Worker {
                    load,
                    back,
                    output,
                    active: None,
                    wanted: None,
                    loading: false,
                    ready: None,
                    current: 0,
                    pending: Vec::new(),
                    recorded: Vec::new(),
                    text: Text::default(),
                };
                for command in receiver {
                    worker.handle(command, &flag);
                }
            })
            .expect("the recognizer thread starts");
        Self {
            commands,
            cancelled,
        }
    }

    /// Switches to the model, keeping the present one until the new one is ready.
    pub fn switch(&self, spec: Spec) {
        let _ = self.commands.send(Command::Use(spec));
    }

    pub fn start(&self, id: u64) {
        let _ = self.commands.send(Command::Start(id));
    }

    pub fn audio(&self, id: u64, samples: Vec<f32>) {
        let _ = self.commands.send(Command::Audio(id, samples));
    }

    pub fn finish(&self, id: u64) {
        let _ = self.commands.send(Command::Finish(id));
    }

    /// Skips whatever is still queued for `id` and earlier dictations.
    pub fn cancel(&self, id: u64) {
        self.cancelled.fetch_max(id, Ordering::SeqCst);
        let _ = self.commands.send(Command::Cancel(id));
    }
}

struct Worker<O> {
    load: Loader,
    back: mpsc::Sender<Command>,
    output: O,
    /// The model in memory, or the one to retry if it is `None`.
    active: Option<(Spec, Option<Session>)>,
    /// The model asked for and not yet in use.
    wanted: Option<Spec>,
    loading: bool,
    /// Loaded while a dictation was running.
    ready: Option<(Spec, Loaded)>,
    /// The running dictation, or 0.
    current: u64,
    pending: Vec<f32>,
    /// The whole audio of the running dictation, for a second look at it.
    recorded: Vec<f32>,
    text: Text,
}

/// Gives the freed pages of a dropped model back to the system; the allocator keeps
/// them otherwise.
pub(crate) fn release_memory() {
    // SAFETY: no arguments to get wrong; it only trims the heap.
    unsafe { libc::malloc_trim(0) };
}

impl<O: FnMut(Output)> Worker<O> {
    fn session(&mut self) -> Option<&mut Session> {
        self.active.as_mut()?.1.as_mut()
    }

    fn handle(&mut self, command: Command, cancelled: &AtomicU64) {
        let cancelled = cancelled.load(Ordering::SeqCst);
        match command {
            Command::Use(spec) => self.switch(spec),
            Command::Loaded(spec, loaded) => {
                self.loading = false;
                if self.wanted.as_ref() != Some(&spec) {
                    // Another one was asked for meanwhile.
                    drop(loaded);
                    if let Some(wanted) = self.wanted.clone() {
                        self.switch(wanted);
                    }
                } else if self.current != 0 {
                    self.ready = Some((spec, loaded));
                } else {
                    self.replace(spec, loaded);
                }
            }
            Command::Cancel(id) => {
                if self.current != 0 && self.current <= id {
                    self.ended();
                }
            }
            Command::Start(id) if id > cancelled => self.begin(id),
            Command::Audio(id, samples) if id > cancelled && id == self.current => {
                self.audio(samples)
            }
            Command::Finish(id) if id > cancelled && id == self.current => self.finish(),
            Command::Start(_) | Command::Audio(..) | Command::Finish(_) => {}
        }
    }

    fn report_ready(&mut self, id: String, live: bool) {
        let device = self.session().and_then(|s| s.device().cloned());
        let note = self.session().and_then(|s| s.note().map(str::to_owned));
        (self.output)(Output::Ready {
            id,
            live,
            device,
            note,
        });
    }

    fn switch(&mut self, spec: Spec) {
        if self
            .active
            .as_ref()
            .is_some_and(|(s, session)| *s == spec && session.is_some())
        {
            self.wanted = None;
            self.ready = None;
            let live = self.session().is_some_and(|s| s.live());
            self.report_ready(spec.id, live);
            return;
        }
        self.wanted = Some(spec.clone());
        self.ready = None;
        if self.loading {
            (self.output)(Output::Loading(spec.id));
            return;
        }
        (self.output)(Output::Loading(spec.id.clone()));
        if self.session().is_none() && self.current == 0 {
            // Nothing works meanwhile anyway, and audio queues behind the load.
            let loaded = (self.load)(&spec);
            self.replace(spec, loaded);
            return;
        }
        self.loading = true;
        let (load, back) = (self.load.clone(), self.back.clone());
        std::thread::spawn(move || {
            let loaded = load(&spec);
            let _ = back.send(Command::Loaded(spec, loaded));
        });
    }

    fn replace(&mut self, spec: Spec, mut loaded: Loaded) {
        self.wanted = None;
        let old = self
            .active
            .as_ref()
            .filter(|(_, session)| session.is_some())
            .map(|(spec, _)| spec.clone());
        if matches!(loaded, Err(LoadError::NoMemory(_)))
            && let Some(old) = &old
            && *old != spec
        {
            // The same model on another device takes memory of its own too.
            self.active = None;
            (self.output)(Output::Unloaded {
                id: spec.id.clone(),
            });
            loaded = (self.load)(&spec);
        }
        match loaded {
            Ok(session) => {
                let live = session.live();
                let id = spec.id.clone();
                self.active = Some((spec, Some(session)));
                release_memory();
                self.report_ready(id, live);
            }
            Err(error) => {
                let id = spec.id.clone();
                let active = match old {
                    // Still in memory, or taken back.
                    Some(old) => {
                        if self.session().is_none() {
                            let session = (self.load)(&old).ok();
                            self.active = Some((old.clone(), session));
                        }
                        self.session().is_some().then_some(old.id)
                    }
                    None => {
                        // The files may be put right by the next dictation.
                        self.active = Some((spec, None));
                        None
                    }
                };
                let device = self.session().and_then(|s| s.device().cloned());
                (self.output)(Output::LoadFailed {
                    id,
                    message: message(&error),
                    active,
                    device,
                });
            }
        }
    }

    fn begin(&mut self, id: u64) {
        if self.session().is_none()
            && let Some(spec) = self.active.as_ref().map(|(spec, _)| spec.clone())
        {
            let loaded = (self.load)(&spec);
            self.replace(spec, loaded);
        }
        let Some(session) = self.session() else {
            (self.output)(Output::Failed {
                id,
                failure: Failure::Model,
            });
            return;
        };
        session.reset();
        self.current = id;
        self.pending.clear();
        self.recorded.clear();
        self.text = Text::default();
    }

    fn audio(&mut self, samples: Vec<f32>) {
        let before = self.text.clone();
        self.recorded.extend_from_slice(&samples);
        self.pending.extend(samples);
        let Some((_, Some(session))) = &mut self.active else {
            return;
        };
        let mut used = 0;
        let mut result = Ok(());
        while result.is_ok() && self.pending.len() - used >= PACKET {
            result = session
                .push(&self.pending[used..used + PACKET])
                .map(|events| self.text.apply(&events));
            used += PACKET;
        }
        self.pending.drain(..used);
        match result {
            Ok(()) if self.text != before => (self.output)(Output::Text {
                id: self.current,
                text: self.text.clone(),
            }),
            Ok(()) => {}
            Err(error) => {
                if !self.fall_back(&error) {
                    self.broke(error);
                }
            }
        }
    }

    /// A card that failed mid-dictation hands over to the processor, which hears the
    /// recording from its start: nothing said is lost.
    fn fall_back(&mut self, error: &speech_core::Error) -> bool {
        let Some((spec, _)) = &self.active else {
            return false;
        };
        let mut spec = spec.clone();
        let Source::Gigaam(_, cuda @ Cuda::On(_)) = &mut spec.source else {
            return false;
        };
        log::error!("CUDA failed during a dictation: {error}");
        *cuda = Cuda::Blocked(cuda::FAILED.into());
        // The dead engine goes first; choosing the card again tries it again.
        if let Some((_, session)) = &mut self.active {
            *session = None;
        }
        let Ok(mut session) = (self.load)(&spec) else {
            return false;
        };
        session.reset();
        let live = session.live();
        let id = spec.id.clone();
        self.active = Some((spec, Some(session)));
        self.report_ready(id, live);
        self.text = Text::default();
        self.pending.clear();
        let recorded = std::mem::take(&mut self.recorded);
        self.audio(recorded);
        true
    }

    fn finish(&mut self) {
        let started = Instant::now();
        let pending = std::mem::take(&mut self.pending);
        let Some((_, Some(session))) = &mut self.active else {
            return;
        };
        let text = &mut self.text;
        let result = (if pending.is_empty() {
            Ok(Vec::new())
        } else {
            session.push(&pending)
        })
        .and_then(|events| {
            text.apply(&events);
            text.apply(&session.finish()?);
            Ok(())
        });
        match result {
            Ok(()) => {
                log::info!("finish took {} ms", started.elapsed().as_millis());
                let output = Output::Done {
                    id: self.current,
                    text: std::mem::take(&mut self.text),
                    audio: std::mem::take(&mut self.recorded),
                };
                (self.output)(output);
                self.ended();
            }
            Err(error) => {
                // The last samples are in the recording already.
                if self.fall_back(&error) {
                    self.finish();
                } else {
                    self.broke(error);
                }
            }
        }
    }

    fn broke(&mut self, error: speech_core::Error) {
        log::error!("{error}");
        let id = self.current;
        // An engine that failed is started afresh next time.
        if let Some((spec, session)) = &mut self.active
            && matches!(spec.source, Source::Gguf(_))
        {
            *session = None;
        }
        (self.output)(Output::Failed {
            id,
            failure: Failure::Recognition,
        });
        self.ended();
    }

    /// The dictation is over: a model that waited for that takes its place.
    fn ended(&mut self) {
        self.current = 0;
        self.pending.clear();
        self.recorded = Vec::new();
        if let Some((spec, loaded)) = self.ready.take() {
            self.replace(spec, loaded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use speech_core::{SegmentId, Transcript};

    fn transcript(text: &str) -> Transcript {
        Transcript {
            segment: SegmentId {
                generation: 1,
                index: 0,
            },
            start_ms: 0,
            end_ms: 0,
            text: text.into(),
            stable_len: 0,
            words: Vec::new(),
        }
    }

    #[test]
    fn finals_accumulate_and_partials_replace() {
        let mut text = Text::default();
        text.apply(&[Event::Partial(transcript("один"))]);
        text.apply(&[Event::Partial(transcript("один два"))]);
        assert_eq!(
            (text.confirmed().as_str(), text.all().as_str()),
            ("", "один два")
        );
        let mut growing = transcript("один два");
        growing.stable_len = "один ".len();
        text.apply(&[Event::Partial(growing)]);
        assert_eq!(text.confirmed(), "один");
        text.apply(&[
            Event::Final(transcript("Один, два.")),
            Event::Partial(transcript("Три")),
        ]);
        assert_eq!(text.confirmed(), "Один, два.");
        assert_eq!(text.all(), "Один, два. Три");
        text.apply(&[Event::Final(transcript("Три."))]);
        assert_eq!(text.all(), "Один, два. Три.");
    }

    /// Fake models: the loader follows a script, a session says which model it is.
    mod switching {
        use super::*;
        use crate::models::{Source, Spec};
        use speech_core::wire;
        use std::{
            collections::{HashMap, VecDeque},
            sync::Mutex,
            time::Duration,
        };

        struct Fake(String);

        impl StreamingSession for Fake {
            fn push(&mut self, samples: &[f32]) -> speech_core::Result<Vec<Event>> {
                if self.0 == "crashes" && samples.len() == PACKET {
                    return Err(speech_core::Error::Runtime("gone".into()));
                }
                Ok(Vec::new())
            }
            fn finish(&mut self) -> speech_core::Result<Vec<Event>> {
                if self.0 == "crashes" {
                    return Err(speech_core::Error::Runtime("gone".into()));
                }
                Ok(vec![Event::Final(transcript(&self.0))])
            }
            fn reset(&mut self) {}
        }

        fn spec(id: &str) -> Spec {
            Spec {
                id: id.into(),
                source: Source::Gguf(wire::Load {
                    model: id.into(),
                    language: String::new(),
                    live: true,
                    memory_mib: 0,
                    device: String::new(),
                }),
            }
        }

        type Failures = Arc<Mutex<HashMap<String, VecDeque<LoadError>>>>;

        struct Rig {
            recognizer: Recognizer,
            out: mpsc::Receiver<String>,
            loads: Arc<Mutex<Vec<String>>>,
            failures: Failures,
            gate: Arc<Mutex<()>>,
            /// Samples each finished dictation came with.
            audio: Arc<Mutex<Vec<usize>>>,
        }

        fn rig() -> Rig {
            let loads: Arc<Mutex<Vec<String>>> = Arc::default();
            let failures: Failures = Arc::default();
            let gate: Arc<Mutex<()>> = Arc::default();
            let (seen, plan, held) = (loads.clone(), failures.clone(), gate.clone());
            let load: Loader = Arc::new(move |spec: &Spec| {
                seen.lock().unwrap().push(spec.id.clone());
                drop(held.lock().unwrap());
                let next = plan
                    .lock()
                    .unwrap()
                    .get_mut(&spec.id)
                    .and_then(VecDeque::pop_front);
                match next {
                    Some(error) => Err(error),
                    None => Ok(Box::new(Fake(spec.id.clone())) as Session),
                }
            });
            let audio: Arc<Mutex<Vec<usize>>> = Arc::default();
            let heard = audio.clone();
            let (sender, out) = mpsc::channel();
            let recognizer = Recognizer::spawn(load, move |output| {
                let said = match output {
                    Output::Loading(id) => format!("loading {id}"),
                    Output::Ready { id, .. } => format!("ready {id}"),
                    Output::Unloaded { id } => format!("unloaded for {id}"),
                    Output::LoadFailed { id, active, .. } => {
                        format!("failed {id}, active {}", active.unwrap_or_default())
                    }
                    Output::Text { .. } => return,
                    Output::Done { text, audio, .. } => {
                        heard.lock().unwrap().push(audio.len());
                        format!("done {}", text.all())
                    }
                    Output::Failed { failure, .. } => format!("error {failure:?}"),
                };
                let _ = sender.send(said);
            });
            Rig {
                recognizer,
                out,
                loads,
                failures,
                gate,
                audio,
            }
        }

        impl Rig {
            fn fail(&self, id: &str, error: LoadError) {
                let mut failures = self.failures.lock().unwrap();
                failures.entry(id.into()).or_default().push_back(error);
            }

            fn expect(&self, lines: &[&str]) {
                for line in lines {
                    let said = self.out.recv_timeout(Duration::from_secs(5)).unwrap();
                    assert_eq!(&said, line);
                }
            }

            fn dictate(&self, id: u64) {
                self.recognizer.start(id);
                self.recognizer.audio(id, vec![0.0; 100]);
                self.recognizer.finish(id);
            }
        }

        #[test]
        fn a_dictation_comes_with_its_own_audio() {
            let rig = rig();
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "ready a"]);
            rig.recognizer.start(1);
            rig.recognizer.audio(1, vec![0.0; 3000]);
            rig.recognizer.audio(1, vec![0.0; 100]);
            rig.recognizer.finish(1);
            rig.expect(&["done a"]);
            // A dictation that was cancelled leaves nothing behind for the next one.
            rig.recognizer.start(2);
            rig.recognizer.audio(2, vec![0.0; 500]);
            rig.recognizer.cancel(2);
            rig.dictate(3);
            rig.expect(&["done a"]);
            assert_eq!(*rig.audio.lock().unwrap(), [3100, 100]);
        }

        #[test]
        fn the_old_model_works_while_the_new_one_loads() {
            let rig = rig();
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "ready a"]);
            let held = rig.gate.lock().unwrap();
            rig.recognizer.switch(spec("b"));
            rig.expect(&["loading b"]);
            rig.dictate(1);
            rig.expect(&["done a"]);
            drop(held);
            rig.expect(&["ready b"]);
            rig.dictate(2);
            rig.expect(&["done b"]);
        }

        #[test]
        fn a_model_is_never_replaced_during_a_dictation() {
            let rig = rig();
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "ready a"]);
            rig.recognizer.start(1);
            rig.recognizer.switch(spec("b"));
            rig.expect(&["loading b"]);
            std::thread::sleep(Duration::from_millis(100));
            assert!(rig.out.try_recv().is_err());
            rig.recognizer.finish(1);
            rig.expect(&["done a", "ready b"]);
            // A cancelled dictation lets the waiting model in too.
            rig.recognizer.start(2);
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a"]);
            std::thread::sleep(Duration::from_millis(100));
            rig.recognizer.cancel(2);
            rig.expect(&["ready a"]);
        }

        #[test]
        fn the_last_choice_wins() {
            let rig = rig();
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "ready a"]);
            let held = rig.gate.lock().unwrap();
            rig.recognizer.switch(spec("b"));
            rig.recognizer.switch(spec("c"));
            rig.expect(&["loading b", "loading c"]);
            drop(held);
            rig.expect(&["loading c", "ready c"]);
            assert_eq!(*rig.loads.lock().unwrap(), ["a", "b", "c"]);
            // Back to the one in use: nothing is loaded.
            rig.recognizer.switch(spec("c"));
            rig.expect(&["ready c"]);
            assert_eq!(rig.loads.lock().unwrap().len(), 3);
        }

        #[test]
        fn a_failure_keeps_the_old_model() {
            let rig = rig();
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "ready a"]);
            rig.fail("b", LoadError::Failed("bad".into()));
            rig.recognizer.switch(spec("b"));
            rig.expect(&["loading b", "failed b, active a"]);
            rig.dictate(1);
            rig.expect(&["done a"]);
        }

        #[test]
        fn without_room_for_both_the_old_one_goes_first_and_comes_back_on_failure() {
            let rig = rig();
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "ready a"]);
            rig.fail("big", LoadError::NoMemory("full".into()));
            rig.recognizer.switch(spec("big"));
            rig.expect(&["loading big", "unloaded for big", "ready big"]);
            rig.fail("huge", LoadError::NoMemory("full".into()));
            rig.fail("huge", LoadError::NoMemory("still".into()));
            rig.recognizer.switch(spec("huge"));
            rig.expect(&[
                "loading huge",
                "unloaded for huge",
                "failed huge, active big",
            ]);
            rig.dictate(1);
            rig.expect(&["done big"]);
        }

        /// The same model, asked to run elsewhere.
        fn moved(id: &str, device: &str) -> Spec {
            let mut moved = spec(id);
            if let Source::Gguf(request) = &mut moved.source {
                request.device = device.into();
            }
            moved
        }

        #[test]
        fn a_device_change_waits_for_the_dictation_and_survives_a_failure() {
            let rig = rig();
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "ready a"]);
            rig.recognizer.start(1);
            rig.recognizer.switch(moved("a", "cpu"));
            rig.expect(&["loading a"]);
            std::thread::sleep(Duration::from_millis(100));
            assert!(rig.out.try_recv().is_err());
            rig.recognizer.finish(1);
            rig.expect(&["done a", "ready a"]);
            // The new device fails: the model stays where it is and works.
            rig.fail("a", LoadError::Failed("bad driver".into()));
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "failed a, active a"]);
            rig.dictate(2);
            rig.expect(&["done a"]);
            // No room beside its own copy: that one goes first, and returns on failure.
            rig.fail("a", LoadError::NoMemory("full".into()));
            rig.fail("a", LoadError::NoMemory("still".into()));
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "unloaded for a", "failed a, active a"]);
            rig.dictate(3);
            rig.expect(&["done a"]);
        }

        #[test]
        fn a_missing_model_is_tried_again_at_the_next_dictation() {
            let rig = rig();
            rig.fail("a", LoadError::Failed("no files".into()));
            rig.fail("a", LoadError::Failed("no files".into()));
            rig.recognizer.switch(spec("a"));
            rig.expect(&["loading a", "failed a, active "]);
            rig.dictate(1);
            rig.expect(&["failed a, active ", "error Model"]);
            rig.dictate(2);
            rig.expect(&["ready a", "done a"]);
        }

        #[test]
        fn a_card_that_fails_mid_dictation_loses_nothing() {
            for (samples, fails) in [(PACKET * 2, "push"), (100, "finish")] {
                let load: Loader = Arc::new(|spec: &Spec| {
                    let on_card = matches!(spec.source, Source::Gigaam(_, Cuda::On(_)));
                    let name = if on_card { "crashes" } else { "processor" };
                    Ok(Box::new(Fake(name.into())) as Session)
                });
                let (sender, out) = mpsc::channel();
                let recognizer = Recognizer::spawn(load, move |output| {
                    let _ = sender.send(match output {
                        Output::Ready { id, .. } => format!("ready {id}"),
                        Output::Done { text, audio, .. } => {
                            format!("done {} {}", text.all(), audio.len())
                        }
                        Output::Failed { .. } => "error".into(),
                        _ => return,
                    });
                });
                recognizer.switch(on_card());
                recognizer.start(1);
                recognizer.audio(1, vec![0.0; samples]);
                recognizer.finish(1);
                let said: Vec<_> = (0..3)
                    .map(|_| out.recv_timeout(Duration::from_secs(5)).unwrap())
                    .collect();
                let done = format!("done processor {samples}");
                assert_eq!(said, ["ready g", "ready g", done.as_str()], "{fails}");
            }
        }

        fn on_card() -> Spec {
            let card = device::Info {
                class: device::Class::Card,
                pci: String::new(),
                uuid: String::new(),
                free_mib: 0,
                total_mib: 0,
                name: String::new(),
            };
            Spec {
                id: "g".into(),
                source: Source::Gigaam(
                    ModelDescription {
                        family: String::new(),
                        directory: Default::default(),
                        threads: 1,
                        device: Default::default(),
                        profile_prefix: None,
                    },
                    Cuda::On(cuda::Target {
                        card,
                        component: Default::default(),
                    }),
                ),
            }
        }

        #[test]
        fn a_crashed_engine_is_started_again() {
            let rig = rig();
            rig.recognizer.switch(spec("crashes"));
            rig.expect(&["loading crashes", "ready crashes"]);
            rig.dictate(1);
            rig.expect(&["error Recognition"]);
            rig.dictate(2);
            rig.expect(&["ready crashes", "error Recognition"]);
            assert_eq!(rig.loads.lock().unwrap().len(), 2);
        }
    }
}
