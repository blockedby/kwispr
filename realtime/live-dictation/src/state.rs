//! The dictation state machine: inputs in, effects out. No I/O, no GPUI, no clocks.

use std::time::Duration;

use crate::config::Mode;

/// A hotkey held shorter than this with nothing recognized is a slip, not a dictation.
const SHORT_TAP: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Model,
    Recognition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Hotkey events; `at` is monotonic time from any fixed origin.
    KeyDown {
        at: Duration,
    },
    KeyUp {
        at: Duration,
    },
    Start,
    Stop,
    Toggle,
    Cancel,
    MaxReached(u64),
    StopDelayElapsed(u64),
    /// The recognizer has produced text for this dictation.
    Heard(u64),
    /// The audio source ended by itself; `heard_audio` tells whether it ever delivered.
    AudioLost {
        id: u64,
        heard_audio: bool,
    },
    Transcribed {
        id: u64,
        text: String,
    },
    /// The live text, to be pasted unless a second pass gives a better one.
    Draft {
        id: u64,
        text: String,
    },
    /// The second pass is over; `None` leaves the draft: it failed or took too long.
    Refined {
        id: u64,
        text: Option<String>,
    },
    Failed {
        id: u64,
        failure: Failure,
    },
    Pasted {
        id: u64,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Start the microphone and a fresh recognition session, arm the length limit
    /// and show the listening overlay.
    Start(u64),
    /// Keep recording for the stop delay, then report `StopDelayElapsed`.
    DelayStop(u64),
    /// Stop the microphone and flush the recognizer.
    Finalize(u64),
    /// Stop the microphone and drop whatever was recorded.
    Discard(u64),
    /// Keep the draft on screen while the second pass runs.
    Refine {
        id: u64,
        text: String,
    },
    Paste {
        id: u64,
        text: String,
    },
    Hide,
    Error(String),
}

/// What the tray shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Recording,
    Finishing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Idle,
    /// `pressed` is set when the hotkey started it, so only then a release stops it.
    Recording {
        pressed: Option<Duration>,
    },
    Stopping,
    Finalizing,
    /// The second pass runs; `draft` is what it may improve.
    Refining {
        draft: String,
    },
    Pasting,
}

pub struct Machine {
    mode: Mode,
    phase: Phase,
    id: u64,
    heard: bool,
    /// The model gives text while recording.
    live: bool,
}

