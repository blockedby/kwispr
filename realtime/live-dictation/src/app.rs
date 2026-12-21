//! Runs the state machine on the GPUI loop and carries out its effects.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use futures::{FutureExt as _, StreamExt as _, channel::mpsc::UnboundedSender};
use gpui::{App, AsyncApp, QuitMode};
use text_cleanup::clean;

use crate::{
    audio::Capture,
    config::{Config, Mode, Profanity, persist_switches},
    control, hotkey,
    keys::Hotkey,
    overlay::{self, Status, View},
    paste::Paster,
    recognizer::{Output, Recognizer, Text},
    state::{Effect, Failure, Input, Machine},
    tray,
};

pub enum Event {
    Input(Input),
    Recognizer(Output),
    /// Registration result of the hotkey.
    Hotkey(Result<(), String>),
    Switches(bool, Profanity),
    Quit,
}

pub type Sender = UnboundedSender<Event>;

/// How long an error stays on screen.
const ERROR_SHOWN: Duration = Duration::from_secs(4);
/// A source that has sent nothing by now is not a working microphone.
const SILENT_SOURCE: Duration = Duration::from_secs(3);

struct Dictation {
    config: Config,
    path: PathBuf,
    machine: Machine,
    sender: Sender,
    recognizer: Recognizer,
    overlay: overlay::Controller,
    tray: Option<ksni::blocking::Handle<tray::Tray>>,
    paster: mpsc::Sender<(u64, String)>,
    capture: Option<(u64, Capture, Arc<AtomicBool>)>,
    text: Text,
    view: View,
    hotkey_error: Option<String>,
    model_ok: Option<bool>,
    /// Grows with every change of the overlay, so that an old timer cannot hide it.
    shown: u64,
}

impl Dictation {
    fn after(&self, delay: Duration, input: Input, cx: &mut AsyncApp) {
        let sender = self.sender.clone();
        let timer = cx.background_executor().timer(delay);
        cx.background_executor()
            .spawn(async move {
                timer.await;
                let _ = sender.unbounded_send(Event::Input(input));
            })
            .detach();
    }

    fn show(&mut self, view: View, cx: &mut AsyncApp) {
        self.shown += 1;
        self.view = view.clone();
        cx.update(|cx| self.overlay.show(view, cx));
    }

    fn hide(&mut self, cx: &mut AsyncApp) {
        self.shown += 1;
        cx.update(|cx| self.overlay.hide(cx));
    }

    fn error(&mut self, message: String, cx: &mut AsyncApp) {
        log::warn!("shown to the user: {message}");
        self.show(View::error(message), cx);
        let shown = self.shown;
        let sender = self.sender.clone();
        let timer = cx.background_executor().timer(ERROR_SHOWN);
        cx.background_executor()
            .spawn(async move {
                timer.await;
                // Sent as an event so that the check runs on the UI thread.
                let _ = sender.unbounded_send(Event::Input(Input::Pasted {
                    id: ERROR_TIMER,
                    error: Some(shown.to_string()),
                }));
            })
            .detach();
    }

    fn cleaned(&self, status: Status) -> View {
        let cleanup = self.config.cleanup();
        View::text(
            &clean(self.text.confirmed(), &cleanup),
            clean(&self.text.all(), &cleanup),
            status,
        )
    }

    fn update_tray(&self) {
        let Some(tray) = &self.tray else { return };
        let status = if let Some(error) = &self.hotkey_error {
            error.clone()
        } else {
            match self.model_ok {
                None => "Загрузка модели".into(),
                Some(false) => "Модель не найдена".into(),
                Some(true) if !self.machine.is_idle() => "Идёт диктовка".into(),
                Some(true) => format!(
                    "Готово: {} ({})",
                    self.config.hotkey,
                    match self.config.mode {
                        Mode::Hold => "удерживать",
                        Mode::Toggle => "нажать дважды",
                    }
                ),
            }
        };
        tray.update(|tray| tray.status = status);
    }

