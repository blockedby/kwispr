//! `~/.config/kwispr/live.toml`: the app's own file, never `config.env`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use text_cleanup::ProfanityMode;

use crate::keys::Hotkey;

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
    pub paste: PasteMethod,
    pub fillers: bool,
    pub profanity: Profanity,
    /// PCI device id for the overlay, such as "0x2208"; empty lets GPUI choose.
    pub gpu_id: String,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn runtime_dir() -> PathBuf {
    home().join(".local/share/kwispr-live")
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model_family: speech_core::gigaam::FAMILY.into(),
            model_directory: runtime_dir().join("model"),
            threads: 4,
            device: DeviceKind::Cpu,
            ort_library: runtime_dir().join("lib/libonnxruntime.so"),
            audio_device: String::new(),
            hotkey: "F9".into(),
            mode: Mode::Hold,
            stop_delay_ms: 300,
            max_seconds: 300,
            paste: PasteMethod::ShiftInsert,
            fillers: true,
            profanity: Profanity::Off,
            gpu_id: String::new(),
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        for path in [&mut config.model_directory, &mut config.ort_library] {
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
        Ok(config)
    }

    /// A missing file means all defaults.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn default_path() -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"))
            .join("kwispr/live.toml")
    }

    pub fn print(&self) -> String {
        toml::to_string(self).expect("the config serializes")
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

/// Writes the two tray switches, keeping the rest of the file and its comments.
pub fn persist_switches(path: &Path, fillers: bool, profanity: Profanity) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    let mut document: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    document["fillers"] = toml_edit::value(fillers);
    document["profanity"] = toml_edit::value(match profanity {
        Profanity::Off => "off",
        Profanity::Remove => "remove",
        Profanity::Mask => "mask",
    });
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let temporary = path.with_extension("toml.tmp");
    std::fs::write(&temporary, document.to_string()).map_err(|e| e.to_string())?;
    // A symlinked config stays a symlink.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    std::fs::rename(&temporary, target).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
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
    fn switches_are_saved_without_losing_the_file() {
        let path = temporary("switches");
        std::fs::write(&path, "# mine\nhotkey = \"F8\" # keep\n").unwrap();
        persist_switches(&path, false, Profanity::Remove).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && text.contains("# keep"), "{text}");
        let c = Config::load(&path).unwrap();
        assert_eq!(
            (c.hotkey.as_str(), c.fillers, c.profanity),
            ("F8", false, Profanity::Remove)
        );
        std::fs::remove_file(path).unwrap();
    }
}
