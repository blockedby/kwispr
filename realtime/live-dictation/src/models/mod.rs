//! The model library: what the catalogue offers, what is on disk and what is being fetched.

pub mod catalog;
pub mod download;
pub mod store;
#[cfg(test)]
mod tests;

use std::{path::PathBuf, sync::mpsc};

use speech_core::{Device, ModelDescription, wire};

use crate::{config::Config, cuda::Cuda};
use catalog::{Catalog, DEFAULT, DIARIZER, Group, Kind, Model, VOICES};
use download::{Downloads, Progress};
use store::{Presence, Store};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Absent,
    /// Some of it was downloaded earlier.
    Paused {
        done: u64,
    },
    Queued,
    Loading {
        done: u64,
        total: u64,
        speed: u64,
    },
    /// A download is being checked.
    Verifying,
    /// Files found on disk are being hashed.
    Checking,
    Installed,
    /// Files of that name are there and are not ours.
    Foreign,
    Failed {
        message: String,
        done: u64,
    },
}

impl Status {
    /// Something of the download is under way.
    pub fn busy(&self) -> bool {
        matches!(self, Self::Queued | Self::Loading { .. } | Self::Verifying)
    }
}

/// One line of the models page.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub description: String,
    pub languages: String,
    pub live: bool,
    pub more: bool,
    /// Bytes to download.
    pub size: u64,
    pub status: Status,
    /// KDE Whisper is set to use it.
    pub kde: bool,
}

/// What the recognizer loads.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub id: String,
    pub source: Source,
}

#[derive(Debug, Clone)]
pub enum Source {
    Gigaam(ModelDescription, Cuda),
    Gguf(wire::Load),
    /// Recognizes nothing and only keeps the recording, for the API without a local model.
    Silent,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Gigaam(a, on), Self::Gigaam(b, to)) => a.directory == b.directory && on == to,
            (Self::Gguf(a), Self::Gguf(b)) => a == b,
            (Self::Silent, Self::Silent) => true,
            _ => false,
        }
    }
}

pub struct Library {
    pub catalog: Catalog,
    pub store: Store,
    status: Vec<Status>,
    downloads: Downloads,
    checks: mpsc::Sender<Model>,
    kde: Vec<String>,
}

pub enum Report {
    Progress(String, Progress),
    Checked(String, Presence),
}

pub fn store_of(config: &Config) -> Store {
    // Beside the GigaAM directory, so that a test configuration keeps its own.
    let record = config
        .model_directory
        .parent()
        .map(|dir| dir.join("verified.json"))
        .unwrap_or_else(|| PathBuf::from("verified.json"));
    Store::new(
        config.model_directory.clone(),
        config.models_directory.clone(),
        record,
    )
}

/// How to load `model` with these settings.
pub fn spec(config: &Config, store: &Store, model: &Model) -> Spec {
    let source = match model.kind {
        Kind::Gigaam => Source::Gigaam(
            // The processor's description; a chosen NVIDIA card goes beside it.
            ModelDescription {
                family: config.model_family.clone(),
                directory: config.model_directory.clone(),
                threads: config.threads,
                device: Device::Cpu,
                profile_prefix: None,
            },
            crate::cuda::plan(config),
        ),
        Kind::Gguf => Source::Gguf(wire::Load {
            model: store
                .path(model, &model.parts[0])
                .to_string_lossy()
                .into_owned(),
            language: model.language.clone(),
            live: model.live,
            memory_mib: model.memory_mib,
            device: config.compute.clone(),
        }),
    };
    Spec {
        id: model.id.clone(),
        source,
    }
}

impl Library {
    pub fn new(
        catalog: Catalog,
        store: Store,
        settings: download::Settings,
        report: impl Fn(Report) + Send + Sync + 'static,
    ) -> Self {
        let report = std::sync::Arc::new(report);
        let progress = report.clone();
        let downloads = Downloads::spawn(store.clone(), settings, move |id, p| {
            progress(Report::Progress(id.to_owned(), p))
        });
        let (checks, queue) = mpsc::channel::<Model>();
        let checker = store.clone();
        std::thread::spawn(move || {
            for model in queue {
                let found = checker.verify(&model);
                report(Report::Checked(model.id.clone(), found));
            }
        });
        let mut library = Self {
            status: vec![Status::Absent; catalog.models.len() + catalog.helpers.len()],
            catalog,
            store,
            downloads,
            checks,
            kde: Vec::new(),
        };
        library.refresh();
        library
    }

    /// Models and then helpers, as `status` is ordered.
    fn all(catalog: &Catalog) -> impl Iterator<Item = &Model> {
        catalog.models.iter().chain(&catalog.helpers)
    }

    fn index(&self, id: &str) -> Option<usize> {
        Self::all(&self.catalog).position(|m| m.id == id)
    }

    fn at(&self, index: usize) -> &Model {
        Self::all(&self.catalog).nth(index).expect("an index of it")
    }

    pub fn status(&self, id: &str) -> Option<&Status> {
        self.index(id).map(|i| &self.status[i])
    }

