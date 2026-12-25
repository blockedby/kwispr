//! GGUF models through transcribe.cpp. Streaming models give partial captions while audio
//! arrives; the others gather it and recognize in `finish`.

use std::path::Path;

use transcribe_cpp::{
    Backend, Device, DeviceType, DiarizeOptions, DiarizeSession, DiarizeSessionOptions,
    DiarizeStream, DiarizeUpdate, Model, ModelOptions, RunOptions, Session, SessionOptions, Stream,
    StreamOptions,
};

use crate::{
    device::{self, Choice, Class},
    pieces,
    remote::LoadError,
    wire, Error, Event, Result, SegmentId, StreamingSession, Transcript, Turn, Word, SAMPLE_RATE,
};

/// Mean square of 100 ms, about -72 dBFS, below which there is nothing to recognize. Quiet
/// far-field speech reaches only -66 dBFS, so this stops dead input and not soft voices.
const QUIET_ENERGY: f32 = 0.000_000_063;
const WINDOW: usize = SAMPLE_RATE as usize / 10;
/// Recordings without anything above the noise floor make some models invent text.
fn silent(samples: &[f32]) -> bool {
    samples
        .chunks(WINDOW)
        .all(|w| w.iter().map(|s| s * s).sum::<f32>() < QUIET_ENERGY * w.len() as f32)
}

/// CPU threads of a model on a GPU and of one on the processor; `KWISPR_ENGINE_THREADS`
/// overrides both. The library's own choice is every logical CPU, which spins against
/// whatever else the machine is doing.
const GPU_THREADS: i32 = 2;
const CPU_THREADS: i32 = 4;

fn threads(device: &Device) -> i32 {
    let chosen = std::env::var("KWISPR_ENGINE_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(if device.device_type == DeviceType::Cpu {
            CPU_THREADS
        } else {
            GPU_THREADS
        });
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    chosen.min(i32::try_from(cores).unwrap_or(i32::MAX))
}

fn info(device: &Device) -> device::Info {
    device::Info {
        class: match device.device_type {
            DeviceType::Gpu | DeviceType::Accel => Class::Card,
            DeviceType::Igpu => Class::Integrated,
            DeviceType::Cpu | DeviceType::Unknown => Class::Processor,
        },
        pci: device.device_id.clone().unwrap_or_default(),
        uuid: device.device_uuid.clone().unwrap_or_default(),
        free_mib: device.memory_free >> 20,
        total_mib: device.memory_total >> 20,
        name: device.description.clone(),
    }
}

/// Every device, best first: a discrete GPU, then an integrated one, then the processor.
/// `KWISPR_ENGINE_DEVICE=cpu` keeps to the processor.
fn available() -> Vec<Device> {
    let cpu_only = std::env::var("KWISPR_ENGINE_DEVICE").is_ok_and(|v| v == "cpu");
    let rank = |d: &Device| match d.device_type {
        DeviceType::Gpu => 0,
        DeviceType::Accel => 1,
        DeviceType::Igpu => 2,
        DeviceType::Cpu => 3,
        DeviceType::Unknown => 4,
    };
    let mut devices: Vec<Device> = transcribe_cpp::devices()
        .into_iter()
        .filter(|d| !cpu_only || d.device_type == DeviceType::Cpu)
        .filter(|d| d.device_type != DeviceType::Unknown)
        .collect();
    devices.sort_by_key(|d| (rank(d), u64::MAX - d.memory_total));
    devices
}

pub fn devices() -> Vec<device::Info> {
    if transcribe_cpp::init_backends_default().is_err() {
        return Vec::new();
    }
    available().iter().map(info).collect()
}

/// What a model may be loaded on: everything, best first, for the automatic choice and for a
/// chosen device that is not there; a chosen device that is there, and nothing else.
fn candidates(choice: &Choice) -> Vec<Device> {
    let devices = available();
    let infos: Vec<_> = devices.iter().map(info).collect();
    match choice.find(&infos) {
        Some(index) => vec![devices[index].clone()],
        None => devices,
    }
}

/// Loads with `load` on the asked device, or on the best one that takes the model.
fn on_best_device<T>(
    request: &wire::Load,
    load: impl Fn(Device) -> std::result::Result<T, LoadError>,
) -> std::result::Result<T, LoadError> {
    transcribe_cpp::init_backends_default().map_err(model_error)?;
    let mut failure = LoadError::Failed("no compute device".into());
    for device in candidates(&Choice::parse(&request.device)) {
        let need = u64::from(request.memory_mib) << 20;
        let discrete = device.device_type == DeviceType::Gpu;
        // Vulkan spills over into host memory instead of failing, which is far too slow.
        if discrete && need > 0 && device.memory_free < need {
            return Err(LoadError::NoMemory(format!(
                "{} MiB free on {}, about {} needed",
                device.memory_free >> 20,
                device.description,
                request.memory_mib
            )));
        }
        match load(device.clone()) {
            Ok(loaded) => return Ok(loaded),
            Err(error) => {
                eprintln!("cannot load on {}: {error}", device.description);
                if discrete && format!("{error}").to_lowercase().contains("memory") {
                    return Err(LoadError::NoMemory(error.to_string()));
                }
                failure = error;
            }
        }
    }
    Err(failure)
}

