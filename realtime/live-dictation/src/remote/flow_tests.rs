//! The life of a dictation through the API, with the real state machine, the real requests
//! and a fake server: what gets pasted.

use std::{
    sync::{Arc, atomic::AtomicBool, atomic::Ordering},
    time::{Duration, Instant},
};

use super::{
    Error, Kind, Remote,
    flow::{Outcome, Requests},
    patience,
    tests::{OK, server},
};
use crate::{
    config::{Config, Mode},
    options::{Change, Options},
    state::{Effect, Input, Machine},
};

const DOWN: (&str, &str) = ("503 Service Unavailable", "");

struct Rig {
    machine: Machine,
    requests: Requests,
    pasted: Vec<String>,
}

impl Rig {
    fn new() -> Self {
        let mut machine = Machine::new(Mode::Toggle);
        // As with a model that gives its text after the release.
        machine.set_live(false);
        Self {
            machine,
            requests: Requests::default(),
            pasted: Vec::new(),
        }
    }

    fn handle(&mut self, input: Input) {
        for effect in self.machine.handle(input) {
            match effect {
                Effect::Discard(id) => self.requests.cancel(id),
                Effect::Paste { id, text } => {
                    self.pasted.push(text);
                    self.handle(Input::Pasted { id, error: None });
                }
                _ => {}
            }
        }
    }

    /// Records and releases; the request of the returned dictation is under way.
    fn dictate(&mut self, id: u64, local: &str) -> Arc<AtomicBool> {
        self.handle(Input::Start);
        self.handle(Input::Stop);
        self.handle(Input::StopDelayElapsed(id));
        assert!(self.machine.finalizing(id));
        let audio = Arc::new(vec![0.1; 16_000]);
        self.requests.start(id, local.into(), audio)
    }

    fn answer(&mut self, id: u64, result: Result<String, Error>) -> Option<Outcome> {
        if !self.machine.finalizing(id) {
            return None;
        }
        let outcome = self.requests.answer(id, result, true, false)?;
        let text = outcome.text.clone();
        self.handle(Input::Transcribed { id, text });
        Some(outcome)
    }

    fn retry(&mut self, settings: &Remote) -> Outcome {
        let id = self.machine.retry().expect("idle");
        let (audio, cancelled) = self.requests.retry(id).expect("kept");
        let result = settings.transcribe(&audio, None, &cancelled);
        self.answer(id, result).expect("waited for")
    }
}

fn remote(url: &str) -> Remote {
    Remote {
        enabled: true,
        kind: Kind::OpenaiTranscriptions,
        url: url.into(),
        ..Remote::default()
    }
}

fn send(settings: &Remote, deadline: Option<Instant>) -> Result<String, Error> {
    settings.transcribe(&vec![0.1; 16_000], deadline, &AtomicBool::new(false))
}

#[test]
fn without_the_fallback_nothing_is_pasted_until_a_retry_succeeds() {
    let api = server(&[DOWN, DOWN, DOWN, OK]);
    let mut rig = Rig::new();
    rig.dictate(1, "");
    let outcome = rig.answer(1, send(&remote(&api.url), None)).unwrap();
    assert_eq!(api.count(), 3);
    assert!(outcome.error.unwrap().contains("503"));
    assert_eq!((rig.pasted.len(), rig.requests.can_retry()), (0, true));
    assert!(rig.machine.is_idle());

    rig.retry(&remote(&api.url));
    assert_eq!(rig.pasted, ["Привет, мир."]);
    assert!(!rig.requests.can_retry());
}

#[test]
fn with_the_fallback_the_local_text_is_pasted_once_and_a_retry_still_works() {
    let api = server(&[DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, OK]);
    let mut rig = Rig::new();
    rig.dictate(1, "местный текст");
    let outcome = rig.answer(1, send(&remote(&api.url), None)).unwrap();
    assert!(outcome.aside.unwrap().starts_with("Вставлено без API"));
    assert_eq!(rig.pasted, ["местный текст"]);

    // A retry that fails too pastes nothing and does not speak of the local model.
    let again = rig.retry(&remote(&api.url));
    assert_eq!(
        again.error.unwrap(),
        "API: ошибка сервера (HTTP 503). Запись можно повторить из трея."
    );
    assert!(rig.requests.can_retry());
    rig.retry(&remote(&api.url));
    assert_eq!(rig.pasted, ["местный текст", "Привет, мир."]);
}

#[test]
fn a_silent_server_gives_way_to_the_local_text_at_the_time_limit() {
    let api = server(&[("", "")]);
    let mut rig = Rig::new();
    rig.dictate(1, "местный текст");
    let deadline = Instant::now() + Duration::from_millis(300);
    rig.answer(1, send(&remote(&api.url), Some(deadline)));
    assert_eq!(rig.pasted, ["местный текст"]);
    assert_eq!(patience(10 * 16_000), Duration::from_secs(25));
}

#[test]
fn a_cancelled_request_pastes_nothing_and_the_key_leaves_a_running_one_alone() {
    let mut rig = Rig::new();
    let cancelled = rig.dictate(1, "первый");
    rig.handle(Input::Cancel);
    assert!(cancelled.load(Ordering::SeqCst) && rig.machine.is_idle());
    // The next one has its own text only, whenever the old answer arrives.
    rig.dictate(2, "");
    assert_eq!(rig.answer(1, Ok("первый".into())), None);
    // The dictation key does nothing while a request runs.
    rig.handle(Input::KeyDown { at: Duration::ZERO });
    rig.handle(Input::KeyUp { at: Duration::ZERO });
    rig.handle(Input::Toggle);
    assert!(rig.machine.finalizing(2));
    rig.answer(2, Ok("второй".into()));
    assert_eq!(rig.pasted, ["второй"]);
    assert!(!rig.requests.can_retry());
}

#[test]
fn settings_changed_during_a_request_wait_for_its_end() {
    let config = Config {
        remote: remote("http://127.0.0.1:1/x"),
        ..Config::default()
    };
    let mut options = Options::new(config);
    let mut rig = Rig::new();
    rig.dictate(1, "");
    let mut off = options.wanted.remote.clone();
    off.enabled = false;
    Change::Remote(Box::new(off)).apply(&mut options.wanted);
    assert!(!options.apply(rig.machine.is_idle()));
    assert!(options.active.remote.enabled);
    rig.answer(1, Ok("отправленное".into()));
    assert_eq!(rig.pasted, ["отправленное"]);
    assert!(options.apply(rig.machine.is_idle()));
    assert!(!options.active.remote.enabled);
}
