//! The queue of files to transcribe. It has its own thread, takes one file at a time and
//! hands the recognition service one stretch at a time, so a dictation waits for no more
//! than that. It outlives the window.

pub mod media;
pub mod speakers;
#[cfg(test)]
mod tests;
pub mod text;
pub mod voices;

use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use speech_core::{Word, pieces};

use crate::{
    service::{self, PIECE, Service},
    words::Vocabulary,
};
use media::{Decoder, Tools};
use std::ops::Range;
use text::{Phrase, Written};
use voices::{Embedder, Prints, Stretches, Voices};

const RATE: u64 = speech_core::SAMPLE_RATE as u64;
/// An estimate is shown after this much work.
const ESTIMATE_AFTER: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// The file is being looked at.
    Reading,
    /// It has several sound tracks and waits to be told which.
    Choosing,
    Waiting,
    Running,
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
    /// `None` is the default model.
    pub model: Option<String>,
    pub tracks: Vec<String>,
    /// Counted from 0.
    pub track: usize,
    pub duration_ms: Option<u64>,
    pub done_ms: u64,
    pub state: State,
    pub phrases: Arc<Vec<Phrase>>,
    /// Where the result was saved.
    pub folder: Option<PathBuf>,
    /// What went wrong with a result that is otherwise whole.
    pub warning: Option<String>,
    pub remaining: Option<Duration>,
    /// What speakers 1, 2, … are called; empty until a name is typed.
    pub names: Arc<Vec<String>>,
    /// Whose voice a speaker's sounds like, until the user says. Never in a result.
    pub suggested: Vec<(u32, String)>,
    /// The speakers whose voice was remembered from this file.
    pub remembered: Vec<u32>,
    /// The voice of speakers 1, 2, …; only in memory.
    heard: Arc<Vec<Stretches>>,
    /// Why the text is not split by speaker, though that was asked for.
    pub unsplit: Option<String>,
    /// The speakers are being settled, after the last word.
    pub splitting: bool,
    /// The raw words, from which the phrases are made again once speakers are known.
    words: Arc<Vec<Word>>,
    /// The files the result was saved to.
    written: Vec<Written>,
    /// How much sound is recognized already; a retry goes on from here.
    done_samples: u64,
    /// Grows with every start and cancel, so that an abandoned run changes nothing.
    run: u64,
    /// Grows with every change, so that equal views are told apart cheaply.
    revision: u64,
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        (self.id, self.revision) == (other.id, other.revision)
    }
}

impl Item {
    /// Whether there is enough of this speaker's voice to remember it.
    pub fn can_remember(&self, speaker: u32) -> bool {
        !self.voice(speaker).0.is_empty()
    }

    /// The prints from what is still theirs.
    fn voice(&self, speaker: u32) -> Prints {
        let Some(heard) = (speaker as usize)
            .checked_sub(1)
            .and_then(|i| self.heard.get(i))
        else {
            return Prints::default();
        };
        let theirs = |at: u64| {
            (self.phrases.iter())
                .find(|p| p.start_ms <= at && at < p.end_ms)
                .is_none_or(|p| p.speaker == Some(speaker))
        };
        Prints(
            (heard.0.iter())
                .filter(|(a, b, _)| theirs((a + b) / 2))
                .map(|(_, _, print)| print.clone())
                .collect(),
        )
    }

    pub fn active(&self) -> bool {
        matches!(self.state, State::Reading | State::Waiting | State::Running)
    }

    pub fn percent(&self) -> Option<u32> {
        let whole = self.duration_ms?.max(1);
        Some((self.done_ms * 100 / whole).min(99) as u32)
    }
}

#[derive(Default)]
struct Items {
    list: Vec<Item>,
    next: u64,
    /// Transcribed and not yet asked about.
    finished: Vec<u64>,
}

struct Shared {
    items: Mutex<Items>,
    wake: Condvar,
    service: Service,
    tools: Tools,
    /// Where results are saved.
    root: PathBuf,
    diarizer: speakers::Loader,
    voices: Voices,
    /// Whose voices are remembered.
    known: Mutex<Vec<String>>,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Items> {
        self.items.lock().expect("no panic while holding it")
    }

