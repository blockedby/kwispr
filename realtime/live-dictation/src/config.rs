//! `~/.config/kwispr/live.toml`: the app's own file, never `config.env`.

use std::{
    io::Write as _,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use text_cleanup::ProfanityMode;

use crate::{keys::Hotkey, remote::Remote, words::OwnWord};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Hold,
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PasteMethod {
    ShiftInsert,
    CtrlV,
    CtrlShiftV,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profanity {
    Off,
    Remove,
    Mask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Cpu,
    Cuda,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Catalogue id of the chosen model.
    pub model: String,
    /// Where GGUF models are, shared with `kwispr-models.py`.
    pub models_directory: PathBuf,
    /// The `kwispr-engine` program; empty is the one beside this binary.
    pub engine: PathBuf,
    pub model_family: String,
    pub model_directory: PathBuf,
    /// CPU threads of the main network, 1..8.
    pub threads: usize,
    pub device: DeviceKind,
    pub ort_library: PathBuf,
    /// PulseAudio source name; empty is the default source.
    pub audio_device: String,
    pub hotkey: String,
    pub mode: Mode,
    pub stop_delay_ms: u64,
    pub max_seconds: u64,
    /// Other sounds are this many percent quieter while recording; 0 leaves them alone.
    pub quiet_percent: u32,
    pub paste: PasteMethod,
    pub fillers: bool,
    pub profanity: Profanity,
    /// The builtin English terms are written in Latin.
    pub english_terms: bool,
    /// After the release the full GigaAM-v4 recognizes the recording once more.
    pub refine: bool,
    /// Where GGUF models run, as `speech_core::device::Choice` writes it; empty is the
    /// best device there is.
    pub compute: String,
    /// PCI device id for the overlay, such as "0x2208"; empty lets GPUI choose.
    pub gpu_id: String,
    /// Other programs on this computer may recognize speech over HTTP.
    pub api: bool,
    pub api_port: u16,
    /// The URL is open to the local network too, for requests that carry `api_key`.
    pub api_lan: bool,
    pub api_key: String,
    /// AI agents may recognize speech in files, over a private socket.
    pub mcp: bool,
    /// The model that transcribes files; empty is the one that answers other programs.
    pub file_model: String,
    /// Files are split by who speaks.
    pub file_speakers: bool,
    /// How many people a file has; 0 leaves it to the model.
    pub file_people: u32,
    /// The user's own words; they apply whether or not the builtin terms do.
    pub words: Vec<OwnWord>,
    /// Recognized texts are kept for a while, to be copied again.
    pub history: bool,
    /// New versions are installed without being asked for, where that needs no password.
    pub auto_update: bool,
    /// Recognition through an API; off unless the user chooses it.
    pub remote: Remote,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
}

/// `$XDG_STATE_HOME/kwispr-live`: what the app keeps for itself between its runs.
pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/state"))
        .join(crate::instance::name())
}

fn runtime_dir() -> PathBuf {
    home().join(".local/share/kwispr-live")
}

/// The ONNX Runtime installed with `program`, in `lib/` beside its `bin/` (a package or
/// `setup-dev.sh`); else the per-user one, for a program run from a build directory.
fn ort_library(program: &Path) -> PathBuf {
    program
        .parent()
        .and_then(Path::parent)
        .map(|prefix| prefix.join("lib/libonnxruntime.so"))
        .filter(|library| library.is_file())
        .unwrap_or_else(|| runtime_dir().join("lib/libonnxruntime.so"))
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model: crate::models::catalog::DEFAULT.into(),
            models_directory: crate::models::store::default_models_directory(),
            engine: PathBuf::new(),
            model_family: speech_core::gigaam::FAMILY.into(),
            model_directory: runtime_dir().join("model"),
            threads: 4,
            device: DeviceKind::Cpu,
            ort_library: ort_library(&std::env::current_exe().unwrap_or_default()),
            audio_device: String::new(),
            hotkey: "F9".into(),
            mode: Mode::Hold,
            stop_delay_ms: 300,
            max_seconds: 300,
            quiet_percent: 0,
            paste: PasteMethod::ShiftInsert,
            fillers: true,
            profanity: Profanity::Off,
            english_terms: true,
            refine: false,
            compute: String::new(),
            gpu_id: String::new(),
            api: false,
            api_port: 19660,
            api_lan: false,
            api_key: String::new(),
            mcp: false,
            file_model: String::new(),
            file_speakers: false,
            file_people: 0,
            words: Vec::new(),
            history: true,
            auto_update: true,
            remote: Remote::default(),
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        for path in [
            &mut config.model_directory,
            &mut config.models_directory,
            &mut config.engine,
            &mut config.ort_library,
        ] {
            if let Ok(rest) = path.strip_prefix("~") {
                *path = home().join(rest);
            }
        }
        config.hotkey.parse::<Hotkey>()?;
        if !(1..=8).contains(&config.threads) {
            return Err("threads must be 1..8".into());
        }
        if !(1..=3600).contains(&config.max_seconds) {
            return Err("max_seconds must be 1..3600".into());
        }
        if config.stop_delay_ms > 5000 {
            return Err("stop_delay_ms must be at most 5000".into());
        }
        if config.quiet_percent > 100 {
            return Err("quiet_percent must be at most 100".into());
        }
        if config.api_port == 0 {
            return Err("api_port must not be 0".into());
        }
        Ok(config)
    }

    /// A missing file means all defaults.
    pub fn load(path: &Path) -> Result<Self, String> {
        read(path)
            .map_err(|e| e.to_string())
            .and_then(|text| Self::parse(&text))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn engine(&self) -> speech_core::remote::Engine {
        let beside =
            speech_core::remote::Engine::beside(&std::env::current_exe().unwrap_or_default());
        if self.engine.as_os_str().is_empty() {
            return beside;
        }
        let mut engine = speech_core::remote::Engine::beside(&self.engine);
        engine.program = self.engine.clone();
        engine
    }

    pub fn default_path() -> PathBuf {
        config_home().join("kwispr/live.toml")
    }

    /// The effective configuration, without the key: it may end up in a report.
    pub fn print(&self) -> String {
        let mut shown = self.clone();
        if !shown.api_key.is_empty() {
            shown.api_key = "(hidden)".into();
        }
        if !shown.remote.api_key.is_empty() {
            shown.remote.api_key = "(hidden)".into();
        }
        toml::to_string(&shown).expect("the config serializes")
    }

    pub fn cleanup(&self) -> text_cleanup::Config {
        text_cleanup::Config {
            fillers: self.fillers,
            profanity: match self.profanity {
                Profanity::Off => None,
                Profanity::Remove => Some(ProfanityMode::Remove),
                Profanity::Mask => Some(ProfanityMode::Mask),
            },
        }
    }
}

/// Writes the keys of the settings window in which `new` differs from `old`,
/// keeping the rest of the file and its comments. A file that cannot be read
/// as a config is left alone.
pub fn persist(path: &Path, old: &Config, new: &Config) -> Result<(), String> {
    use toml_edit::{Item, value};

    let mut changes: Vec<(&str, Item)> = Vec::new();
    let mut change = |key, differs: bool, item: Item| {
        if differs {
            changes.push((key, item));
        }
    };
    change(
        "hotkey",
        old.hotkey != new.hotkey,
        value(new.hotkey.as_str()),
    );
    change("model", old.model != new.model, value(new.model.as_str()));
    change("mode", old.mode != new.mode, value(serialized(&new.mode)));
    change(
        "audio_device",
        old.audio_device != new.audio_device,
        value(new.audio_device.as_str()),
    );
    change(
        "paste",
        old.paste != new.paste,
        value(serialized(&new.paste)),
    );
    change(
        "stop_delay_ms",
        old.stop_delay_ms != new.stop_delay_ms,
        value(new.stop_delay_ms as i64),
    );
    change(
        "quiet_percent",
        old.quiet_percent != new.quiet_percent,
        value(i64::from(new.quiet_percent)),
    );
    change("fillers", old.fillers != new.fillers, value(new.fillers));
    change(
        "profanity",
        old.profanity != new.profanity,
        value(serialized(&new.profanity)),
    );
    change(
        "english_terms",
        old.english_terms != new.english_terms,
        value(new.english_terms),
    );
    change("refine", old.refine != new.refine, value(new.refine));
    change("api", old.api != new.api, value(new.api));
    change(
        "api_port",
        old.api_port != new.api_port,
        value(i64::from(new.api_port)),
    );
    change("api_lan", old.api_lan != new.api_lan, value(new.api_lan));
    change(
        "api_key",
        old.api_key != new.api_key,
        value(new.api_key.as_str()),
    );
    change("mcp", old.mcp != new.mcp, value(new.mcp));
    change(
        "file_speakers",
        old.file_speakers != new.file_speakers,
        value(new.file_speakers),
    );
    change(
        "file_people",
        old.file_people != new.file_people,
        value(i64::from(new.file_people)),
    );
    change(
        "file_model",
        old.file_model != new.file_model,
        value(new.file_model.as_str()),
    );
    change(
        "compute",
        old.compute != new.compute,
        value(new.compute.as_str()),
    );
    change("history", old.history != new.history, value(new.history));
    change(
        "auto_update",
        old.auto_update != new.auto_update,
        value(new.auto_update),
    );
    change(
        "words",
        old.words != new.words,
        value(word_list(&new.words)),
    );
    change(
        "remote",
        old.remote != new.remote,
        remote_table(&new.remote),
    );
    if changes.is_empty() {
        return Ok(());
    }

    let text = read(path).map_err(|e| e.to_string())?;
    Config::parse(&text)?;
    let mut document: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    for (key, mut item) in changes {
        // The comment after a value belongs to its decoration.
        if let (Some(old), Some(new)) = (
            document.get(key).and_then(Item::as_value),
            item.as_value_mut(),
        ) {
            *new.decor_mut() = old.decor().clone();
        }
        document[key] = item;
    }
    // A symlinked config stays a symlink.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let temporary = target.with_extension("toml.tmp");
    let written = if document.get("api_key").is_some() || document.get("remote").is_some() {
        write_private(&temporary, &document.to_string())
    } else {
        std::fs::write(&temporary, document.to_string())
    };
    written.map_err(|e| e.to_string())?;
    std::fs::rename(&temporary, target).map_err(|e| e.to_string())
}

fn remote_table(remote: &Remote) -> toml_edit::Item {
    let text = toml::to_string(remote).expect("the settings serialize");
    let document: toml_edit::DocumentMut = text.parse().expect("they were just written");
    let table = document.as_table().clone();
    toml_edit::Item::Table(table)
}

/// A file with the key in it is for this user only, from its first byte.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    std::fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(text.as_bytes())
}