fn model_options(device: &Device) -> ModelOptions {
    ModelOptions {
        backend: if device.device_type == DeviceType::Cpu {
            Backend::Cpu
        } else {
            Backend::Auto
        },
        device: Some(device.clone()),
        ..Default::default()
    }
}

/// Words from the tokens of a model that times only those, such as GigaAM. A token that
/// begins with a space or `▁` begins a word. Nothing if the tokens do not spell the text.
fn from_tokens<'a>(
    tokens: impl Iterator<Item = (i64, i64, &'a str)>,
    text: &str,
) -> Vec<(i64, i64, String)> {
    let mut words: Vec<(i64, i64, String)> = Vec::new();
    let mut apart = true;
    for (start, end, token) in tokens {
        let token = token.replace('▁', " ");
        apart |= token.starts_with(' ');
        let letters = token.trim();
        if !letters.is_empty() {
            match words.last_mut() {
                Some(word) if !apart => {
                    word.1 = word.1.max(end);
                    word.2.push_str(letters);
                }
                _ => words.push((start, end, letters.to_owned())),
            }
            apart = false;
        }
        apart |= token.ends_with(' ');
    }
    let spelled = words.iter().map(|w| w.2.as_str());
    if spelled.eq(text.split_whitespace()) {
        words
    } else {
        Vec::new()
    }
}

pub struct CppSession {
    // Declared before the session it borrows, so that it is dropped first.
    stream: Option<Stream<'static>>,
    session: Box<Session>,
    run: RunOptions,
    live: bool,
    audio: Vec<f32>,
    /// Longest recording the model takes in one run, in samples; 0 is no limit.
    limit: usize,
    generation: u32,
    pushed: u64,
    finished: bool,
    device: device::Info,
}

fn model_error(error: impl std::fmt::Display) -> LoadError {
    LoadError::Failed(error.to_string())
}

impl CppSession {
    /// Loads on the asked device, or on the best one there is, and recognizes a moment of
    /// silence, so that the first dictation does not pay for it.
    pub fn load(request: &wire::Load) -> std::result::Result<Self, LoadError> {
        on_best_device(request, |device| Self::load_on(request, device))
    }

    fn load_on(request: &wire::Load, device: Device) -> std::result::Result<Self, LoadError> {
        let model = Model::load_with(Path::new(&request.model), &model_options(&device))
            .map_err(model_error)?;
        let capabilities = model.capabilities().map_err(model_error)?;
        if request.live && !capabilities.supports_streaming {
            return Err(LoadError::Failed("the model cannot stream".into()));
        }
        // Models spell the language differently; a model without the asked one decides itself.
        let asked = request.language.as_str();
        let short = asked.split('-').next().unwrap_or(asked);
        let language = [asked, short]
            .into_iter()
            .find(|code| capabilities.languages.iter().any(|l| l == code))
            .map(str::to_owned);
        let run = RunOptions {
            language,
            ..Default::default()
        };
        let options = SessionOptions {
            n_threads: threads(&device),
            ..Default::default()
        };
        let session = model.session_with(&options).map_err(model_error)?;
        let mut loaded = Self {
            stream: None,
            session: Box::new(session),
            run,
            live: request.live,
            audio: Vec::new(),
            limit: usize::try_from(capabilities.max_audio_ms.max(0)).unwrap_or(0)
                * (SAMPLE_RATE as usize / 1000),
            generation: 0,
            pushed: 0,
            finished: false,
            device: info(&device),
        };
        let quiet = vec![0.0; SAMPLE_RATE as usize];
        if loaded.live {
            loaded.feed(&quiet).map_err(model_error)?;
        } else {
            loaded
                .session
                .run(&quiet, &loaded.run)
                .map_err(model_error)?;
        }
        loaded.reset();
        Ok(loaded)
    }

    /// The device the model runs on.
    pub fn info(&self) -> &device::Info {
        &self.device
    }

