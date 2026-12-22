//! Runs the state machine on the GPUI loop and carries out its effects.

use std::{
    cell::Cell,
    path::PathBuf,
    process::Command,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use futures::{FutureExt as _, StreamExt as _, channel::mpsc::UnboundedSender};
use gpui::{App, AsyncApp, QuitMode, WindowHandle};
use text_cleanup::clean;

use crate::{
    audio::{self, Capture},
    autostart,
    config::{self, Config, Mode, PasteMethod},
    control,
    devices::{self, Device},
    hotkey,
    options::{Change, Options},
    overlay::{self, Status, View},
    paste::Paster,
    recognizer::{Output, Recognizer, Text},
    settings::{self, Settings},
    state::{Activity, Effect, Failure, Input, Machine},
    theme, tray,
};

pub enum Event {
    Input(Input),
    Recognizer(Output),
    /// Registration result of a key; `registered` tells whether any key works.
    Hotkey {
        spec: String,
        result: Result<(), String>,
        registered: bool,
    },
    /// A choice made in the tray or the settings window.
    Change(Change),
    Autostart(bool),
    /// The settings window is about to read a new hotkey.
    CaptureStarted,
    CaptureEnded(Option<String>),
    /// Start or stop the microphone check.
    Meter(bool),
    /// Time to redraw the level of check so-and-so.
    MeterTick(u64),
    MeterLost(u64),
    RefreshDevices,
    Devices(Result<Vec<Device>, String>),
    OpenFile,
    ShowSettings,
    /// Time to see whether the existing window really came forward.
    RaiseCheck,
    SettingsOpened,
    SettingsActivated,
    SettingsClosed,
    /// The error shown as the overlay's change number so-and-so has had its time.
    ErrorExpired(u64),
    /// Time to check that the source of this dictation has delivered anything.
    SilenceCheck(u64),
    Quit,
}

pub type Sender = UnboundedSender<Event>;

/// How long an error stays on screen.
const ERROR_SHOWN: Duration = Duration::from_secs(4);
/// A source that has sent nothing by now is not a working microphone.
const SILENT_SOURCE: Duration = Duration::from_secs(3);
/// The microphone check turns itself off.
const METER_LIMIT: Duration = Duration::from_secs(5);
const METER_FRAME: Duration = Duration::from_millis(50);
/// How long the compositor gets to focus a window that was asked for again.
const RAISE: Duration = Duration::from_millis(300);

struct Meter {
    id: u64,
    capture: Capture,
    started: Instant,
    /// Loudest level since the last frame, as `f32` bits.
    peak: Arc<AtomicU32>,
    heard: Arc<AtomicBool>,
}

struct Dictation {
    options: Options,
    path: PathBuf,
    /// The text of the config file as last read or written.
    seen: String,
    file_error: Option<String>,
    save_error: Option<String>,
    machine: Machine,
    sender: Sender,
    recognizer: Recognizer,
    overlay: overlay::Controller,
    tray: Option<ksni::blocking::Handle<tray::Tray>>,
    paster: mpsc::Sender<(u64, String, PasteMethod)>,
    capture: Option<(u64, Capture, Arc<AtomicBool>)>,
    text: Text,
    view: View,
    hotkey: mpsc::Sender<hotkey::Command>,
    hotkey_error: Option<String>,
    hotkey_registered: bool,
    /// A key chosen while a dictation was running.
    requested_hotkey: Option<String>,
    capturing: bool,
    model_ok: Option<bool>,
    /// An error is on the overlay.
    failing: bool,
    tray_view: tray::View,
    window: Rc<Cell<Option<WindowHandle<Settings>>>>,
    opening: Rc<Cell<bool>>,
    devices: Option<Result<Vec<Device>, String>>,
    autostart: bool,
    meter: Option<Meter>,
    meters: u64,
    level: Option<f32>,
    meter_frame: u64,
    meter_left: f32,
    meter_error: Option<String>,
    key_down: bool,
    /// The last dictation made into the settings window.
    tried: Option<(u64, String)>,
    /// Grows with every change of the overlay, so that an old timer cannot hide it.
    shown: u64,
}

impl Dictation {
    fn after(&self, delay: Duration, event: Event, cx: &mut AsyncApp) {
        let sender = self.sender.clone();
        let timer = cx.background_executor().timer(delay);
        cx.background_executor()
            .spawn(async move {
                timer.await;
                let _ = sender.unbounded_send(event);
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
        self.failing = true;
        self.show(View::error(message), cx);
        self.after(ERROR_SHOWN, Event::ErrorExpired(self.shown), cx);
    }

    fn cleaned(&self, status: Status) -> View {
        let cleanup = self.options.active.cleanup();
        View::text(
            &clean(self.text.confirmed(), &cleanup),
            clean(&self.text.all(), &cleanup),
            status,
        )
    }

    /// Brings the tray and the window up to date, and takes waiting choices
    /// into use once nothing is being dictated.
    fn sync(&mut self, cx: &mut AsyncApp) {
        let idle = self.machine.is_idle();
        if self.options.apply(idle) {
            self.machine.set_mode(self.options.active.mode);
        }
        if idle
            && !self.capturing
            && let Some(spec) = self.requested_hotkey.take()
        {
            let _ = self.hotkey.send(hotkey::Command::Set(spec));
        }
        let view = self.tray_view();
        if view != self.tray_view {
            self.tray_view = view.clone();
            if let Some(tray) = &self.tray {
                tray::update(tray, view);
            }
        }
        if let Some(window) = self.window.get() {
            let state = self.state();
            let shown = cx.update(|cx| {
                window
                    .update(cx, |settings, _, cx| settings.set(state, cx))
                    .is_ok()
            });
            if !shown {
                self.window.set(None);
            }
        }
    }

    fn tray_view(&self) -> tray::View {
        let activity = self.machine.activity();
        let wanted = &self.options.wanted;
        let broken = !self.hotkey_registered && self.hotkey_error.is_some()
            || self.file_error.is_some()
            || self.model_ok == Some(false);
        let status = match (activity, &self.hotkey_error) {
            (Activity::Recording, _) => "Идёт запись".into(),
            (Activity::Finishing, _) => "Распознаю".into(),
            (_, Some(error)) if !self.hotkey_registered => error.clone(),
            _ if self.file_error.is_some() => "Ошибка в файле настроек".into(),
            _ => match self.model_ok {
                None => "Загрузка модели".into(),
                Some(false) => "Модель не найдена".into(),
                Some(true) => format!(
                    "Готово: {} ({})",
                    wanted.hotkey,
                    match wanted.mode {
                        Mode::Hold => "удерживать",
                        Mode::Toggle => "нажать дважды",
                    }
                ),
            },
        };
        let icon = match activity {
            Activity::Recording => tray::Icon::Recording,
            _ if broken || self.failing => tray::Icon::Error,
            Activity::Finishing => tray::Icon::Busy,
            Activity::Idle if self.model_ok.is_none() => tray::Icon::Busy,
            Activity::Idle => tray::Icon::Ready,
        };
        tray::View {
            icon,
            status,
            activity,
            fillers: wanted.fillers,
            profanity: wanted.profanity,
        }
    }

    fn state(&self) -> settings::State {
        settings::State {
            config: self.options.wanted.clone(),
            devices: self.devices.clone(),
            autostart: self.autostart,
            busy: !self.machine.is_idle(),
            pending: self.options.pending() || self.requested_hotkey.is_some(),
            hotkey_error: self.hotkey_error.as_ref().map(|error| {
                if self.hotkey_registered {
                    format!("{error}. Осталась {}.", self.options.wanted.hotkey)
                } else {
                    error.clone()
                }
            }),
            file_error: self.file_error.clone(),
            save_error: self.save_error.clone(),
            level: self.level,
            meter_frame: self.meter_frame,
            meter_left: self.meter_left,
            meter_error: self.meter_error.clone(),
            key_down: self.key_down,
            tried: self.tried.clone(),
        }
    }

    fn read_file(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap_or_default()
    }

    /// Picks up edits made to the file by hand.
    fn reload(&mut self) {
        let text = self.read_file();
        if text == self.seen && self.file_error.is_none() {
            return;
        }
        match Config::load(&self.path) {
            Ok(mut loaded) => {
                self.file_error = None;
                self.save_error = None;
                if loaded.hotkey != self.options.wanted.hotkey {
                    if text != self.seen {
                        self.requested_hotkey = Some(loaded.hotkey.clone());
                    }
                    loaded.hotkey = self.options.wanted.hotkey.clone();
                }
                if text != self.seen {
                    self.options.wanted = loaded;
                }
            }
            Err(error) => self.file_error = Some(broken_file(&error)),
        }
        self.seen = text;
    }

    /// Writes what differs from `before`; the choice holds either way.
    fn save(&mut self, before: &Config) {
        // Nothing to write says nothing about the file: keep its error.
        if *before == self.options.wanted {
            return;
        }
        match config::persist(&self.path, before, &self.options.wanted) {
            Ok(()) => {
                self.save_error = None;
                self.file_error = None;
                self.seen = self.read_file();
            }
            Err(error) => {
                log::error!("cannot save {}: {error}", self.path.display());
                match Config::load(&self.path) {
                    Err(error) => self.file_error = Some(broken_file(&error)),
                    Ok(_) => {
                        self.save_error = Some(format!(
                            "Не удалось сохранить настройки ({error}). Они действуют до выхода."
                        ));
                    }
                }
            }
        }
    }

    fn change(&mut self, change: Change) {
        if matches!(change, Change::Device(_)) {
            self.stop_meter();
            self.meter_error = None;
        }
        let before = self.options.wanted.clone();
        change.apply(&mut self.options.wanted);
        self.save(&before);
    }

    fn registered(&mut self, spec: String, result: Result<(), String>, registered: bool) {
        self.hotkey_registered = registered;
        self.hotkey_error = result.err();
        if self.hotkey_error.is_none() {
            let before = self.options.wanted.clone();
            self.options.wanted.hotkey = spec.clone();
            self.options.active.hotkey = spec;
            self.save(&before);
        }
    }

    fn start_meter(&mut self, cx: &mut AsyncApp) {
        self.stop_meter();
        self.meter_error = None;
        if !self.machine.is_idle() {
            return;
        }
        self.meters += 1;
        let id = self.meters;
        let peak = Arc::new(AtomicU32::new(0));
        let heard = Arc::new(AtomicBool::new(false));
        let (level, flag) = (peak.clone(), heard.clone());
        let sender = self.sender.clone();
        // The samples are measured and dropped.
        let samples = move |samples: Vec<f32>| {
            flag.store(true, Ordering::SeqCst);
            // The bits of a non-negative float grow with its value.
            level.fetch_max(audio::level(&samples).to_bits(), Ordering::SeqCst);
        };
        let end = move |by_itself: bool| {
            if by_itself {
                let _ = sender.unbounded_send(Event::MeterLost(id));
            }
        };
        match Capture::start(&self.options.wanted.audio_device, samples, end) {
            Ok(capture) => {
                log::info!("microphone check started");
                self.meter = Some(Meter {
                    id,
                    capture,
                    started: Instant::now(),
                    peak,
                    heard,
                });
                self.level = Some(0.);
                self.meter_left = 1.;
                self.after(METER_FRAME, Event::MeterTick(id), cx);
            }
            Err(error) => {
                log::warn!("microphone check: {error}");
                self.meter_error = Some("Нет микрофона".into());
            }
        }
    }

    fn stop_meter(&mut self) {
        self.level = None;
        if let Some(mut meter) = self.meter.take() {
            meter.capture.stop();
            log::info!("microphone check stopped");
        }
    }

    fn tick_meter(&mut self, id: u64, cx: &mut AsyncApp) {
        let Some(meter) = self.meter.as_ref().filter(|m| m.id == id) else {
            return;
        };
        if meter.started.elapsed() >= METER_LIMIT {
            if !meter.heard.load(Ordering::SeqCst) {
                self.meter_error = Some("Микрофон не присылает звук".into());
            }
            self.stop_meter();
            return;
        }
        let level = f32::from_bits(meter.peak.swap(0, Ordering::SeqCst));
        self.level = Some(level);
        self.meter_frame += 1;
        self.meter_left = 1. - meter.started.elapsed().as_secs_f32() / METER_LIMIT.as_secs_f32();
        self.after(METER_FRAME, Event::MeterTick(id), cx);
    }

    fn refresh_devices(&mut self, cx: &mut AsyncApp) {
        let sender = self.sender.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = sender.unbounded_send(Event::Devices(devices::list()));
            })
            .detach();
    }

    fn open_window(&mut self, cx: &mut AsyncApp) {
        self.opening.set(true);
        let (slot, opening) = (self.window.clone(), self.opening.clone());
        let (state, sender) = (self.state(), self.sender.clone());
        let opened = sender.clone();
        cx.update(|cx| {
            settings::open(state, sender, cx, move |window| {
                opening.set(false);
                slot.set(window);
                log::info!("settings window opened");
                let _ = opened.unbounded_send(Event::SettingsOpened);
            });
        });
    }

    fn show_settings(&mut self, cx: &mut AsyncApp) {
        if self.opening.get() {
            return;
        }
        self.reload();
        self.autostart = autostart::enabled();
        self.refresh_devices(cx);
        if let Some(window) = self.window.get() {
            let asked = cx.update(|cx| {
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok()
            });
            if asked {
                self.after(RAISE, Event::RaiseCheck, cx);
                return;
            }
            self.window.set(None);
        }
        self.open_window(cx);
    }

    /// Focus stealing prevention can leave the window behind; a new one comes
    /// up in front.
    fn check_raise(&mut self, cx: &mut AsyncApp) {
        let Some(window) = self.window.get() else {
            return;
        };
        let behind = cx.update(|cx| {
            window
                .update(cx, |_, window, _| {
                    let behind = !window.is_window_active();
                    if behind {
                        window.remove_window();
                    }
                    behind
                })
                .unwrap_or(false)
        });
        if behind {
            log::info!("settings window reopened to bring it forward");
            self.window.set(None);
            self.open_window(cx);
        }
    }

    fn open_file(&mut self) {
        let opened = config::create_if_missing(&self.path)
            .and_then(|()| Command::new("xdg-open").arg(&self.path).spawn());
        match opened {
            // Waiting for it keeps no zombie behind.
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            }
            Err(error) => {
                self.save_error = Some(format!("Не удалось открыть файл настроек ({error})"));
            }
        }
    }

    fn input(&mut self, input: Input, cx: &mut AsyncApp) {
        if !matches!(input, Input::Heard(_)) {
            log::info!("input {}", describe(&input));
        }
        match input {
            Input::KeyDown { .. } if self.capturing => return,
            Input::KeyDown { .. } => self.key_down = true,
            Input::KeyUp { .. } => self.key_down = false,
            _ => {}
        }
        for effect in self.machine.handle(input) {
            self.effect(effect, cx);
        }
    }

    fn effect(&mut self, effect: Effect, cx: &mut AsyncApp) {
        match effect {
            Effect::Start(id) => {
                self.stop_meter();
                self.failing = false;
                self.text = Text::default();
                self.recognizer.start(id);
                self.show(View::default(), cx);
                self.start_capture(id, cx);
                let max = Duration::from_secs(self.options.active.max_seconds);
                self.after(max, Event::Input(Input::MaxReached(id)), cx);
            }
            Effect::DelayStop(id) => {
                let delay = Duration::from_millis(self.options.active.stop_delay_ms);
                self.after(delay, Event::Input(Input::StopDelayElapsed(id)), cx);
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
            // Into its own window there is nothing to paste: show it there.
            Effect::Paste { id, text } if self.settings_focused(cx) => {
                self.tried = Some((id, text));
                let _ = self
                    .sender
                    .unbounded_send(Event::Input(Input::Pasted { id, error: None }));
            }
            Effect::Paste { id, text } => {
                let view = View::text(&text, text.clone(), Status::Finishing);
                self.show(view, cx);
                let _ = self.paster.send((id, text, self.options.active.paste));
            }
            Effect::Hide => self.hide(cx),
            Effect::Error(message) => self.error(message, cx),
        }
    }

    fn settings_focused(&self, cx: &mut AsyncApp) -> bool {
        self.window.get().is_some_and(|window| {
            cx.update(|cx| {
                window
                    .update(cx, |_, window, _| window.is_window_active())
                    .unwrap_or(false)
            })
        })
    }

    fn start_capture(&mut self, id: u64, cx: &mut AsyncApp) {
        let started = Instant::now();
        let heard = Arc::new(AtomicBool::new(false));
        let flag = heard.clone();
        let recognizer = self.recognizer.clone();
        let level = self.overlay.level.clone();
        let samples = move |samples: Vec<f32>| {
            // The bits of a non-negative float grow with its value.
            level.fetch_max(audio::level(&samples).to_bits(), Ordering::Relaxed);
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
        match Capture::start(&self.options.active.audio_device, samples, end) {
            Ok(capture) => {
                self.capture = Some((id, capture, heard));
                self.after(SILENT_SOURCE, Event::SilenceCheck(id), cx);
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

    fn check_silence(&mut self, id: u64, cx: &mut AsyncApp) {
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
            Event::Input(input) => self.input(input, cx),
            Event::Recognizer(Output::Model(ok)) => self.model_ok = Some(ok),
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
                let text = clean(&text.all(), &self.options.active.cleanup());
                self.input(Input::Transcribed { id, text }, cx);
            }
            Event::Recognizer(Output::Failed { id, failure }) => {
                if failure == Failure::Model {
                    self.model_ok = Some(false);
                }
                self.input(Input::Failed { id, failure }, cx);
            }
            Event::Hotkey {
                spec,
                result,
                registered,
            } => {
                self.registered(spec, result, registered);
                if let Some(message) = self.hotkey_error.clone()
                    && self.window.get().is_none()
                {
                    self.error(message, cx);
                }
            }
            Event::Change(change) => self.change(change),
            Event::Autostart(on) => {
                if let Err(error) = autostart::set(on, &self.path) {
                    log::error!("autostart: {error}");
                    self.save_error = Some(format!("Не удалось изменить автозапуск ({error})"));
                }
                self.autostart = autostart::enabled();
            }
            Event::CaptureStarted => {
                if self.machine.is_idle() {
                    self.capturing = true;
                    // Its release will not be reported.
                    self.key_down = false;
                    if self.hotkey_registered {
                        self.hotkey_error = None;
                    }
                    let _ = self.hotkey.send(hotkey::Command::Suspend);
                }
            }
            Event::CaptureEnded(spec) => self.end_capture(spec),
            Event::Meter(true) => self.start_meter(cx),
            Event::Meter(false) => self.stop_meter(),
            Event::MeterTick(id) => self.tick_meter(id, cx),
            Event::MeterLost(id) => {
                if self.meter.as_ref().is_some_and(|m| m.id == id) {
                    self.stop_meter();
                    self.meter_error = Some("Нет микрофона".into());
                }
            }
            Event::RefreshDevices => self.refresh_devices(cx),
            Event::Devices(devices) => self.devices = Some(devices),
            Event::OpenFile => self.open_file(),
            Event::ShowSettings => self.show_settings(cx),
            Event::RaiseCheck => self.check_raise(cx),
            Event::SettingsOpened => {}
            Event::SettingsActivated => {
                self.reload();
                self.autostart = autostart::enabled();
                self.refresh_devices(cx);
            }
            Event::SettingsClosed => {
                self.stop_meter();
                self.meter_error = None;
                if self.capturing {
                    self.end_capture(None);
                }
            }
            Event::ErrorExpired(shown) => {
                if shown == self.shown {
                    self.failing = false;
                    self.hide(cx);
                }
            }
            Event::SilenceCheck(id) => self.check_silence(id, cx),
            Event::Quit => {}
        }
        self.sync(cx);
    }

    fn end_capture(&mut self, spec: Option<String>) {
        let was = std::mem::replace(&mut self.capturing, false);
        match spec {
            Some(spec) if self.machine.is_idle() => {
                let _ = self.hotkey.send(hotkey::Command::Set(spec));
            }
            spec => {
                // Sent once the dictation is over.
                self.requested_hotkey = spec;
                if was {
                    let _ = self.hotkey.send(hotkey::Command::Resume);
                }
            }
        }
    }
}

/// Short enough for the settings window; the log has the whole error.
fn broken_file(error: &str) -> String {
    log::warn!("config file: {error}");
    let line = error
        .split_once("at line ")
        .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next());
    let at = match line {
        Some(line) => format!(", строка {line}"),
        None => String::new(),
    };
    format!("Ошибка в файле настроек{at}. Пока она не исправлена, изменения не сохраняются.")
}

/// How long the invisible first window lives.
const WARM_UP: Duration = Duration::from_millis(500);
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

/// What a second start asks of the running copy.
pub enum Launch {
    /// Plain `kwispr-live`: the window is opened only in a running copy.
    Plain,
    /// The menu entry: show the window either way.
    Settings,
    /// Autostart: never a window.
    Background,
}

pub fn run(
    config: Config,
    path: PathBuf,
    launch: Launch,
    file_error: Option<String>,
) -> Result<(), String> {
    let (sender, mut events) = futures::channel::mpsc::unbounded();
    let Some(server) = control::serve(sender.clone())? else {
        return match launch {
            Launch::Background => Ok(()),
            _ => control::send("settings"),
        };
    };
    if matches!(launch, Launch::Settings) {
        let _ = sender.unbounded_send(Event::ShowSettings);
    }
    if let Some(error) = &file_error {
        log::error!("{error}; running with the defaults");
    }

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

    let (paster, jobs) = mpsc::channel::<(u64, String, PasteMethod)>();
    let results = sender.clone();
    std::thread::Builder::new()
        .name("paste".into())
        .spawn(move || {
            let mut paster = Paster::new();
            for (id, text, method) in jobs {
                let started = Instant::now();
                let error = paster.paste(&text, method).err();
                log::info!("paste step took {} ms", started.elapsed().as_millis());
                let _ = results.unbounded_send(Event::Input(Input::Pasted { id, error }));
            }
        })
        .map_err(|e| e.to_string())?;

    let origin = Instant::now();
    let hotkey = hotkey::spawn(config.hotkey.clone(), origin, sender.clone());
    let tray_view = tray::View {
        icon: tray::Icon::Busy,
        status: "Загрузка модели".into(),
        activity: Activity::Idle,
        fillers: config.fillers,
        profanity: config.profanity,
    };
    let tray = tray::spawn(sender.clone(), tray_view.clone());
    let file_error = file_error.as_deref().map(broken_file);

    gpui_platform::application()
        // The overlay window is destroyed on hide; the app lives on.
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            theme::load_fonts(cx);
            let mut dictation = Dictation {
                machine: Machine::new(config.mode),
                options: Options::new(config),
                seen: std::fs::read_to_string(&path).unwrap_or_default(),
                file_error,
                save_error: None,
                path,
                sender,
                recognizer,
                overlay: Default::default(),
                tray,
                paster,
                capture: None,
                text: Text::default(),
                view: View::default(),
                hotkey,
                hotkey_error: None,
                hotkey_registered: false,
                requested_hotkey: None,
                capturing: false,
                model_ok: None,
                failing: false,
                tray_view,
                window: Default::default(),
                opening: Default::default(),
                devices: None,
                autostart: false,
                meter: None,
                meters: 0,
                level: None,
                meter_frame: 0,
                meter_left: 0.,
                meter_error: None,
                key_down: false,
                tried: None,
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
                dictation.stop_meter();
                hotkey::unregister();
                drop(server);
                log::info!("quit");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    Ok(())
}