    /// Changes an item if it still is there, and says so.
    fn edit(&self, id: u64, run: Option<u64>, change: impl FnOnce(&mut Item)) -> bool {
        let found = {
            let mut items = self.lock();
            let item = items.list.iter_mut().find(|i| i.id == id);
            match item {
                Some(item) if run.is_none_or(|run| item.run == run) => {
                    change(item);
                    item.revision += 1;
                    true
                }
                _ => false,
            }
        };
        if found {
            self.wake.notify_all();
            (self.changed)();
        }
        found
    }
}

#[derive(Clone)]
pub struct Queue {
    shared: Arc<Shared>,
}

impl Queue {
    pub fn new(
        service: Service,
        tools: Tools,
        root: PathBuf,
        diarizer: speakers::Loader,
        voices: Voices,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            items: Mutex::default(),
            wake: Condvar::new(),
            service,
            tools,
            root,
            diarizer,
            known: Mutex::new(voices.store.names()),
            voices,
            changed: Box::new(changed),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("files".into())
            .spawn(move || work(&worker))
            .expect("the files thread starts");
        Self { shared }
    }

    pub fn items(&self) -> Vec<Item> {
        self.shared.lock().list.clone()
    }

    /// The files transcribed since the last call.
    pub fn take_finished(&self) -> Vec<Item> {
        let mut items = self.shared.lock();
        let ids = std::mem::take(&mut items.finished);
        let done = items.list.iter().filter(|i| ids.contains(&i.id));
        done.cloned().collect()
    }

