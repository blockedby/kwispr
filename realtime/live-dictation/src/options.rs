//! What the tray and the settings window change, and when it takes effect.

use crate::{
    config::{Config, Mode, PasteMethod, Profanity},
    remote::Remote,
    words::OwnWord,
};

/// One choice made in the window or the tray. The hotkey is not here: it
/// counts only once KGlobalAccel has granted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Mode(Mode),
    Device(String),
    Paste(PasteMethod),
    StopDelay(u64),
    /// How much quieter other sounds are while recording, in percent.
    Quiet(u32),
    Fillers(bool),
    Profanity(Profanity),
    EnglishTerms(bool),
    Refine(bool),
    /// Recognition for other programs.
    Api(bool),
    ApiPort(u16),
    /// The URL is open to the local network.
    ApiLan(bool),
    ApiKey(String),
    /// Recognition for AI agents.
    Mcp(bool),
    /// Where GGUF models run.
    Compute(String),
    /// The whole list of the user's words.
    Words(Vec<OwnWord>),
    /// The settings of the API.
    Remote(Box<Remote>),
    /// The model for files; empty is the default.
    FileModel(String),
    FileSpeakers(bool),
    FilePeople(u32),
    History(bool),
    AutoUpdate(bool),
    /// The model that has just been loaded.
    Model(String),
}

impl Change {
    pub fn apply(self, config: &mut Config) {
        match self {
            Self::Mode(value) => config.mode = value,
            Self::Device(value) => config.audio_device = value,
            Self::Paste(value) => config.paste = value,
            Self::StopDelay(value) => config.stop_delay_ms = value,
            Self::Quiet(value) => config.quiet_percent = value,
            Self::Fillers(value) => config.fillers = value,
            Self::Profanity(value) => config.profanity = value,
            Self::EnglishTerms(value) => config.english_terms = value,
            Self::Refine(value) => config.refine = value,
            Self::Api(value) => config.api = value,
            Self::ApiPort(value) => config.api_port = value,
            Self::ApiLan(value) => config.api_lan = value,
            Self::ApiKey(value) => config.api_key = value,
            Self::Mcp(value) => config.mcp = value,
            Self::Compute(value) => config.compute = value,
            Self::Words(value) => config.words = value,
            Self::Remote(value) => config.remote = *value,
            Self::History(value) => config.history = value,
            Self::AutoUpdate(value) => config.auto_update = value,
            Self::Model(value) => config.model = value,
            Self::FileModel(value) => config.file_model = value,
            Self::FileSpeakers(value) => config.file_speakers = value,
            Self::FilePeople(value) => config.file_people = value,
        }
    }
}

/// `wanted` is what the user sees at once; `active` follows it between
/// dictations, so that one never changes under way.
#[derive(Debug, Clone)]
pub struct Options {
    pub active: Config,
    pub wanted: Config,
}

impl Options {
    pub fn new(config: Config) -> Self {
        Self {
            active: config.clone(),
            wanted: config,
        }
    }

    pub fn pending(&self) -> bool {
        self.active != self.wanted
    }

    /// Takes the wanted settings into use if nothing is being dictated.
    pub fn apply(&mut self, idle: bool) -> bool {
        let due = idle && self.pending();
        if due {
            self.active = self.wanted.clone();
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Input, Machine};

    #[test]
    fn a_change_waits_for_the_end_of_the_dictation() {
        let mut options = Options::new(Config::default());
        let mut machine = Machine::new(options.active.mode);
        machine.handle(Input::Start);
        Change::Mode(Mode::Toggle).apply(&mut options.wanted);
        Change::Paste(PasteMethod::CtrlV).apply(&mut options.wanted);
        assert!(!options.apply(machine.is_idle()));
        assert_eq!(options.active.paste, PasteMethod::ShiftInsert);
        assert!(options.pending());

        machine.handle(Input::Stop);
        machine.handle(Input::StopDelayElapsed(1));
        assert!(!options.apply(machine.is_idle()));
        machine.handle(Input::Transcribed {
            id: 1,
            text: String::new(),
        });
        assert!(options.apply(machine.is_idle()));
        assert_eq!(
            (options.active.mode, options.active.paste),
            (Mode::Toggle, PasteMethod::CtrlV)
        );
        assert!(!options.apply(true));
    }
}
