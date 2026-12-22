//! Model files on disk, laid out as `kwispr-models.py` lays them out: GGUF files by name in one
//! directory, each with a `.kwispr-model.json` beside it when we put it there. GigaAM-v4 keeps
//! its own directory. Files that are already there are only read; each is hashed once, and the
//! result is remembered with its size and modification time.

use std::{
    collections::HashMap,
    fs::File,
    io::Read as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::catalog::{Kind, Model, Part};

/// As `kwispr-models.py`: `KWISPR_MODEL_DIR`, else under `XDG_DATA_HOME`.
pub fn default_models_directory() -> PathBuf {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(dir) = set("KWISPR_MODEL_DIR") {
        return dir.into();
    }
    set("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        })
        .join("kwispr/models")
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            n => digest.update(&buffer[..n]),
        }
    }
    Ok(hex(&digest.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    size: u64,
    mtime: u128,
    sha256: String,
}

fn stamp(path: &Path) -> Option<(u64, u128)> {
    let meta = path.metadata().ok().filter(|m| m.is_file())?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((meta.len(), mtime.as_nanos()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Absent,
    /// The files are there and nobody has hashed them yet.
    Unchecked,
    Installed,
    /// The files are there and are not the catalogue's.
    Foreign,
}

#[derive(Clone)]
pub struct Store {
    pub gigaam: PathBuf,
    pub models: PathBuf,
    record: PathBuf,
    seen: Arc<Mutex<HashMap<PathBuf, Seen>>>,
}

impl Store {
    pub fn new(gigaam: PathBuf, models: PathBuf, record: PathBuf) -> Self {
        let seen = std::fs::read(&record)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            gigaam,
            models,
            record,
            seen: Arc::new(Mutex::new(seen)),
        }
    }

    pub fn directory(&self, model: &Model) -> &Path {
        match model.kind {
            Kind::Gigaam => &self.gigaam,
            Kind::Gguf => &self.models,
        }
    }

    pub fn path(&self, model: &Model, part: &Part) -> PathBuf {
        self.directory(model).join(&part.name)
    }

    /// Where unfinished downloads wait: on the same filesystem, hidden from the other tools.
    pub fn staging(&self, model: &Model) -> PathBuf {
        match model.kind {
            Kind::Gigaam => self
                .gigaam
                .parent()
                .unwrap_or(&self.gigaam)
                .join(".model-partial"),
            Kind::Gguf => self.models.join(".partial"),
        }
    }

    pub fn partial_path(&self, model: &Model, part: &Part) -> PathBuf {
        self.staging(model).join(format!("{}.part", part.name))
    }

    /// Bytes already downloaded of an unfinished download.
    pub fn partial(&self, model: &Model) -> u64 {
        model
            .parts
            .iter()
            .filter_map(|part| {
                stamp(&self.partial_path(model, part)).map(|s| s.0.min(part.download_size()))
            })
            .sum()
    }

    pub fn remove_partial(&self, model: &Model) {
        for part in &model.parts {
            let _ = std::fs::remove_file(self.partial_path(model, part));
        }
        // Only an empty directory goes.
        let _ = std::fs::remove_dir(self.staging(model));
    }

    pub fn presence(&self, model: &Model) -> Presence {
        // Our own export may have been replaced by another of the same layout; it loads or not.
        if model.kind == Kind::Gigaam {
            let all = model.parts.iter().all(|p| self.path(model, p).is_file());
            return if all {
                Presence::Installed
            } else {
                Presence::Absent
            };
        }
        let seen = self.seen.lock().expect("no panic while holding it");
        let mut presence = Presence::Installed;
        for part in &model.parts {
            let path = self.path(model, part);
            let Some((size, mtime)) = stamp(&path) else {
                return Presence::Absent;
            };
            if size != part.size {
                return Presence::Foreign;
            }
            match seen.get(&path) {
                Some(s) if (s.size, s.mtime) == (size, mtime) => {
                    if s.sha256 != part.sha256 {
                        return Presence::Foreign;
                    }
                }
                _ => presence = Presence::Unchecked,
            }
        }
        presence
    }

    /// Hashes what has not been hashed yet. Reads only.
    pub fn verify(&self, model: &Model) -> Presence {
        if self.presence(model) != Presence::Unchecked {
            return self.presence(model);
        }
        for part in &model.parts {
            let path = self.path(model, part);
            let Some((size, mtime)) = stamp(&path) else {
                return Presence::Absent;
            };
            match sha256_file(&path) {
                Ok(sha256) => self.remember(
                    path,
                    Seen {
                        size,
                        mtime,
                        sha256,
                    },
                ),
                Err(error) => {
                    log::warn!("cannot read {}: {error}", path.display());
                    return Presence::Foreign;
                }
            }
        }
        self.presence(model)
    }

    fn remember(&self, path: PathBuf, seen: Seen) {
        let mut all = self.seen.lock().expect("no panic while holding it");
        all.insert(path, seen);
        self.write(&all);
    }

    fn write(&self, all: &HashMap<PathBuf, Seen>) {
        let write = || -> std::io::Result<()> {
            if let Some(dir) = self.record.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let temporary = self.record.with_extension("json.tmp");
            std::fs::write(&temporary, serde_json::to_vec_pretty(all)?)?;
            std::fs::rename(temporary, &self.record)
        };
        if let Err(error) = write() {
            log::warn!(
                "cannot remember checksums in {}: {error}",
                self.record.display()
            );
        }
    }

    /// Moves verified files into place.
    pub fn install(&self, model: &Model, files: &[PathBuf], url: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(self.directory(model))?;
        for (part, file) in model.parts.iter().zip(files) {
            let target = self.path(model, part);
            std::fs::rename(file, &target)?;
            if let Some((size, mtime)) = stamp(&target) {
                let sha256 = part.sha256.clone();
                self.remember(
                    target,
                    Seen {
                        size,
                        mtime,
                        sha256,
                    },
                );
            }
            if model.kind == Kind::Gguf {
                let manifest = serde_json::json!({
                    "artifact_filename": part.name,
                    "artifact_sha256": part.sha256,
                    "model_id": model.id,
                    "source_url": url,
                });
                std::fs::write(
                    self.manifest(&part.name),
                    serde_json::to_string_pretty(&manifest)? + "\n",
                )?;
            }
        }
        self.remove_partial(model);
        Ok(())
    }

    fn manifest(&self, name: &str) -> PathBuf {
        self.models.join(format!("{name}.kwispr-model.json"))
    }

    /// Deletes the model's files and nothing else.
    pub fn delete(&self, model: &Model) -> std::io::Result<()> {
        for part in &model.parts {
            match std::fs::remove_file(self.path(model, part)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            if model.kind == Kind::Gguf {
                let _ = std::fs::remove_file(self.manifest(&part.name));
            }
            let mut all = self.seen.lock().expect("no panic while holding it");
            all.remove(&self.path(model, part));
            self.write(&all);
        }
        Ok(())
    }
}

/// Which of the models KDE Whisper is set to use. Only these two keys are looked at: the file
/// holds secrets and is neither kept nor logged.
pub fn kde_models(config_env: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(config_env) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let line = line.strip_prefix("export ").unwrap_or(line);
            let value = line
                .strip_prefix("KWISPR_MODEL=")
                .or_else(|| line.strip_prefix("KWISPR_MEETING_MODEL="))?;
            let value = value.split(" #").next().unwrap_or_default();
            Some(value.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
        })
        .collect()
}