    pub fn add(&self, path: PathBuf, model: Option<String>) {
        let id = {
            let mut items = self.shared.lock();
            items.next += 1;
            let id = items.next;
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into(),
            );
            items.list.push(Item {
                id,
                path: path.clone(),
                name,
                model,
                tracks: Vec::new(),
                track: 0,
                duration_ms: None,
                done_ms: 0,
                state: State::Reading,
                phrases: Arc::default(),
                folder: None,
                warning: None,
                remaining: None,
                names: Arc::default(),
                suggested: Vec::new(),
                remembered: Vec::new(),
                heard: Arc::default(),
                unsplit: None,
                splitting: false,
                words: Arc::default(),
                written: Vec::new(),
                done_samples: 0,
                run: 0,
                revision: 0,
            });
            id
        };
        (self.shared.changed)();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            if is_transcript(&path) {
                reopen(&shared, id, &path);
                return;
            }
            let info = media::probe(&shared.tools, &path);
            shared.edit(id, Some(0), |item| match info {
                Ok(info) => {
                    item.duration_ms = info.duration_ms;
                    item.state = if info.tracks.len() > 1 {
                        State::Choosing
                    } else {
                        State::Waiting
                    };
                    item.tracks = info.tracks;
                }
                Err(error) => item.state = State::Failed(error.message().into()),
            });
        });
    }

    /// Picks the sound track of a file that has several.
    pub fn choose_track(&self, id: u64, track: usize) {
        self.shared.edit(id, None, |item| {
            if item.state == State::Choosing && track < item.tracks.len() {
                item.track = track;
                item.state = State::Waiting;
            }
        });
    }

    /// Stops a file; what is recognized of it stays.
    pub fn cancel(&self, id: u64) {
        self.shared.edit(id, None, |item| {
            if item.active() || item.state == State::Choosing {
                item.state = State::Cancelled;
                item.remaining = None;
                item.splitting = false;
                item.run += 1;
            }
        });
    }

    /// Goes on after an error or a cancel, or saves again a result that could not be.
    pub fn retry(&self, id: u64) {
        let Some(item) = self.items().into_iter().find(|i| i.id == id) else {
            return;
        };
        if item.state == State::Done && item.folder.is_none() {
            self.save(id, item.run);
        } else if item.state == State::Done && item.unsplit.is_some() {
            // The text is whole; the sound is only heard again for its speakers.
            self.shared
                .edit(id, None, |item| item.state = State::Waiting);
        } else if matches!(item.state, State::Cancelled | State::Failed(_)) {
            if item.tracks.is_empty() {
                // It could not even be looked at.
                self.remove(id);
                self.add(item.path, item.model);
            } else {
                self.shared.edit(id, None, |item| {
                    item.state = if item.tracks.len() > 1 && item.done_samples == 0 {
                        State::Choosing
                    } else {
                        State::Waiting
                    };
                });
            }
        }
    }

    /// Names a speaker. Two of one name are one person.
    /// Returns the number they have now.
    pub fn rename(&self, id: u64, speaker: u32, name: &str) -> u32 {
        let mut now = speaker;
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        self.shared.edit(id, None, |item| {
            let Some(index) = (speaker as usize).checked_sub(1) else {
                return;
            };
            let same = (item.names.iter().enumerate())
                .find(|(i, n)| *i != index && n.to_lowercase() == name.to_lowercase())
                .filter(|_| !name.is_empty())
                .map(|(i, _)| i as u32 + 1);
            // A typed name settles it, here and for whoever else it was suggested.
            if !name.is_empty() {
                (item.suggested)
                    .retain(|(s, n)| *s != speaker && n.to_lowercase() != name.to_lowercase());
            }
            if let Some(other) = same {
                now = other;
                item.suggested.retain(|(s, _)| *s != other);
                let heard = Arc::make_mut(&mut item.heard);
                heard.resize(
                    heard.len().max(speaker.max(other) as usize),
                    Stretches::default(),
                );
                let moved = std::mem::take(&mut heard[index]);
                heard[other as usize - 1].0.extend(moved.0);
            }
            let names = Arc::make_mut(&mut item.names);
            names.resize(names.len().max(speaker as usize), String::new());
            match same {
                Some(other) => {
                    names[index].clear();
                    for phrase in Arc::make_mut(&mut item.phrases) {
                        if phrase.speaker == Some(speaker) {
                            phrase.speaker = Some(other);
                        }
                    }
                }
                None => names[index] = name.clone(),
            }
        });
        self.resave(id);
        now
    }

    /// Takes the suggested name for the whole file, or drops it. The remembered voice
    /// stays as it was either way.
    pub fn suggestion(&self, id: u64, speaker: u32, accept: bool) {
        let mut name = None;
        self.shared.edit(id, None, |item| {
            if let Some(at) = item.suggested.iter().position(|(s, _)| *s == speaker) {
                name = Some(item.suggested.remove(at).1);
            }
        });
        if let Some(name) = name.filter(|_| accept) {
            self.rename(id, speaker, &name);
        }
    }

    /// Remembers the voice of a named speaker for later files. Only ever on request.
    pub fn remember(&self, id: u64, speaker: u32) {
        let Some(item) = self.items().into_iter().find(|i| i.id == id) else {
            return;
        };
        let name = (speaker as usize)
            .checked_sub(1)
            .and_then(|i| item.names.get(i))
            .filter(|n| !n.is_empty());
        let (Some(name), prints) = (name, item.voice(speaker)) else {
            return;
        };
        if prints.0.is_empty() {
            return;
        }
        let kept = self.shared.voices.store.remember(name, &prints);
        self.known_changed();
        self.shared.edit(id, None, |item| match kept {
            Ok(()) => item.remembered.push(speaker),
            Err(error) => {
                log::warn!("voice not kept: {error}");
                item.warning = Some(format!("Голос не запомнен ({error})"));
            }
        });
    }

    /// Whose voices are remembered.
    pub fn voices(&self) -> Vec<String> {
        self.shared
            .known
            .lock()
            .expect("no panic while holding it")
            .clone()
    }

    /// Forgets one voice, or all of them.
    pub fn forget(&self, name: Option<&str>) {
        let store = &self.shared.voices.store;
        let done = match name {
            Some(name) => store.forget(name),
            None => store.forget_all(),
        };
        if let Err(error) = done {
            log::warn!("voice not forgotten: {error}");
        }
        self.known_changed();
        // What was shown as remembered may not be any longer.
        for item in &mut self.shared.lock().list {
            item.remembered.clear();
            item.revision += 1;
        }
        (self.shared.changed)();
    }

    fn known_changed(&self) {
        let names = self.shared.voices.store.names();
        *self.shared.known.lock().expect("no panic while holding it") = names;
    }

    /// Gives some phrases to another speaker.
    pub fn assign(&self, id: u64, phrases: Range<usize>, speaker: u32) {
        self.shared.edit(id, None, |item| {
            if let Some(moved) = Arc::make_mut(&mut item.phrases).get_mut(phrases) {
                moved.iter_mut().for_each(|p| p.speaker = Some(speaker));
            }
        });
        self.resave(id);
    }

    fn resave(&self, id: u64) {
        let item = self.items().into_iter().find(|i| i.id == id);
        if let Some(item) = item.filter(|i| i.folder.is_some()) {
            self.save(id, item.run);
        }
    }

    /// Takes a file off the list; saved results stay on disk.
    pub fn remove(&self, id: u64) {
        self.shared.lock().list.retain(|i| i.id != id);
        (self.shared.changed)();
    }

    fn save(&self, id: u64, run: u64) {
        save(&self.shared, id, run);
    }
}