    fn input(&mut self, input: Input, cx: &mut AsyncApp) {
        if let Input::Pasted {
            id: ERROR_TIMER,
            error,
        } = &input
        {
            if error.as_deref() == Some(&self.shown.to_string()) {
                self.hide(cx);
            }
            return;
        }
        if !matches!(input, Input::Heard(_)) {
            log::info!("input {}", describe(&input));
        }
        let was_idle = self.machine.is_idle();
        for effect in self.machine.handle(input) {
            self.effect(effect, cx);
        }
        if was_idle != self.machine.is_idle() {
            self.update_tray();
        }
    }

    fn effect(&mut self, effect: Effect, cx: &mut AsyncApp) {
        match effect {
            Effect::Start(id) => {
                self.text = Text::default();
                self.recognizer.start(id);
                self.show(View::default(), cx);
                self.start_capture(id, cx);
                let max = Duration::from_secs(self.config.max_seconds);
                self.after(max, Input::MaxReached(id), cx);
            }
            Effect::DelayStop(id) => {
                let delay = Duration::from_millis(self.config.stop_delay_ms);
                self.after(delay, Input::StopDelayElapsed(id), cx);
                let view = View {
                    status: Status::Finishing,
                    ..self.view.clone()
                };
                self.show(view, cx);
            }
            // The reader thread drains the pipe and then finishes the session.
            Effect::Finalize(_) => self.stop_capture(),
            Effect::Discard(id) => {
                self.recognizer.cancel(id);
                self.stop_capture();
            }
            Effect::Paste { id, text } => {
                let view = View::text(&text, text.clone(), Status::Finishing);
                self.show(view, cx);
                let _ = self.paster.send((id, text));
            }
            Effect::Hide => self.hide(cx),
            Effect::Error(message) => self.error(message, cx),
        }
    }

    fn start_capture(&mut self, id: u64, cx: &mut AsyncApp) {
        let started = Instant::now();
        let heard = Arc::new(AtomicBool::new(false));
        let flag = heard.clone();
        let recognizer = self.recognizer.clone();
        let samples = move |samples: Vec<f32>| {
            if !flag.swap(true, Ordering::SeqCst) {
                log::info!("first audio after {} ms", started.elapsed().as_millis());
            }
            recognizer.audio(id, samples);
        };
        let flag = heard.clone();
        let recognizer = self.recognizer.clone();
        let sender = self.sender.clone();
        let end = move |by_itself: bool| {
            // The loss goes out first, so it is handled before the result.
            if by_itself {
                let _ = sender.unbounded_send(Event::Input(Input::AudioLost {
                    id,
                    heard_audio: flag.load(Ordering::SeqCst),
                }));
            }
            recognizer.finish(id);
        };
        match Capture::start(&self.config.audio_device, samples, end) {
            Ok(capture) => {
                self.capture = Some((id, capture, heard));
                self.after(SILENT_SOURCE, Input::MaxReached(WATCHDOG | id), cx);
            }
            Err(error) => {
                log::error!("parec: {error}");
                let _ = self.sender.unbounded_send(Event::Input(Input::AudioLost {
                    id,
                    heard_audio: false,
                }));
            }
        }
    }

    fn stop_capture(&mut self) {
        if let Some((_, mut capture, _)) = self.capture.take() {
            capture.stop();
        }
    }

    fn watchdog(&mut self, id: u64, cx: &mut AsyncApp) {
        if let Some((current, _, heard)) = &self.capture
            && *current == id
            && !heard.load(Ordering::SeqCst)
        {
            self.input(
                Input::AudioLost {
                    id,
                    heard_audio: false,
                },
                cx,
            );
        }
    }

