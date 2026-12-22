//! The queue of files to transcribe. It has its own thread, takes one file at a time and
//! hands the recognition service one stretch at a time, so a dictation waits for no more
//! than that. It outlives the window.

pub mod media;
pub mod speakers;
#[cfg(test)]
mod tests;
pub mod text;

use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use speech_core::pieces;

use crate::{
    service::{self, PIECE, Service},
    words::Vocabulary,
};
use media::{Decoder, Tools};
use text::Phrase;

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
}

struct Shared {
    items: Mutex<Items>,
    wake: Condvar,
    service: Service,
    tools: Tools,
    /// Where results are saved.
    root: PathBuf,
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
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            items: Mutex::default(),
            wake: Condvar::new(),
            service,
            tools,
            root,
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
                done_samples: 0,
                run: 0,
                revision: 0,
            });
            id
        };
        (self.shared.changed)();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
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

    /// Takes a file off the list; saved results stay on disk.
    pub fn remove(&self, id: u64) {
        self.shared.lock().list.retain(|i| i.id != id);
        (self.shared.changed)();
    }

    fn save(&self, id: u64, run: u64) {
        save(&self.shared, id, run);
    }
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
    let saved = text::save(&shared.root, &item.name, model, &item.phrases, &vocabulary);
    shared.edit(id, Some(run), |item| match saved {
        Ok(folder) => {
            item.folder = Some(folder);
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
    shared.edit(id, Some(run), |item| {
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