fn is_transcript(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("transcript") && n.ends_with(".json"))
}

/// Shows a saved result again; its names stay editable.
fn reopen(shared: &Shared, id: u64, path: &std::path::Path) {
    let saved = text::load(path, &Vocabulary::new(&shared.service.config()));
    shared.edit(id, Some(0), |item| {
        let Some(saved) = saved else {
            item.state = State::Failed("Это не сохранённая расшифровка.".into());
            return;
        };
        let end = saved.phrases.iter().map(|p| p.end_ms).max().unwrap_or(0);
        item.name = saved.title;
        item.model = Some(saved.model).filter(|m| m != "default");
        item.phrases = Arc::new(saved.phrases);
        item.names = Arc::new(saved.names);
        item.written = saved.written;
        item.folder = path.parent().map(Into::into);
        item.duration_ms = Some(end);
        item.done_ms = end;
        item.state = State::Done;
    });
}

/// The voice of every speaker in `ids`, from a second pass over the sound. Empty if it
/// could not be had.
fn voices_of(
    shared: &Shared,
    item: &Item,
    embedder: &mut dyn Embedder,
    turns: &[speech_core::Turn],
    ids: &[u32],
) -> Vec<Stretches> {
    let mut stretches: Vec<(u64, u64, usize)> = (ids.iter().enumerate())
        .flat_map(|(n, &id)| {
            voices::clean(turns, id)
                .into_iter()
                .map(move |(a, b)| (a, b, n))
        })
        .collect();
    stretches.sort_unstable();
    let mut heard = vec![Stretches::default(); ids.len()];
    let failed = |why: &str| log::warn!("voices: {why}");
    let mut decoder = match Decoder::open(&shared.tools.ffmpeg, &item.path, item.track) {
        Ok(decoder) => decoder,
        Err(error) => {
            failed(error.message());
            return heard;
        }
    };
    // `buffer` begins at sample `base`.
    let (mut buffer, mut base) = (Vec::new(), 0);
    for (start, end, n) in stretches {
        let (from, to) = ((start * RATE / 1000) as usize, (end * RATE / 1000) as usize);
        loop {
            let past = from.saturating_sub(base).min(buffer.len());
            buffer.drain(..past);
            base += past;
            if base + buffer.len() >= to {
                break;
            }
            let cancelled =
                !(shared.lock().list.iter()).any(|i| i.id == item.id && i.run == item.run);
            match decoder.read(&mut buffer, PIECE) {
                Ok(got) if got > 0 && !cancelled => {}
                _ => break,
            }
        }
        if base != from {
            break;
        }
        let length = (to - from).min(buffer.len());
        shared.service.wait_for_dictation();
        match embedder.embed(&buffer[..length]) {
            Ok(print) => heard[n].0.push((start, end, print)),
            // The last stretch may have come out short.
            Err(error) => failed(&error),
        }
    }
    heard
}