impl Machine {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            phase: Phase::Idle,
            id: 0,
            heard: false,
            live: true,
        }
    }

    pub fn set_live(&mut self, live: bool) {
        self.live = live;
    }

    pub fn is_idle(&self) -> bool {
        self.phase == Phase::Idle
    }

    /// Dictation `id` waits for its second pass.
    pub fn refining(&self, id: u64) -> bool {
        id == self.id && matches!(self.phase, Phase::Refining { .. })
    }

    /// Dictation `id` waits for its live text.
    pub fn finalizing(&self, id: u64) -> bool {
        id == self.id && self.phase == Phase::Finalizing
    }

    pub fn activity(&self) -> Activity {
        match self.phase {
            Phase::Idle => Activity::Idle,
            Phase::Recording { .. } => Activity::Recording,
            Phase::Stopping | Phase::Finalizing | Phase::Refining { .. } | Phase::Pasting => {
                Activity::Finishing
            }
        }
    }

    /// Only between dictations: a running one keeps the mode it began with.
    pub fn set_mode(&mut self, mode: Mode) {
        debug_assert!(self.is_idle());
        self.mode = mode;
    }

    fn start(&mut self, pressed: Option<Duration>) -> Vec<Effect> {
        let mut effects = Vec::new();
        match &mut self.phase {
            Phase::Idle => {}
            // The wait for a better text ends here: the previous dictation is pasted as it
            // is, ahead of anything the new one will give.
            Phase::Refining { draft } => effects.push(Effect::Paste {
                id: self.id,
                text: std::mem::take(draft),
            }),
            // The previous dictation is still being finished: nothing changes.
            _ => return effects,
        }
        self.id += 1;
        self.heard = false;
        self.phase = Phase::Recording { pressed };
        effects.push(Effect::Start(self.id));
        effects
    }

    /// A recording that is already there waits for its text again, as after a release.
    pub fn retry(&mut self) -> Option<u64> {
        if !self.is_idle() {
            return None;
        }
        self.id += 1;
        self.phase = Phase::Finalizing;
        Some(self.id)
    }

    fn stop(&mut self) -> Vec<Effect> {
        if !matches!(self.phase, Phase::Recording { .. }) {
            return Vec::new();
        }
        self.phase = Phase::Stopping;
        vec![Effect::DelayStop(self.id)]
    }

    fn cancel(&mut self) -> Vec<Effect> {
        match self.phase {
            // Keys may already be on their way to the target; too late to cancel.
            Phase::Idle | Phase::Pasting => Vec::new(),
            _ => {
                self.phase = Phase::Idle;
                vec![Effect::Discard(self.id), Effect::Hide]
            }
        }
    }

    fn fail(&mut self, message: &str) -> Vec<Effect> {
        self.phase = Phase::Idle;
        vec![Effect::Discard(self.id), Effect::Error(message.into())]
    }

    pub fn handle(&mut self, input: Input) -> Vec<Effect> {
        let recording = matches!(self.phase, Phase::Recording { .. });
        let capturing = recording || self.phase == Phase::Stopping;
        let working = capturing || self.phase == Phase::Finalizing;
        match input {
            Input::KeyDown { at } => match (self.mode, recording) {
                (Mode::Toggle, true) => self.stop(),
                (_, false) => self.start(Some(at)),
                (Mode::Hold, true) => Vec::new(),
            },
            Input::KeyUp { at } => match (self.mode, &self.phase) {
                (
                    Mode::Hold,
                    Phase::Recording {
                        pressed: Some(since),
                    },
                ) => {
                    let since = *since;
                    if !self.heard && at.saturating_sub(since) < SHORT_TAP {
                        self.cancel()
                    } else {
                        self.stop()
                    }
                }
                // Unpaired, or releases mean nothing in toggle mode.
                _ => Vec::new(),
            },
            Input::Start => self.start(None),
            Input::Stop => self.stop(),
            Input::Toggle if recording => self.stop(),
            Input::Toggle => self.start(None),
            Input::Cancel => self.cancel(),
            Input::MaxReached(id) if id == self.id => self.stop(),
            Input::Heard(id) if id == self.id => {
                self.heard = true;
                Vec::new()
            }
            Input::StopDelayElapsed(id) if id == self.id && self.phase == Phase::Stopping => {
                self.phase = Phase::Finalizing;
                vec![Effect::Finalize(id)]
            }
            Input::AudioLost { id, heard_audio } if id == self.id && capturing => {
                // A model without partials has heard nothing yet by design.
                if heard_audio && (self.heard || !self.live) {
                    // Keep what was said before the source disappeared.
                    self.phase = Phase::Finalizing;
                    vec![Effect::Finalize(id)]
                } else {
                    self.fail("Нет микрофона")
                }
            }
            Input::Failed { id, failure } if id == self.id && working => self.fail(match failure {
                Failure::Model => "Модель не готова",
                Failure::Recognition => "Ошибка распознавания",
            }),
            Input::Transcribed { id, text } if id == self.id && self.phase == Phase::Finalizing => {
                if text.trim().is_empty() {
                    self.phase = Phase::Idle;
                    vec![Effect::Hide]
                } else {
                    self.phase = Phase::Pasting;
                    vec![Effect::Paste { id, text }]
                }
            }
            Input::Draft { id, text } if id == self.id && self.phase == Phase::Finalizing => {
                self.phase = Phase::Refining {
                    draft: text.clone(),
                };
                vec![Effect::Refine { id, text }]
            }
            Input::Refined { id, text } if id == self.id => {
                match std::mem::replace(&mut self.phase, Phase::Pasting) {
                    Phase::Refining { draft } => vec![Effect::Paste {
                        id,
                        text: text.unwrap_or(draft),
                    }],
                    // Late: the draft is gone already.
                    other => {
                        self.phase = other;
                        Vec::new()
                    }
                }
            }
            Input::Pasted { id, error } if id == self.id && self.phase == Phase::Pasting => {
                self.phase = Phase::Idle;
                vec![match error {
                    Some(message) => Effect::Error(message),
                    None => Effect::Hide,
                }]
            }
            // Stale or irrelevant.
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn down(m: &mut Machine, ms: u64) -> Vec<Effect> {
        m.handle(Input::KeyDown { at: at(ms) })
    }

    fn up(m: &mut Machine, ms: u64) -> Vec<Effect> {
        m.handle(Input::KeyUp { at: at(ms) })
    }

    fn text(id: u64, text: &str) -> Input {
        Input::Transcribed {
            id,
            text: text.into(),
        }
    }

    fn pasted(id: u64) -> Input {
        Input::Pasted { id, error: None }
    }

    fn finish(m: &mut Machine, id: u64) {
        assert_eq!(
            m.handle(Input::StopDelayElapsed(id)),
            [Effect::Finalize(id)]
        );
        assert_eq!(
            m.handle(text(id, "да")),
            [Effect::Paste {
                id,
                text: "да".into()
            }]
        );
        assert_eq!(m.handle(pasted(id)), [Effect::Hide]);
        assert!(m.is_idle());
    }

    #[test]
    fn hold_press_speak_release_paste() {
        let mut m = Machine::new(Mode::Hold);
        assert_eq!(down(&mut m, 0), [Effect::Start(1)]);
        assert_eq!(down(&mut m, 100), []);
        assert_eq!(up(&mut m, 2000), [Effect::DelayStop(1)]);
        finish(&mut m, 1);
    }

    #[test]
    fn toggle_uses_presses_only() {
        let mut m = Machine::new(Mode::Toggle);
        assert_eq!(down(&mut m, 0), [Effect::Start(1)]);
        assert_eq!(up(&mut m, 100), []);
        assert_eq!(down(&mut m, 3000), [Effect::DelayStop(1)]);
        assert_eq!(up(&mut m, 3100), []);
        finish(&mut m, 1);
    }

    #[test]
    fn unpaired_release_is_dropped() {
        let mut m = Machine::new(Mode::Hold);
        assert_eq!(up(&mut m, 0), []);
        // Started by ctl: a stray release does not stop it.
        assert_eq!(m.handle(Input::Start), [Effect::Start(1)]);
        assert_eq!(up(&mut m, 5000), []);
        assert_eq!(m.handle(Input::Stop), [Effect::DelayStop(1)]);
        assert_eq!(up(&mut m, 6000), []);
        finish(&mut m, 1);
    }

    #[test]
    fn press_while_finishing_changes_nothing() {
        let mut m = Machine::new(Mode::Hold);
        down(&mut m, 0);
        up(&mut m, 1000);
        // Stop delay, finalisation and pasting.
        assert_eq!(down(&mut m, 1100), []);
        assert_eq!(up(&mut m, 1150), []);
        m.handle(Input::StopDelayElapsed(1));
        assert_eq!(down(&mut m, 1400), []);
        assert_eq!(m.handle(Input::Start), []);
        m.handle(text(1, "да"));
        assert_eq!(down(&mut m, 1500), []);
        assert_eq!(m.handle(pasted(1)), [Effect::Hide]);
        // The key held through all of that releases without effect.
        assert_eq!(up(&mut m, 1600), []);
        assert_eq!(down(&mut m, 2000), [Effect::Start(2)]);
    }

    #[test]
    fn max_length_finishes_and_pastes() {
        let mut m = Machine::new(Mode::Hold);
        down(&mut m, 0);
        assert_eq!(m.handle(Input::MaxReached(1)), [Effect::DelayStop(1)]);
        assert_eq!(up(&mut m, 400_000), []);
        finish(&mut m, 1);
        // A limit armed for an old dictation is ignored.
        down(&mut m, 500_000);
        assert_eq!(m.handle(Input::MaxReached(1)), []);
    }

    #[test]
    fn cancel_discards_and_ignores_late_results() {
        let mut m = Machine::new(Mode::Toggle);
        for stage in 0..3 {
            let effects = m.handle(Input::Start);
            let [Effect::Start(id)] = effects[..] else {
                panic!("{effects:?}")
            };
            if stage > 0 {
                m.handle(Input::Stop);
            }
            if stage > 1 {
                m.handle(Input::StopDelayElapsed(id));
            }
            assert_eq!(m.handle(Input::Cancel), [Effect::Discard(id), Effect::Hide]);
            assert_eq!(m.handle(Input::StopDelayElapsed(id)), []);
            assert_eq!(m.handle(text(id, "поздно")), []);
            assert!(m.is_idle());
        }
        assert_eq!(m.handle(Input::Cancel), []);
    }

    #[test]
    fn empty_result_hides_without_pasting() {
        let mut m = Machine::new(Mode::Hold);
        down(&mut m, 0);
        up(&mut m, 1000);
        m.handle(Input::StopDelayElapsed(1));
        assert_eq!(m.handle(text(1, "  ")), [Effect::Hide]);
        assert!(m.is_idle());
    }

    /// A dictation up to the start of its second pass.
    fn drafted(m: &mut Machine, ms: u64, id: u64) {
        down(m, ms);
        up(m, ms + 1000);
        m.handle(Input::StopDelayElapsed(id));
        let effects = m.handle(Input::Draft {
            id,
            text: "черновик".into(),
        });
        assert_eq!(
            effects,
            [Effect::Refine {
                id,
                text: "черновик".into()
            }]
        );
        assert_eq!(m.activity(), Activity::Finishing);
    }

    fn refined(id: u64, text: Option<&str>) -> Input {
        Input::Refined {
            id,
            text: text.map(Into::into),
        }
    }

    fn paste(id: u64, text: &str) -> Effect {
        Effect::Paste {
            id,
            text: text.into(),
        }
    }

    #[test]
    fn the_second_pass_is_pasted_once() {
        let mut m = Machine::new(Mode::Hold);
        drafted(&mut m, 0, 1);
        assert_eq!(m.handle(refined(1, Some("точнее"))), [paste(1, "точнее")]);
        // The time limit fires afterwards, or the other way round: nothing more happens.
        assert_eq!(m.handle(refined(1, None)), []);
        assert_eq!(m.handle(pasted(1)), [Effect::Hide]);
        assert_eq!(m.handle(refined(1, Some("поздно"))), []);
        assert!(m.is_idle());
    }

    #[test]
    fn a_failed_or_slow_second_pass_leaves_the_draft() {
        let mut m = Machine::new(Mode::Hold);
        drafted(&mut m, 0, 1);
        assert_eq!(m.handle(refined(1, None)), [paste(1, "черновик")]);
        assert_eq!(m.handle(refined(1, Some("поздно"))), []);
    }

    #[test]
    fn a_press_during_the_second_pass_pastes_the_draft_and_records() {
        let mut m = Machine::new(Mode::Hold);
        drafted(&mut m, 0, 1);
        assert_eq!(down(&mut m, 2000), [paste(1, "черновик"), Effect::Start(2)]);
        // Neither the old result nor the old paste touches the new dictation.
        assert_eq!(m.handle(refined(1, Some("поздно"))), []);
        assert_eq!(m.handle(pasted(1)), []);
        assert_eq!(up(&mut m, 3000), [Effect::DelayStop(2)]);
        finish(&mut m, 2);
    }

    #[test]
    fn cancelling_during_the_second_pass_pastes_nothing() {
        let mut m = Machine::new(Mode::Toggle);
        m.handle(Input::Start);
        m.handle(Input::Stop);
        m.handle(Input::StopDelayElapsed(1));
        m.handle(Input::Draft {
            id: 1,
            text: "да".into(),
        });
        assert_eq!(m.handle(Input::Cancel), [Effect::Discard(1), Effect::Hide]);
        assert_eq!(m.handle(refined(1, Some("да"))), []);
        assert!(m.is_idle());
    }

    #[test]
    fn short_tap_without_speech_is_discarded() {
        let mut m = Machine::new(Mode::Hold);
        down(&mut m, 0);
        assert_eq!(up(&mut m, 100), [Effect::Discard(1), Effect::Hide]);
        down(&mut m, 1000);
        m.handle(Input::Heard(2));
        assert_eq!(up(&mut m, 1100), [Effect::DelayStop(2)]);
    }

    #[test]
    fn a_lost_microphone_keeps_speech_for_a_model_without_partials() {
        let mut m = Machine::new(Mode::Hold);
        m.set_live(false);
        down(&mut m, 0);
        assert_eq!(
            m.handle(Input::AudioLost {
                id: 1,
                heard_audio: true
            }),
            [Effect::Finalize(1)]
        );
    }

    #[test]
    fn errors() {
        let mut m = Machine::new(Mode::Hold);
        down(&mut m, 0);
        assert_eq!(
            m.handle(Input::AudioLost {
                id: 1,
                heard_audio: false
            }),
            [Effect::Discard(1), Effect::Error("Нет микрофона".into())]
        );
        down(&mut m, 1000);
        m.handle(Input::Heard(2));
        assert_eq!(
            m.handle(Input::AudioLost {
                id: 2,
                heard_audio: true
            }),
            [Effect::Finalize(2)]
        );
        assert_eq!(
            m.handle(Input::Failed {
                id: 2,
                failure: Failure::Model
            }),
            [Effect::Discard(2), Effect::Error("Модель не готова".into())]
        );
        down(&mut m, 2000);
        up(&mut m, 3000);
        m.handle(Input::StopDelayElapsed(3));
        m.handle(text(3, "да"));
        assert_eq!(m.handle(Input::Cancel), []);
        assert_eq!(
            m.handle(Input::Pasted {
                id: 3,
                error: Some("ошибка".into())
            }),
            [Effect::Error("ошибка".into())]
        );
        assert!(m.is_idle());
    }
}