    fn stream(&mut self) -> Result<&mut Stream<'static>> {
        if self.stream.is_none() {
            let stream = self
                .session
                .stream(&self.run, &StreamOptions::default())
                .map_err(|e| Error::Runtime(e.to_string()))?;
            // SAFETY: the stream borrows the boxed session, which never moves. It is stored
            // beside it, dropped before it, and the session is not touched while it exists.
            let stream = unsafe { std::mem::transmute::<Stream<'_>, Stream<'static>>(stream) };
            self.stream = Some(stream);
        }
        Ok(self.stream.as_mut().expect("set above"))
    }

    fn feed(&mut self, samples: &[f32]) -> Result<bool> {
        let update = self
            .stream()?
            .feed(samples)
            .map_err(|e| Error::Runtime(e.to_string()))?;
        Ok(update.committed_changed || update.tentative_changed)
    }

    fn transcript(&self, text: &str, stable: usize) -> Transcript {
        Transcript {
            segment: SegmentId {
                generation: self.generation,
                index: 0,
            },
            start_ms: 0,
            end_ms: self.pushed * 1000 / u64::from(SAMPLE_RATE),
            text: text.to_owned(),
            stable_len: stable,
            words: Vec::new(),
        }
    }

    /// The text and its times as the model reports them: words, or segments from a model
    /// that times no smaller unit, or nothing.
    fn recognize(&mut self) -> Result<(String, Vec<Word>)> {
        let audio = std::mem::take(&mut self.audio);
        let mut text = String::new();
        let mut words = Vec::new();
        let mut before = 0;
        for piece in pieces(&audio, self.limit) {
            let offset = (before * 1000 / SAMPLE_RATE as usize) as i64;
            before += piece.len();
            // A fragment of a tenth of a second carries no word.
            if piece.len() < WINDOW || silent(piece) {
                continue;
            }
            let result = self
                .session
                .run(piece, &self.run)
                .map_err(|e| Error::Runtime(e.to_string()))?;
            let spelled = from_tokens(
                (result.tokens.iter()).map(|t| (t.t0_ms, t.t1_ms, t.text.as_str())),
                &result.text,
            );
            let timed: Vec<(i64, i64, &str)> = if !result.words.is_empty() {
                (result.words.iter())
                    .map(|w| (w.t0_ms, w.t1_ms, w.text.as_str()))
                    .collect()
            } else if !spelled.is_empty() {
                (spelled.iter())
                    .map(|(start, end, text)| (*start, *end, text.as_str()))
                    .collect()
            } else {
                (result.segments.iter())
                    .map(|s| (s.t0_ms, s.t1_ms, s.text.as_str()))
                    .collect()
            };
            // A model without times leaves them all zero.
            if timed.iter().any(|&(_, end, _)| end > 0) {
                words.extend(timed.into_iter().map(|(start, end, text)| Word {
                    text: text.trim().to_owned(),
                    start_ms: (offset + start.max(0)) as u64,
                    end_ms: (offset + end.max(start).max(0)) as u64,
                }));
            }
            let part = result.text.trim();
            if !part.is_empty() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(part);
            }
        }
        Ok((text, words))
    }
}

impl StreamingSession for CppSession {
    fn push(&mut self, samples: &[f32]) -> Result<Vec<Event>> {
        if self.finished {
            return Err(Error::Finished);
        }
        self.pushed += samples.len() as u64;
        if !self.live {
            self.audio.extend_from_slice(samples);
            return Ok(Vec::new());
        }
        if !self.feed(samples)? {
            return Ok(Vec::new());
        }
        let text = self.stream()?.text();
        let shown = text.display();
        let stable = if shown.starts_with(&text.committed) {
            text.committed.trim().len()
        } else {
            0
        };
        let shown = shown.trim();
        let mut stable = stable.min(shown.len());
        while !shown.is_char_boundary(stable) {
            stable -= 1;
        }
        Ok(vec![Event::Partial(self.transcript(shown, stable))])
    }

    fn finish(&mut self) -> Result<Vec<Event>> {
        if std::mem::replace(&mut self.finished, true) {
            return Ok(Vec::new());
        }
        let mut words = Vec::new();
        let text = if !self.live {
            let (text, timed) = self.recognize()?;
            words = timed;
            text
        } else if let Some(stream) = self.stream.as_mut() {
            stream
                .finalize()
                .map_err(|e| Error::Runtime(e.to_string()))?;
            let text = stream.text().full.trim().to_owned();
            self.stream = None;
            text
        } else {
            String::new()
        };
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut transcript = self.transcript(&text, text.len());
        transcript.words = words;
        Ok(vec![Event::Final(transcript)])
    }

    fn reset(&mut self) {
        self.stream = None;
        self.audio = Vec::new();
        self.generation += 1;
        self.pushed = 0;
        self.finished = false;
    }