fn save(shared: &Shared, id: u64, run: u64) {
    let Some(item) = shared.lock().list.iter().find(|i| i.id == id).cloned() else {
        return;
    };
    if item.phrases.is_empty() {
        return;
    }
    let vocabulary = Vocabulary::new(&shared.service.config());
    let model = item.model.as_deref().unwrap_or("default");
    let mut written = item.written.clone();
    let saved = match &item.folder {
        Some(folder) => text::rewrite(
            &mut written,
            &item.name,
            model,
            &item.phrases,
            &item.names,
            &vocabulary,
        )
        .map(|()| (folder.clone(), written)),
        None => text::save(
            &shared.root,
            &item.name,
            model,
            &item.phrases,
            &item.names,
            &vocabulary,
        ),
    };
    shared.edit(id, Some(run), |item| match saved {
        Ok((folder, written)) => {
            item.folder = Some(folder);
            item.written = written;
            item.warning = None;
        }
        Err(error) => {
            log::warn!("result not saved: {error}");
            item.warning = Some(text::save_message(&error));
        }
    });
}

fn work(shared: &Shared) {
    loop {
        let (id, run) = {
            let mut items = shared.lock();
            loop {
                if let Some(item) = items.list.iter_mut().find(|i| i.state == State::Waiting) {
                    item.state = State::Running;
                    item.run += 1;
                    item.revision += 1;
                    break (item.id, item.run);
                }
                items = shared.wake.wait(items).expect("no panic while holding it");
            }
        };
        (shared.changed)();
        let started = Instant::now();
        match transcribe(shared, id, run) {
            Ok(true) => {
                log::info!("file {id} done in {:.1} s", started.elapsed().as_secs_f32());
                shared.edit(id, Some(run), |item| {
                    item.state = State::Done;
                    item.remaining = None;
                });
                save(shared, id, run);
                shared.lock().finished.push(id);
                (shared.changed)();
            }
            // Cancelled or removed.
            Ok(false) => {}
            Err(message) => {
                log::warn!("file {id}: {message}");
                shared.edit(id, Some(run), |item| {
                    item.state = State::Failed(message);
                    item.remaining = None;
                });
            }
        }
    }
}

fn recognition_message(error: &service::Error) -> String {
    use service::Error;
    match error {
        Error::NoModel => "Нет установленной модели: скачайте её в разделе «Модели».".into(),
        Error::UnknownModel(_) | Error::NotInstalled(_) => {
            "Выбранная модель не установлена: скачайте её в разделе «Модели».".into()
        }
        Error::Load(_) => "Модель не загрузилась: не хватает памяти или движка.".into(),
        _ => "Не удалось распознать часть записи.".into(),
    }
}