/// The words as an inline array, one to a line.
fn word_list(words: &[OwnWord]) -> toml_edit::Array {
    use toml_edit::{Array, InlineTable};

    let mut list: Array = words
        .iter()
        .map(|word| {
            let mut entry = InlineTable::new();
            entry.insert("written", word.written.as_str().into());
            if !word.heard.is_empty() {
                entry.insert("heard", Array::from_iter(&word.heard).into());
            }
            toml_edit::Value::from(entry)
        })
        .collect();
    for entry in list.iter_mut() {
        entry.decor_mut().set_prefix("\n    ");
    }
    if !list.is_empty() {
        list.set_trailing("\n");
        list.set_trailing_comma(true);
    }
    list
}

/// The spelling an enum has in the file.
fn serialized<T: Serialize>(value: &T) -> String {
    match toml::Value::try_from(value) {
        Ok(toml::Value::String(text)) => text,
        other => unreachable!("a unit enum serializes to a string: {other:?}"),
    }
}

/// An absent file reads as an empty one.
fn read(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

/// Puts a file that cannot be read aside as `.bak` and leaves an empty one, which means all
/// defaults. An earlier copy is not overwritten.
pub fn reset(path: &Path) -> std::io::Result<PathBuf> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let name = target.to_string_lossy();
    let copy = (0..)
        .map(|n| match n {
            0 => PathBuf::from(format!("{name}.bak")),
            n => PathBuf::from(format!("{name}.{n}.bak")),
        })
        .find(|copy| !copy.exists())
        .expect("some name is free");
    std::fs::copy(&target, &copy)?;
    std::fs::write(&target, "")?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_runtime_beside_the_program_comes_first() {
        let prefix = std::env::temp_dir().join(format!("kwispr-prefix-{}", std::process::id()));
        let program = prefix.join("bin/kwispr-live");
        let library = prefix.join("lib/libonnxruntime.so");
        let user = super::runtime_dir().join("lib/libonnxruntime.so");
        assert_eq!(super::ort_library(&program), user);
        std::fs::create_dir_all(prefix.join("lib")).unwrap();
        std::fs::write(&library, b"").unwrap();
        assert_eq!(super::ort_library(&program), library);
        std::fs::remove_dir_all(prefix).unwrap();
    }

    use super::*;

    fn temporary(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("kwispr-live-{}-{name}.toml", std::process::id()))
    }

    #[test]
    fn defaults_match_the_contract() {
        let c = Config::parse("").unwrap();
        assert_eq!((c.hotkey.as_str(), c.mode), ("F9", Mode::Hold));
        assert_eq!((c.threads, c.device), (4, DeviceKind::Cpu));
        assert_eq!((c.stop_delay_ms, c.max_seconds), (300, 300));
        assert_eq!((c.fillers, c.profanity), (true, Profanity::Off));
        assert_eq!(c.paste, PasteMethod::ShiftInsert);
        assert!(c.audio_device.is_empty());
    }

    #[test]
    fn missing_file_is_default_and_printed_config_parses_back() {
        let c = Config::load(Path::new("/nonexistent/live.toml")).unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(Config::parse(&c.print()).unwrap(), c);
    }

    #[test]
    fn values_are_read_and_checked() {
        let c = Config::parse(
            "mode = \"toggle\"\nhotkey = \"Meta+Space\"\npaste = \"ctrl-shift-v\"\n\
             profanity = \"mask\"\nmodel_directory = \"~/m\"",
        )
        .unwrap();
        assert_eq!(c.mode, Mode::Toggle);
        assert_eq!(c.paste, PasteMethod::CtrlShiftV);
        assert_eq!(c.profanity, Profanity::Mask);
        assert_eq!(c.model_directory, home().join("m"));
        for bad in [
            "threads = 0",
            "threads = 9",
            "max_seconds = 0",
            "hotkey = \"Ctrl+.\"",
            "hotkey = \"Nope\"",
            "typo = 1",
            "mode = \"press\"",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn changes_are_saved_without_losing_the_file() {
        let path = temporary("changes");
        std::fs::write(&path, "# mine\nhotkey = \"F8\" # keep\nthreads = 2\n").unwrap();
        let old = Config::load(&path).unwrap();
        let new = Config {
            hotkey: "Ctrl+F19".into(),
            mode: Mode::Toggle,
            audio_device: "a \"b\"".into(),
            paste: PasteMethod::CtrlShiftV,
            stop_delay_ms: 450,
            fillers: false,
            profanity: Profanity::Remove,
            ..old.clone()
        };
        persist(&path, &old, &new).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && text.contains("# keep"), "{text}");
        assert_eq!(Config::load(&path).unwrap(), new);
        // Only what changed is written.
        std::fs::write(&path, "threads = 3\n").unwrap();
        let fillers = Config {
            fillers: true,
            ..new.clone()
        };
        persist(&path, &new, &fillers).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "threads = 3\nfillers = true\n"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_file_with_the_key_is_private_and_printing_hides_it() {
        use std::os::unix::fs::PermissionsExt as _;

        let path = temporary("key");
        std::fs::write(&path, "api = true\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let old = Config::load(&path).unwrap();
        assert!(!old.api_lan && old.api_key.is_empty());
        let new = Config {
            api_lan: true,
            api_key: "kw-secret".into(),
            ..old.clone()
        };
        persist(&path, &old, &new).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(Config::load(&path).unwrap(), new);
        assert!(!new.print().contains("kw-secret"), "{}", new.print());
        // It stays private when something else is saved.
        let later = Config {
            fillers: false,
            ..new.clone()
        };
        persist(&path, &new, &later).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn words_are_saved_and_old_files_still_load() {
        let path = temporary("words");
        let word = |written: &str, heard: &[&str]| OwnWord {
            written: written.into(),
            heard: heard.iter().map(|s| s.to_string()).collect(),
        };
        // A file from before these keys existed.
        std::fs::write(&path, "hotkey = \"F8\"\nfillers = false\n").unwrap();
        let old = Config::load(&path).unwrap();
        assert!(old.english_terms && old.words.is_empty() && !old.refine);
        assert!(old.history && old.auto_update);
        assert_eq!(old.compute, "");
        assert_eq!((old.api, old.api_port, old.mcp), (false, 19660, false));
        // Who had the URL on keeps it; agents are asked about separately.
        let had = Config::parse("api = true\napi_port = 80\n").unwrap();
        assert_eq!((had.api, had.api_port, had.mcp), (true, 80, false));
        let new = Config {
            english_terms: false,
            refine: true,
            history: false,
            auto_update: false,
            api: true,
            api_port: 20000,
            mcp: true,
            compute: "card|0000:01:00.0|ab|RTX".into(),
            words: vec![word("Vercel", &["версель", "весел"]), word("a \"b\"", &[])],
            ..old.clone()
        };
        persist(&path, &old, &new).unwrap();
        assert_eq!(Config::load(&path).unwrap(), new);
        assert_eq!(Config::parse(&new.print()).unwrap(), new);
        // A list written by hand as tables is replaced, and what follows survives.
        std::fs::write(&path, "[[words]]\nwritten = \"X\"\n").unwrap();
        let by_hand = Config::load(&path).unwrap();
        for words in [vec![word("Y", &[])], Vec::new()] {
            let changed = Config {
                words,
                english_terms: false,
                ..by_hand.clone()
            };
            std::fs::write(&path, "threads = 2\n\n[[words]]\nwritten = \"X\"\n").unwrap();
            let before = Config::load(&path).unwrap();
            persist(&path, &before, &changed).unwrap();
            let loaded = Config::load(&path).unwrap();
            assert_eq!((loaded.threads, loaded.words), (2, changed.words));
            assert!(!loaded.english_terms);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_broken_file_is_not_overwritten() {
        for broken in ["hotkey = \"F8", "typo = 1\n", "threads = 90\n"] {
            let path = temporary("broken");
            std::fs::write(&path, broken).unwrap();
            let old = Config::default();
            let new = Config {
                fillers: false,
                ..old.clone()
            };
            assert!(persist(&path, &old, &new).is_err(), "{broken}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn a_broken_file_is_reset_and_kept_aside() {
        let path = temporary("reset");
        std::fs::write(&path, "typo = 1\n").unwrap();
        let copy = reset(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typo = 1\n");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        std::fs::write(&path, "typo = 2\n").unwrap();
        let second = reset(&path).unwrap();
        assert_ne!(copy, second);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "typo = 1\n");
        for file in [path, copy, second] {
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn a_save_that_fails_is_reported() {
        let old = Config::default();
        let new = Config {
            fillers: false,
            ..old.clone()
        };
        assert!(persist(Path::new("/proc/kwispr/live.toml"), &old, &new).is_err());
    }
}
