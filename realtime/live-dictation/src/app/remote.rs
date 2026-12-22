//! Dictation through the API. The local model, if there is one, listens as usual: its text
//! is shown while the key is held and is what gets pasted when the API fails.

use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use super::*;
use crate::remote::{self, ID, Remote};

/// The request under way.
pub(super) struct Pending {
    id: u64,
    cancelled: Arc<AtomicBool>,
    /// The local recognizer's text of the same recording, cleaned.
    local: String,
    audio: Arc<Vec<f32>>,
}

#[derive(Default)]
pub(super) struct State {
    /// Set while the API is in use: whether the local model was loaded as a fallback.
    pub on: Option<bool>,
    pending: Option<Pending>,
    /// A recording that has no text yet, for «Повторить»; in memory only.
    pub failed: Option<Arc<Vec<f32>>>,
    /// Said once the text is pasted.
    pub aside: Option<String>,
    /// Kwispr has settings to take over, and whether its server is on this computer.
    pub kwispr: Option<bool>,
    /// Grows when settings were taken over, so that the window fills its fields anew.
    pub imports: u64,
    /// «Проверить»: under way, or its outcome.
    pub check: Option<Option<Result<(), String>>>,
}

/// What the recognizer holds while the API is in use: the live GigaAM-v4, for the text
/// while the key is held; else, as a fallback only, the chosen model; else nothing but the
/// recording.
pub(super) fn local_id(library: &Library, config: &Config) -> String {
    library
        .startup(DEFAULT)
        .filter(|m| m.id == DEFAULT)
        .or_else(|| {
            (config.remote.fallback)
                .then(|| library.startup(&config.model))
                .flatten()
        })
        .map_or_else(|| ID.to_owned(), |m| m.id.clone())
}

pub(super) fn spec_of(config: &Config, library: &Library, id: &str) -> Option<models::Spec> {
    if id == ID {
        return Some(models::Spec {
            id: ID.into(),
            source: models::Source::Silent,
        });
    }
    let model = library.catalog.get(id)?;
    Some(models::spec(config, &library.store, model))
}

impl State {
    pub fn new(config: &Config) -> Self {
        Self {
            on: config.remote.enabled.then_some(config.remote.fallback),
            ..Default::default()
        }
    }
}

impl Dictation {
    /// Loads what the newly switched way of recognizing needs.
    pub(super) fn follow_remote(&mut self) {
        let remote = &self.options.active.remote;
        let on = remote.enabled.then_some(remote.fallback);
        if on == self.remote.on {
            return;
        }
        self.remote.on = on;
        let id = if on.is_some() {
            local_id(&self.library, &self.options.active)
        } else {
            let chosen = &self.options.active.model;
            match self.library.startup(chosen) {
                Some(model) => model.id.clone(),
                None => return,
            }
        };
        self.notice = None;
        self.picked = None;
        self.loading = Some(id.clone());
        self.load(&id);
    }

    pub(super) fn set_remote(&mut self, remote: Remote) {
        self.change(Change::Remote(Box::new(remote)));
    }

    pub(super) fn use_api(&mut self) {
        let mut remote = self.options.wanted.remote.clone();
        if remote::target(&remote.url).is_ok() {
            remote.enabled = true;
            self.set_remote(remote);
        }
    }

    pub(super) fn leave_api(&mut self) {
        if self.options.wanted.remote.enabled {
            let mut remote = self.options.wanted.remote.clone();
            remote.enabled = false;
            self.set_remote(remote);
            // The choice of a model that follows does its own loading.
            self.remote.on = None;
            self.options.active.remote.enabled = false;
        }
    }

    pub(super) fn look_for_kwispr(&mut self) {
        self.remote.kwispr = remote::import::read()
            .map(|found| remote::target(&found.url).is_ok_and(|target| target.this_computer));
    }

    /// The user asked to take the settings over. The choice of the API stays theirs.
    pub(super) fn import_kwispr(&mut self) {
        let Some(mut found) = remote::import::read() else {
            self.remote.kwispr = None;
            return;
        };
        found.enabled = self.options.wanted.remote.enabled;
        self.set_remote(found);
        self.remote.imports += 1;
    }