/// `false` if the file was cancelled on the way.
fn transcribe(shared: &Shared, id: u64, run: u64) -> Result<bool, String> {
    let current = || {
        let items = shared.lock();
        items
            .list
            .iter()
            .find(|i| i.id == id && i.run == run)
            .cloned()
    };
    let Some(item) = current() else {
        return Ok(false);
    };
    let chosen = shared
        .service
        .choose(item.model.as_deref(), None)
        .map_err(|e| recognition_message(&e))?;
    let message = |e: media::Error| e.message().to_owned();
    let config = shared.service.config();
    let unsplit = |why: String| format!("Говорящие не разделены: {why}. Текст сохранён.");
    let mut why = None;
    let mut diarizer = None;
    if config.file_speakers {
        shared.service.wait_for_dictation();
        match (shared.diarizer)(&config) {
            Ok(loaded) => diarizer = Some(loaded),
            Err(error) => why = Some(unsplit(error)),
        }
    }
    let mut hear = |samples: &[f32], why: &mut Option<String>| {
        if let Some(listening) = &mut diarizer {
            shared.service.wait_for_dictation();
            if let Err(error) = listening.push(samples) {
                *why = Some(unsplit(error));
                diarizer = None;
            }
        }
    };
    let mut decoder =
        Decoder::open(&shared.tools.ffmpeg, &item.path, item.track).map_err(message)?;
    let mut buffer = Vec::new();
    // What is recognized already is decoded and thrown away.
    let mut skip = item.done_samples;
    while skip > 0 {
        buffer.clear();
        let want = skip.min(PIECE as u64) as usize;
        let got = decoder.read(&mut buffer, want).map_err(message)?;
        if got == 0 {
            break;
        }
        skip -= got as u64;
        hear(&buffer, &mut why);
        if current().is_none() {
            return Ok(false);
        }
    }
    buffer.clear();
    let mut done = item.done_samples;
    let started = Instant::now();
    let mut ended = false;
    loop {
        // One sample more than a piece tells whether there is anything to cut.
        while !ended && buffer.len() <= PIECE {
            let want = PIECE + 1 - buffer.len();
            ended = decoder.read(&mut buffer, want).map_err(message)? < want;
        }
        if buffer.is_empty() {
            break;
        }
        let length = pieces(&buffer, PIECE)[0].len();
        let piece: Vec<f32> = buffer.drain(..length).collect();
        if current().is_none() {
            return Ok(false);
        }
        let offset = done * 1000 / RATE;
        hear(&piece, &mut why);
        let mut words = shared
            .service
            .words(&chosen, piece)
            .map_err(|e| recognition_message(&e))?;
        for word in &mut words {
            word.start_ms += offset;
            word.end_ms += offset;
        }
        done += length as u64;
        let done_ms = done * 1000 / RATE;
        let worked = done_ms.saturating_sub(item.done_samples * 1000 / RATE);
        let elapsed = started.elapsed();
        let kept = shared.edit(id, Some(run), |item| {
            text::extend(Arc::make_mut(&mut item.phrases), &words);
            Arc::make_mut(&mut item.words).extend_from_slice(&words);
            item.done_samples = done;
            item.done_ms = done_ms;
            item.remaining = item
                .duration_ms
                .filter(|_| elapsed >= ESTIMATE_AFTER && worked > 0)
                .map(|whole| elapsed.mul_f64(whole.saturating_sub(done_ms) as f64 / worked as f64));
        });
        if !kept {
            return Ok(false);
        }
    }
    decoder.end().map_err(message)?;
    if done == 0 {
        return Err(media::Error::Unreadable.message().into());
    }
    let done_ms = done * 1000 / RATE;
    let mut turns = None;
    if let Some(mut listening) = diarizer {
        if !shared.edit(id, Some(run), |item| item.splitting = true) {
            return Ok(false);
        }
        shared.service.wait_for_dictation();
        match listening.finish() {
            Ok(found) => turns = Some(found),
            Err(error) => why = Some(unsplit(error)),
        }
    }
    let Some(item) = current() else {
        return Ok(false);
    };
    let count = Some(config.file_people).filter(|&n| n > 0);
    let said = turns
        .as_ref()
        .map(|turns| speakers::assign(&item.words, turns, count));
    let mut heard = Vec::new();
    let mut names = Vec::new();
    if let (Some(turns), Some(said)) = (&turns, &said)
        && !said.ids.is_empty()
        && let Some(mut embedder) = (shared.voices.loader)(&config)
    {
        heard = voices_of(shared, &item, embedder.as_mut(), turns, &said.ids);
        let prints: Vec<Prints> = (heard.iter())
            .map(|s| Prints(s.0.iter().map(|(_, _, p)| p.clone()).collect()))
            .collect();
        names = shared.voices.store.recognize(&prints);
    }
    shared.edit(id, Some(run), |item| {
        item.splitting = false;
        item.unsplit = why;
        if let Some(said) = said {
            let mut phrases = Vec::new();
            text::extend_speaking(&mut phrases, &item.words, &said.words);
            item.phrases = Arc::new(phrases);
            item.suggested = (1..)
                .zip(names)
                .filter_map(|(n, name)| Some((n, name?)))
                .collect();
            item.remembered.clear();
            item.heard = Arc::new(heard);
            item.names = Arc::default();
        }
        // A file cut short ends well before what its header promises.
        let short = item
            .duration_ms
            .is_some_and(|whole| done_ms + 5_000.max(whole / 20) < whole);
        if short {
            item.warning = Some(format!(
                "Файл неполный или повреждён: прочитано {} из {}.",
                text::clock(done_ms),
                text::clock(item.duration_ms.unwrap_or_default())
            ));
        }
        item.duration_ms = Some(done_ms);
        item.done_ms = done_ms;
        if item.phrases.is_empty() {
            item.warning = Some("Речь в записи не найдена.".into());
        }
    });
    Ok(true)
}