    fn event(&mut self, event: Event, cx: &mut AsyncApp) {
        match event {
            Event::Input(Input::MaxReached(id)) if id & WATCHDOG != 0 => {
                self.watchdog(id & !WATCHDOG, cx)
            }
            Event::Input(input) => self.input(input, cx),
            Event::Recognizer(Output::Model(ok)) => {
                self.model_ok = Some(ok);
                self.update_tray();
            }
            Event::Recognizer(Output::Text { id, text }) => {
                // Only the live dictation may touch the overlay.
                if self.capture.as_ref().is_some_and(|(c, ..)| *c == id) {
                    self.text = text;
                    if !self.text.all().is_empty() {
                        let view = self.cleaned(self.view.status.clone());
                        self.show(view, cx);
                        self.input(Input::Heard(id), cx);
                    }
                }
            }
            Event::Recognizer(Output::Done { id, text }) => {
                let text = clean(&text.all(), &self.config.cleanup());
                self.input(Input::Transcribed { id, text }, cx);
            }
            Event::Recognizer(Output::Failed { id, failure }) => {
                if failure == Failure::Model {
                    self.model_ok = Some(false);
                }
                self.input(Input::Failed { id, failure }, cx);
            }
            Event::Hotkey(result) => {
                self.hotkey_error = result.err();
                if let Some(message) = self.hotkey_error.clone() {
                    self.error(message, cx);
                }
                self.update_tray();
            }
            Event::Switches(fillers, profanity) => {
                self.config.fillers = fillers;
                self.config.profanity = profanity;
                if let Err(error) = persist_switches(&self.path, fillers, profanity) {
                    log::error!("cannot save {}: {error}", self.path.display());
                }
            }
            Event::Quit => {}
        }
    }
}

/// How long the invisible first window lives.
const WARM_UP: Duration = Duration::from_millis(500);
/// Marks a `MaxReached` input as the silent-source check.
const WATCHDOG: u64 = 1 << 63;
/// Marks a `Pasted` input as the error message timer.
const ERROR_TIMER: u64 = u64::MAX;

/// For the log: never the recognized text.
fn describe(input: &Input) -> String {
    match input {
        Input::Transcribed { id, text } => {
            format!(
                "Transcribed {{ id: {id}, chars: {} }}",
                text.chars().count()
            )
        }
        other => format!("{other:?}"),
    }
}

pub fn run(config: Config, path: PathBuf, key: Hotkey) -> Result<(), String> {
    let (sender, mut events) = futures::channel::mpsc::unbounded();
    let server = control::serve(sender.clone())?;

    let mut signals =
        signal_hook::iterator::Signals::new([libc::SIGINT, libc::SIGTERM, libc::SIGHUP])
            .map_err(|e| e.to_string())?;
    let quit = sender.clone();
    std::thread::spawn(move || {
        for _ in signals.forever() {
            let _ = quit.unbounded_send(Event::Quit);
        }
    });

    let results = sender.clone();
    let recognizer = Recognizer::spawn(&config, move |output| {
        let _ = results.unbounded_send(Event::Recognizer(output));
    });

    let (paster, jobs) = mpsc::channel::<(u64, String)>();
    let results = sender.clone();
    let method = config.paste;
    std::thread::Builder::new()
        .name("paste".into())
        .spawn(move || {
            let mut paster = Paster::new();
            for (id, text) in jobs {
                let started = Instant::now();
                let error = paster.paste(&text, method).err();
                log::info!("paste step took {} ms", started.elapsed().as_millis());
                let _ = results.unbounded_send(Event::Input(Input::Pasted { id, error }));
            }
        })
        .map_err(|e| e.to_string())?;

    let origin = Instant::now();
    hotkey::spawn(config.hotkey.clone(), key, origin, sender.clone());
    let tray = tray::spawn(sender.clone(), config.fillers, config.profanity);

    gpui_platform::application()
        // The overlay window is destroyed on hide; the app lives on.
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            let mut dictation = Dictation {
                machine: Machine::new(config.mode),
                config,
                path,
                sender,
                recognizer,
                overlay: Default::default(),
                tray,
                paster,
                capture: None,
                text: Text::default(),
                view: View::default(),
                hotkey_error: None,
                model_ok: None,
                shown: 0,
            };
            dictation.overlay.warm_up(cx);
            let warmed = cx.background_executor().timer(WARM_UP);
            cx.spawn(async move |cx| {
                let server = server;
                let mut warmed = warmed.fuse();
                loop {
                    let event = futures::select! {
                        event = events.next() => event,
                        () = warmed => {
                            cx.update(|cx| dictation.overlay.end_warm_up(cx));
                            continue;
                        }
                    };
                    let Some(event) = event else { break };
                    if matches!(event, Event::Quit) {
                        break;
                    }
                    dictation.event(event, cx);
                }
                dictation.stop_capture();
                hotkey::unregister();
                drop(server);
                log::info!("quit");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    Ok(())
}