    pub(super) fn check_remote(&mut self) {
        self.remote.check = Some(None);
        let settings = self.options.wanted.remote.clone();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let outcome = settings.check().map_err(|e| e.to_string());
            let _ = sender.unbounded_send(Event::RemoteChecked(settings, outcome));
        });
    }

    pub(super) fn checked(&mut self, settings: &Remote, outcome: Result<(), String>) {
        // An answer about settings that have been edited since says nothing.
        if *settings == self.options.wanted.remote {
            self.remote.check = Some(Some(outcome));
        }
    }

    /// The local recognizer is done: ask the API about the same recording. The machine
    /// stays where a model that works after the release leaves it.
    pub(super) fn ask_api(&mut self, id: u64, raw: &str, audio: Vec<f32>, cx: &mut AsyncApp) {
        // Without the switch the local text is only for the eyes.
        let fallback = self.options.active.remote.fallback;
        let shown = self.vocabulary.apply(raw);
        let local = if fallback {
            shown.clone()
        } else {
            String::new()
        };
        if audio.len() < remote::MIN_SAMPLES {
            let short = local.trim().is_empty();
            self.input(Input::Transcribed { id, text: local }, cx);
            if short {
                self.error("Слишком коротко".into(), cx);
            }
            return;
        }
        if self.live {
            let view = View::text(&shown, shown.clone(), Status::Finishing);
            self.show(view, cx);
        }
        self.request(id, local, Arc::new(audio));
    }

    fn request(&mut self, id: u64, local: String, audio: Arc<Vec<f32>>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.remote.pending = Some(Pending {
            id,
            cancelled: cancelled.clone(),
            local: local.clone(),
            audio: audio.clone(),
        });
        let settings = self.options.active.remote.clone();
        let deadline =
            (!local.trim().is_empty()).then(|| Instant::now() + remote::patience(audio.len()));
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = settings.transcribe(&audio, deadline, &cancelled);
            log::info!(
                "API took {} ms: {}",
                started.elapsed().as_millis(),
                result
                    .as_ref()
                    .map_or_else(ToString::to_string, |_| "ok".into())
            );
            let _ = sender.unbounded_send(Event::Remote(id, result));
        });
    }

    pub(super) fn answered(
        &mut self,
        id: u64,
        result: Result<String, remote::Error>,
        cx: &mut AsyncApp,
    ) {
        if !self.machine.finalizing(id) {
            return;
        }
        let Some(pending) = self.remote.pending.take_if(|p| p.id == id) else {
            return;
        };
        match result {
            Ok(text) => {
                self.remote.failed = None;
                let text = self.vocabulary.apply(&text);
                self.input(Input::Transcribed { id, text }, cx);
            }
            Err(error) => {
                self.remote.failed = Some(pending.audio);
                let again = "Запись можно повторить из трея.";
                let fallback = !pending.local.trim().is_empty();
                if fallback {
                    log::warn!("pasting the local text: {error}");
                    self.remote.aside = Some(format!("Вставлено без API: {error}. {again}"));
                }
                let text = pending.local;
                self.input(Input::Transcribed { id, text }, cx);
                if !fallback {
                    let why = if !self.options.active.remote.fallback {
                        ""
                    } else if self.model.as_deref() == Some(ID) {
                        " Локальной модели нет."
                    } else {
                        " Локально ничего не распознано."
                    };
                    self.error(format!("API: {error}.{why} {again}"), cx);
                }
            }
        }
    }

    pub(super) fn retry(&mut self, cx: &mut AsyncApp) {
        if !self.options.active.remote.enabled {
            return;
        }
        let Some(audio) = self.remote.failed.clone() else {
            return;
        };
        let Some(id) = self.machine.retry() else {
            return;
        };
        self.failing = false;
        self.text = Text::default();
        self.show(View::text("", String::new(), Status::Finishing), cx);
        self.request(id, String::new(), audio);
    }

    pub(super) fn drop_request(&mut self, id: u64) {
        if let Some(pending) = self.remote.pending.take_if(|p| p.id == id) {
            pending
                .cancelled
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