    /// Looks at the disk again: another program may have installed or removed a model.
    pub fn refresh(&mut self) {
        for (model, status) in Self::all(&self.catalog).zip(&mut self.status) {
            if status.busy() || *status == Status::Checking {
                continue;
            }
            *status = match self.store.presence(model) {
                Presence::Installed => Status::Installed,
                Presence::Foreign => Status::Foreign,
                Presence::Unchecked => {
                    let _ = self.checks.send(model.clone());
                    Status::Checking
                }
                Presence::Absent => match (
                    std::mem::replace(status, Status::Absent),
                    self.store.partial(model),
                ) {
                    (failed @ Status::Failed { .. }, _) => failed,
                    (_, 0) => Status::Absent,
                    (_, done) => Status::Paused { done },
                },
            };
        }
        self.kde = store::kde_models(&crate::config::config_home().join("kwispr/config.env"));
    }

    /// Something is being downloaded.
    pub fn busy(&self) -> bool {
        self.status.iter().any(Status::busy)
    }

    pub fn installed(&self, id: &str) -> bool {
        self.status(id) == Some(&Status::Installed)
    }

    /// Present or about to be known: not worth replacing by another model yet.
    pub fn checking(&self, id: &str) -> bool {
        self.status(id) == Some(&Status::Checking)
    }

    /// The chosen model if it is there, else GigaAM-v4 if that is.
    pub fn startup(&self, chosen: &str) -> Option<&Model> {
        [chosen, DEFAULT]
            .into_iter()
            .find(|id| self.installed(id) || self.checking(id))
            .and_then(|id| self.catalog.get(id))
    }

    pub fn apply(&mut self, report: Report) {
        match report {
            Report::Checked(id, found) => {
                let Some(i) = self.index(&id) else { return };
                if self.status[i] == Status::Checking {
                    self.status[i] = match found {
                        Presence::Installed => Status::Installed,
                        Presence::Absent => Status::Absent,
                        _ => Status::Foreign,
                    };
                }
            }
            Report::Progress(id, progress) => {
                let Some(i) = self.index(&id) else { return };
                let done = self.store.partial(self.at(i));
                // Words of a download that was cancelled or paused and queued again.
                if self.status[i] == Status::Queued
                    && matches!(progress, Progress::Paused | Progress::Cancelled)
                {
                    return;
                }
                self.status[i] = match progress {
                    Progress::Loading { done, total, speed } => {
                        if !self.status[i].busy() {
                            return;
                        }
                        Status::Loading { done, total, speed }
                    }
                    Progress::Verifying => Status::Verifying,
                    Progress::Done => Status::Installed,
                    Progress::Paused => Status::Paused { done },
                    Progress::Cancelled => Status::Absent,
                    Progress::Failed(message) => Status::Failed { message, done },
                };
            }
        }
    }

    pub fn download(&mut self, id: &str) {
        if let Some(i) = self.index(id)
            && self.status[i] != Status::Installed
            && self
                .downloads
                .start(Self::all(&self.catalog).nth(i).expect("found"))
        {
            self.status[i] = Status::Queued;
        }
    }

    pub fn pause(&mut self, id: &str) {
        if let Some(i) = self.index(id) {
            let model = Self::all(&self.catalog).nth(i).expect("found");
            if self.downloads.pause(model) && self.status[i].busy() {
                self.status[i] = Status::Paused {
                    done: self.store.partial(model),
                };
            }
        }
    }

    pub fn cancel(&mut self, id: &str) {
        if let Some(i) = self.index(id)
            && self
                .downloads
                .cancel(Self::all(&self.catalog).nth(i).expect("found"))
        {
            self.status[i] = Status::Absent;
        }
    }

    pub fn delete(&mut self, id: &str) -> Result<(), String> {
        let Some(i) = self.index(id) else {
            return Ok(());
        };
        let model = Self::all(&self.catalog).nth(i).expect("found");
        self.store
            .delete(model)
            .map_err(|e| format!("Не удалось удалить {}: {e}", model.name))?;
        self.status[i] = Status::Absent;
        Ok(())
    }

    pub fn rows(&self) -> Vec<Row> {
        (self.catalog.models.iter())
            .zip(&self.status)
            .map(|(model, status)| self.row(model, status))
            .collect()
    }

    /// The helper that tells speakers apart.
    pub fn diarizer(&self) -> Option<Row> {
        self.helper(DIARIZER)
    }

    /// The helper that knows voices.
    pub fn voice_model(&self) -> Option<Row> {
        self.helper(VOICES)
    }

    fn helper(&self, id: &str) -> Option<Row> {
        let index = self.index(id)?;
        Some(self.row(self.at(index), &self.status[index]))
    }

    fn row(&self, model: &Model, status: &Status) -> Row {
        Row {
            id: model.id.clone(),
            name: model.name.clone(),
            description: model.description.clone(),
            languages: model.languages.clone(),
            live: model.live,
            more: model.group == Group::More,
            size: model.download_size(),
            status: status.clone(),
            kde: self.kde.contains(&model.id.to_ascii_lowercase()),
        }
    }
}