    fn live(&self) -> bool {
        self.live
    }
}

/// Who speaks when, over a recording of any length: audio is pushed piece by piece and only
/// the model's bounded speaker cache and the turns found so far are kept, so a speaker is the
/// same from the first piece to the last. The model has no setting for how many there are.
pub struct CppDiarizer {
    // Declared before the session it borrows, so that it is dropped first.
    stream: Option<DiarizeStream<'static>>,
    session: Box<DiarizeSession>,
    finished: bool,
    device: device::Info,
}

fn turns(update: DiarizeUpdate) -> Vec<Turn> {
    let mut turns: Vec<Turn> = (update.segments.iter())
        .map(|s| Turn {
            speaker: s.speaker_id.max(0) as u32,
            start_ms: s.t0_ms.max(0) as u64,
            end_ms: s.t1_ms.max(s.t0_ms).max(0) as u64,
        })
        .collect();
    turns.sort_by_key(|t| (t.start_ms, t.speaker));
    turns
}

impl CppDiarizer {
    /// Loads on the same choice of device as recognition; only `model`, `memory_mib` and
    /// `device` of the request are used.
    pub fn load(request: &wire::Load) -> std::result::Result<Self, LoadError> {
        on_best_device(request, |device| {
            let model = Model::load_with(Path::new(&request.model), &model_options(&device))
                .map_err(model_error)?;
            let options = DiarizeSessionOptions {
                n_threads: threads(&device),
            };
            // A model of another kind is refused here.
            let session = model.diarize_session_with(&options).map_err(model_error)?;
            let mut loaded = Self {
                stream: None,
                session: Box::new(session),
                finished: false,
                device: info(&device),
            };
            loaded
                .push(&[0.0; SAMPLE_RATE as usize])
                .map_err(model_error)?;
            loaded.reset();
            Ok(loaded)
        })
    }

    pub fn info(&self) -> &device::Info {
        &self.device
    }

    fn stream(&mut self) -> Result<&mut DiarizeStream<'static>> {
        if self.stream.is_none() {
            // The default preset is the offline one, the most accurate.
            let stream = self
                .session
                .stream(&DiarizeOptions::default())
                .map_err(|e| Error::Runtime(e.to_string()))?;
            // SAFETY: as for `CppSession`: the session is boxed, outlives the stream and is
            // not touched while it exists.
            let stream =
                unsafe { std::mem::transmute::<DiarizeStream<'_>, DiarizeStream<'static>>(stream) };
            self.stream = Some(stream);
        }
        Ok(self.stream.as_mut().expect("set above"))
    }

    pub fn push(&mut self, samples: &[f32]) -> Result<()> {
        if self.finished {
            return Err(Error::Finished);
        }
        self.stream()?
            .feed(samples)
            .map_err(|e| Error::Runtime(e.to_string()))?;
        Ok(())
    }

    /// Every turn of the recording, by start time.
    pub fn finish(&mut self) -> Result<Vec<Turn>> {
        if std::mem::replace(&mut self.finished, true) {
            return Err(Error::Finished);
        }
        let Some(mut stream) = self.stream.take() else {
            return Ok(Vec::new());
        };
        let update = stream.flush().map_err(|e| Error::Runtime(e.to_string()))?;
        Ok(turns(update))
    }

    pub fn reset(&mut self) {
        self.stream = None;
        self.finished = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_joined_into_words_that_spell_the_text() {
        let tokens = [
            (40, 80, "▁при"),
            (80, 120, "вет"),
            (120, 160, ","),
            (400, 440, " мир"),
        ];
        assert_eq!(
            from_tokens(tokens.into_iter(), "привет, мир"),
            [
                (40, 160, "привет,".to_owned()),
                (400, 440, "мир".to_owned())
            ]
        );
        assert!(from_tokens(tokens.into_iter(), "другое").is_empty());
    }

    #[test]
    fn silence_is_recognized_as_nothing() {
        assert!(silent(&[0.0002; 16_000]));
        assert!(!silent(&[0.0005; 16_000]));
        let mut speech = vec![0.0; 16_000];
        speech[8000..9600].fill(0.1);
        assert!(!silent(&speech));
    }

    #[test]
    fn long_audio_is_cut_at_a_quiet_place() {
        let mut audio = vec![0.5; 300_000];
        audio[140_000..143_200].fill(0.0);
        let parts = pieces(&audio, 160_000);
        assert_eq!(parts.len(), 2);
        assert!(
            (140_000..143_200).contains(&parts[0].len()),
            "{}",
            parts[0].len()
        );
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), audio.len());
        assert_eq!(pieces(&audio, 0).len(), 1);
    }
}
