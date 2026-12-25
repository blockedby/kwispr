//! Runs the state machine on the GPUI loop and carries out its effects.

use std::{
    cell::Cell,
    path::PathBuf,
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

use speech_core::device::{self, Choice};

use crate::{
    audio::{self, Capture},
    autostart, compute,
    config::{self, Config, Mode, PasteMethod},
    control,
    devices::{self, Device},
    files::{self, media::Tools, text},
    history::{self, History},
    hotkey, http, lan,
    models::{
        self, Library, Report,
        catalog::{Catalog, DEFAULT, DIARIZER, Kind, REFINER, VOICES},
        download,
    },
    options::{Change, Options},
    overlay::{self, Status, View},
    paste::{Job, Paster},
    quiet::Quiet,
    recognizer::{Output, Recognizer, Text, loader},
    refine::{self, Refiner},
    service::Service,
    settings::{self, FileAction, Settings},
    state::{Activity, Effect, Input, Machine},
    theme, tray,
    update::{self, Checked, Plan, Step},
    words::Vocabulary,
};

pub enum Event {
    /// The API's answer for dictation so-and-so.
    Remote(u64, Result<String, crate::remote::Error>),
    /// The settings of the API were edited.
    SetRemote(crate::remote::Remote),
    CheckRemote,
    /// Whether a local model stands in for the API.
    Fallback(bool),
    RemoteChecked(crate::remote::Remote, Result<(), String>),
    /// Take over the API settings of Kwispr.
    ImportKwispr,
    /// Send the recording that has no text once more.
    Retry,
    Input(Input),
    Recognizer(Output),
    Refiner(refine::Output),
    /// What GGUF models can run on; `None` if the engine cannot tell.
    Compute(Option<Vec<device::Info>>),
    RefreshCompute,
    /// Dictation so-and-so has waited long enough for its second pass.
    RefineLimit(u64),
    /// Registration result of a key; `registered` tells whether any key works.
    Hotkey {
        spec: String,
        result: Result<(), String>,
        registered: bool,
    },
    /// A choice made in the tray or the settings window.
    Change(Change),
    Autostart(bool),
    /// The key for the network is to be replaced.
    NewApiKey,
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
    Library(Report),
    Model(ModelAction),
    /// Throw away a config file that cannot be read.
    ResetSettings,
    ShowSettings,
    /// The window on its update page.
    ShowUpdate,
    /// Time for the daily look for a newer version.
    UpdateTick,
    /// Look now; `true` when the user asked.
    CheckUpdate(bool),
    UpdateChecked(Checked),
    /// Time to see again whether an update can go on by itself.
    AutoUpdate,
    /// The user agreed to the offered version.
    InstallUpdate,
    UpdateStep(Step),
    /// Start the installed program in place of this one, `true` with its window.
    Restart(bool),
    /// The last recognized text to the clipboard.
    CopyLast,
    CopyFailed(String),
    /// One text leaves the history, or all of them.
    Forget(Option<u64>),
    /// The window, on the page of files.
    ShowFiles,
    File(FileAction),
    /// The queue of files moved on.
    FilesChanged,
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

mod remote;

/// What the models page and the tray ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelAction {
    Choose(String),
    Download(String),
    Pause(String),
    Cancel(String),
    Delete(String),
}

/// A message about models; `bad` colours it as an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub bad: bool,
}

/// How long an error stays on screen.
const ERROR_SHOWN: Duration = Duration::from_secs(4);
/// A source that has sent nothing by now is not a working microphone.
const SILENT_SOURCE: Duration = Duration::from_secs(3);
/// The microphone check turns itself off.
const METER_LIMIT: Duration = Duration::from_secs(5);
const METER_FRAME: Duration = Duration::from_millis(50);
/// The app restarts by itself only after nobody has used it for this long.
const UNUSED: Duration = Duration::from_secs(3 * 60);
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
    /// Built from the active settings.
    vocabulary: Vocabulary,
    path: PathBuf,
    /// The text of the config file as last read or written.
    seen: String,
    file_error: Option<String>,
    save_error: Option<String>,
    machine: Machine,
    sender: Sender,
    recognizer: Recognizer,
    refiner: Refiner,
    remote: remote::State,
    /// Recognition for other programs, and the switch that opens it.
    service: Service,
    access: http::Access,
    files: files::Queue,
    show_files: u64,
    /// The second model that was last asked to be in memory.
    refine_spec: Option<models::Spec>,
    refine_state: refine::State,
    /// `None` until the engine has answered, `Some(None)` if it could not.
    compute: Option<Option<Vec<device::Info>>>,
    /// The device choice the models were last asked to load with.
    placed: String,
    /// Where the GGUF model in use runs.
    runs_on: Option<device::Info>,
    /// Why the live model is not on the chosen card.
    note: Option<String>,
    /// The live recognizer's text of the dictation in its second pass, and when it began.
    second: Option<(u64, String, Instant)>,
    overlay: overlay::Controller,
    tray: Option<ksni::blocking::Handle<tray::Tray>>,
    paster: mpsc::Sender<Job>,
    history: History,
    /// When something last happened to a dictation.
    dictated: Instant,
    capture: Option<(u64, Capture, Arc<AtomicBool>)>,
    quiet: Quiet,
    text: Text,
    view: View,
    hotkey: mpsc::Sender<hotkey::Command>,
    hotkey_error: Option<String>,
    hotkey_registered: bool,
    /// A key chosen while a dictation was running.
    requested_hotkey: Option<String>,
    capturing: bool,
    model_ok: Option<bool>,
    library: Library,
    /// The model that recognizes now.
    model: Option<String>,
    /// A model being loaded.
    loading: Option<String>,
    /// The model the user picked, to be remembered once it works.
    picked: Option<String>,
    /// It gives text while recording.
    live: bool,
    notice: Option<Notice>,
    /// Grows to make the window show the models page.
    show_models: u64,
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
    /// The installation to update; `None` for a copy no updater covers.
    install: Option<update::Install>,
    update: update::Status,
    /// An `AutoUpdate` is on its way.
    waiting: bool,
    /// Requests for the update page, and whether the latest window wish was one.
    updates_asked: u64,
    update_wanted: bool,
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

    fn show(&mut self, mut view: View, cx: &mut AsyncApp) {
        view.compact = !self.live;
        view.api = self.options.active.remote.enabled;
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
        View::text(
            &self.vocabulary.apply(&self.text.confirmed()),
            self.vocabulary.apply(&self.text.all()),
            status,
        )
    }

    /// Brings the tray and the window up to date, and takes waiting choices
    /// into use once nothing is being dictated.
    fn sync(&mut self, cx: &mut AsyncApp) {
        let idle = self.machine.is_idle();
        if self.options.apply(idle) {
            self.machine.set_mode(self.options.active.mode);
            if !self.vocabulary.built_from(&self.options.active) {
                self.vocabulary = Vocabulary::new(&self.options.active);
            }
        }
        self.follow_remote();
        self.place();
        self.keep_refiner();
        self.share();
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

    /// Keeps the service for other programs in step: it waits while something is being
    /// dictated or a model of the app is loading.
    fn share(&mut self) {
        // The network is never opened without a key.
        let wanted = &self.options.wanted;
        if wanted.api && wanted.api_lan && wanted.api_key.is_empty() {
            self.new_api_key();
        }
        let busy = !self.machine.is_idle() || self.loading.is_some();
        self.service.follow(&self.options.active, busy);
        let wanted = &self.options.wanted;
        let socket = http::socket_path();
        self.access.keep(
            http::Wanted {
                url: wanted.api,
                port: wanted.api_port,
                key: wanted.api_lan.then_some(wanted.api_key.as_str()),
                mcp: wanted.mcp,
                socket: socket.as_deref(),
            },
            &self.service,
        );
    }

    fn new_api_key(&mut self) {
        match lan::new_key() {
            Ok(key) => self.change(Change::ApiKey(key)),
            Err(error) => {
                log::error!("cannot make a key: {error}");
                self.save_error = Some(format!("Не удалось создать ключ ({error})"));
            }
        }
    }

    /// Moves the model to the newly chosen device. The second pass follows by itself:
    /// its description holds the choice too.
    fn place(&mut self) {
        if self.placed == self.options.active.compute {
            return;
        }
        self.placed.clone_from(&self.options.active.compute);
        // The model on its way, else the remembered one, which may have failed to load.
        let api = (self.remote.on).map(|_| remote::local_id(&self.library, &self.options.active));
        let remembered = api
            .as_ref()
            .or(Some(&self.options.active.model).filter(|id| self.library.installed(id)));
        let Some(id) = self
            .loading
            .as_ref()
            .or(remembered)
            .or(self.model.as_ref())
            .cloned()
        else {
            return;
        };
        // GigaAM-v4 too: an NVIDIA card takes it off the processor.
        self.notice = None;
        self.loading = Some(id.clone());
        self.load(&id);
    }

    /// Whether the chosen device has a say in where `id` runs.
    fn is_gguf(&self, id: &str) -> bool {
        self.library
            .catalog
            .get(id)
            .is_some_and(|m| m.kind == Kind::Gguf)
    }

    fn refresh_compute(&mut self) {
        let engine = self.options.active.engine();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let _ = sender.unbounded_send(Event::Compute(engine.devices()));
        });
    }

    /// The second model belongs in memory while its switch is on and the live GigaAM-v4
    /// is the model in use.
    fn keep_refiner(&mut self) {
        let wanted = (self.options.active.refine
            && !self.options.active.remote.enabled
            && self.model.as_deref() == Some(DEFAULT)
            && self.library.installed(REFINER))
        .then(|| self.library.catalog.get(REFINER))
        .flatten()
        .map(|model| models::spec(&self.options.active, &self.library.store, model));
        if wanted != self.refine_spec {
            self.refine_state = if wanted.is_some() {
                refine::State::Loading
            } else {
                refine::State::Off
            };
            self.refine_spec.clone_from(&wanted);
            self.refiner.keep(wanted);
        }
    }

    /// The live text is complete: paste it, or first ask for a better one.
    fn finished(&mut self, id: u64, raw: String, audio: Vec<f32>, cx: &mut AsyncApp) {
        if self.options.active.remote.enabled && self.machine.finalizing(id) {
            self.ask_api(id, &raw, audio, cx);
            return;
        }
        let text = self.vocabulary.apply(&raw);
        if self.refine_spec.is_none() || text.trim().is_empty() || !self.machine.finalizing(id) {
            self.input(Input::Transcribed { id, text }, cx);
            return;
        }
        let refine::State::Ready(device) = &self.refine_state else {
            log::info!("second pass skipped: {:?}", self.refine_state);
            if matches!(self.refine_state, refine::State::Failed(_)) {
                self.refine_state = refine::State::Loading;
                self.refiner.keep(self.refine_spec.clone());
            }
            self.input(Input::Transcribed { id, text }, cx);
            return;
        };
        let class = device.as_ref().map(|d| d.class);
        let limit = refine::time_limit(audio.len(), class);
        self.second = Some((id, raw, Instant::now()));
        self.refiner.refine(id, audio);
        self.after(limit, Event::RefineLimit(id), cx);
        self.input(Input::Draft { id, text }, cx);
    }

    fn refiner_output(&mut self, output: refine::Output, cx: &mut AsyncApp) {
        match output {
            // A report about a model that is no longer wanted says nothing.
            refine::Output::State(state) => {
                if self.refine_spec.is_some() || state == refine::State::Off {
                    self.refine_state = state;
                }
            }
            refine::Output::Refined { id, text } => {
                let Some((_, raw, started)) = self
                    .second
                    .take_if(|(second, ..)| *second == id && self.machine.refining(id))
                else {
                    log::info!("second pass of {id} came too late");
                    return;
                };
                let text = match refine::judge(&raw, text) {
                    Ok(full) => {
                        log::info!("second pass took {} ms", started.elapsed().as_millis());
                        Some(self.vocabulary.apply(&full)).filter(|t| !t.trim().is_empty())
                    }
                    Err(reason) => {
                        log::info!("kept the live text: {reason}");
                        None
                    }
                };
                self.input(Input::Refined { id, text }, cx);
            }
        }
    }

    fn tray_view(&self) -> tray::View {
        let activity = self.machine.activity();
        let wanted = &self.options.wanted;
        let broken = !self.hotkey_registered && self.hotkey_error.is_some()
            || self.file_error.is_some()
            || self.model_ok == Some(false);
        let files = settings::files_summary(&self.files.items());
        let status = match (activity, &self.hotkey_error) {
            (Activity::Recording, _) => "Идёт запись".into(),
            (Activity::Finishing, _)
                if self
                    .second
                    .as_ref()
                    .is_some_and(|(id, ..)| self.machine.refining(*id)) =>
            {
                "Уточняю".into()
            }
            (Activity::Finishing, _) => "Распознаю".into(),
            (_, Some(error)) if !self.hotkey_registered => error.clone(),
            _ if self.file_error.is_some() => "Настройки повреждены".into(),
            _ if files.is_some() => files.clone().unwrap_or_default(),
            _ => match self.model_ok {
                None => "Загрузка модели".into(),
                Some(false) => "Модель не готова".into(),
                Some(true) => format!(
                    "Готово: {} ({})",
                    wanted.hotkey,
                    match wanted.mode {
                        Mode::Hold => "удерживать",
                        Mode::Toggle => "по нажатию",
                    }
                ),
            },
        };
        let icon = match activity {
            Activity::Recording => tray::Icon::Recording,
            _ if broken || self.failing => tray::Icon::Error,
            Activity::Finishing => tray::Icon::Busy,
            Activity::Idle if self.model_ok.is_none() || files.is_some() => tray::Icon::Busy,
            Activity::Idle => tray::Icon::Ready,
        };
        tray::View {
            icon,
            status,
            activity,
            fillers: wanted.fillers,
            profanity: wanted.profanity,
            update: self.update.menu_label(),
            models: self
                .library
                .catalog
                .models
                .iter()
                .filter(|m| self.library.installed(&m.id))
                .map(|m| (m.id.clone(), m.name.clone()))
                // Offered once it has been set up.
                .chain(
                    (wanted.remote.enabled || wanted.remote != Default::default())
                        .then(|| (crate::remote::ID.to_owned(), "Через API".to_owned())),
                )
                .collect(),
            model: if wanted.remote.enabled {
                Some(crate::remote::ID.into())
            } else {
                self.loading.clone().or_else(|| self.model.clone())
            },
            retry: wanted.remote.enabled && self.remote.requests.can_retry(),
            last: self.history.last().is_some(),
        }
    }

    fn state(&self) -> settings::State {
        settings::State {
            config: self.options.wanted.clone(),
            files: self.files.items(),
            history: self.history.entries(),
            history_failed: self.history.failed(),
            show_files: self.show_files,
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
            models: self.library.rows(),
            diarizer: self.library.diarizer(),
            voice_model: self.library.voice_model(),
            voices: self.files.voices(),
            model: self.model.clone(),
            loading: self.loading.clone(),
            notice: self.notice.clone(),
            show_models: self.show_models,
            refine: self.refine_state.clone(),
            compute: self.compute.clone(),
            api_error: self.access.error(),
            mcp_error: self.access.mcp_error(),
            port_refused: self.access.refused(),
            port_instead: self.access.free_instead(),
            answers: self.service.answers(),
            files_default: self.service.local(),
            lan_addresses: if self.options.wanted.api_lan {
                lan::addresses()
            } else {
                Vec::new()
            },
            runs_on: self.runs_on.clone(),
            note: self.note.clone(),
            update: self.update.clone(),
            update_asked: self.update_wanted.then_some(self.updates_asked),
            kwispr: self.remote.kwispr,
            imports: self.remote.imports,
            check: self.remote.check.clone(),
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
                    let model =
                        (loaded.model != self.options.wanted.model).then(|| loaded.model.clone());
                    loaded.model = self.options.wanted.model.clone();
                    self.options.wanted = loaded;
                    if let Some(model) = model {
                        self.choose(&model);
                    }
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
        match change {
            // A port is remembered only once it can be had.
            Change::ApiPort(port) => {
                let wanted = &self.options.wanted;
                let key = wanted.api_lan.then_some(wanted.api_key.as_str());
                if !self
                    .access
                    .change_port(wanted.api, port, key, &self.service)
                {
                    return;
                }
            }
            Change::Api(_) | Change::ApiLan(_) => self.access.forget_refusal(),
            // An outcome of «Проверить» says nothing about other settings.
            Change::Remote(_) => self.remote.check = None,
            _ => {}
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
        self.library.refresh();
        self.access.retry();
        self.history.tidy(history::now());
        self.update.forbidden = !update::checks_enabled();
        if self.update.forbidden {
            self.update.offer = None;
        }
        self.autostart = autostart::enabled();
        self.look_for_kwispr();
        self.refresh_devices(cx);
        self.refresh_compute();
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

    /// The device the models were last asked to load on, in words; `None` for the automatic
    /// choice.
    fn target(&self) -> Option<String> {
        let choice = Choice::parse(&self.placed);
        match &choice {
            Choice::Auto => None,
            Choice::Processor => Some("Процессор".into()),
            // The list, which numbers identical cards, may not have been read yet.
            Choice::Card { name, .. } => {
                let devices = self.compute.iter().flatten().flatten().cloned();
                let devices: Vec<_> = devices.collect();
                Some(match choice.find(&devices) {
                    Some(index) => compute::label(&devices[index], &devices),
                    None => compute::saved_label(name),
                })
            }
        }
    }

    fn name_of(&self, id: &str) -> String {
        if id == crate::remote::ID {
            return "Через API".into();
        }
        self.library
            .catalog
            .get(id)
            .map_or_else(|| id.to_owned(), |m| m.name.clone())
    }

    /// Loads an installed model; the present one works on until it is ready.
    fn load(&mut self, id: &str) {
        let Some(spec) = remote::spec_of(&self.options.active, &self.library, id) else {
            return;
        };
        // Dictation's model gets the memory first.
        self.service.release();
        self.recognizer.switch(spec);
    }

    fn choose(&mut self, id: &str) {
        if id == crate::remote::ID {
            self.use_api();
            return;
        }
        if !(self.library.installed(id) || self.library.checking(id)) {
            return;
        }
        self.leave_api();
        self.notice = None;
        self.picked = Some(id.to_owned());
        self.loading = Some(id.to_owned());
        self.load(id);
    }

    fn model_action(&mut self, action: ModelAction) {
        match action {
            ModelAction::Choose(id) => self.choose(&id),
            ModelAction::Download(id) => {
                self.notice = None;
                self.library.download(&id);
            }
            ModelAction::Pause(id) => self.library.pause(&id),
            ModelAction::Cancel(id) => self.library.cancel(&id),
            ModelAction::Delete(id) if id == REFINER && self.options.wanted.refine => {
                self.notice = Some(Notice {
                    text: "Эта модель уточняет текст. Сначала выключите уточнение.".into(),
                    bad: true,
                });
            }
            ModelAction::Delete(id) => {
                let used = [&self.model, &self.loading]
                    .into_iter()
                    .any(|m| m.as_deref() == Some(&id));
                if used {
                    self.notice = Some(Notice {
                        text: "Эта модель включена. Сначала выберите другую.".into(),
                        bad: true,
                    });
                } else if let Err(error) = self.library.delete(&id) {
                    log::error!("{error}");
                    self.notice = Some(Notice {
                        text: error,
                        bad: true,
                    });
                } else {
                    log::info!("model {id} deleted");
                }
            }
        }
    }

    fn report(&mut self, report: Report) {
        let finished = match &report {
            // A helper recognizes nothing and is never taken as the model.
            Report::Progress(id, download::Progress::Done) if id != DIARIZER && id != VOICES => {
                Some(id.clone())
            }
            _ => None,
        };
        if let Report::Progress(id, download::Progress::Failed(message)) = &report {
            log::warn!("download of {id}: {message}");
        }
        self.library.apply(report);
        // With nothing to recognize with, the first model that arrives is taken.
        if let Some(id) = finished {
            log::info!("model {id} downloaded");
            let silent = self.model.as_deref() == Some(crate::remote::ID);
            if self.remote.on.is_some() && silent && self.loading.is_none() {
                // Now there is a local model to fall back on.
                self.loading = Some(id.clone());
                self.load(&id);
            } else if self.remote.on.is_none() && self.model.is_none() && self.loading.is_none() {
                self.choose(&id);
            }
        }
    }

    fn recognizer_output(&mut self, output: Output, cx: &mut AsyncApp) {
        match output {
            Output::Loading(id) => {
                self.loading = Some(id);
                if self.model.is_none() {
                    self.model_ok = None;
                }
            }
            Output::Ready {
                id,
                live,
                device,
                note,
            } => {
                log::info!("active model {id}");
                self.runs_on = device;
                self.note = note;
                self.loading = None;
                self.model_ok = Some(true);
                self.live = live;
                self.machine.set_live(live);
                // A report about an earlier model leaves a newer choice waiting.
                if self.picked.as_deref() == Some(&id) {
                    self.picked = None;
                    self.change(Change::Model(id.clone()));
                }
                self.model = Some(id);
            }
            Output::Unloaded { id } => {
                // Moved between devices, the model made room for itself.
                let moved = self.model.as_deref() == Some(&id);
                self.model = None;
                self.runs_on = None;
                self.model_ok = None;
                self.notice = (!moved).then(|| Notice {
                    text: format!(
                        "Обе модели не помещаются в память: прежняя выгружена, загружается {}.",
                        self.name_of(&id)
                    ),
                    bad: false,
                });
            }
            // The model is still where it was: only the move failed.
            Output::LoadFailed {
                id,
                message,
                active: Some(active),
                device,
            } if active == id => {
                self.runs_on = device;
                self.loading = None;
                self.picked = None;
                self.model_ok = Some(true);
                let text = match self.target() {
                    Some(target) => format!("{target}: {message}."),
                    None => format!("{}: {message}.", self.name_of(&id)),
                };
                log::warn!("{text}");
                self.model = Some(active);
                self.notice = Some(Notice {
                    text: text.clone(),
                    bad: true,
                });
                if self.window.get().is_none() {
                    self.error(text, cx);
                }
            }
            Output::LoadFailed {
                id,
                message,
                active,
                device,
            } => {
                self.runs_on = device;
                self.loading = None;
                self.picked = None;
                self.model_ok = Some(active.is_some());
                // With nothing working, GigaAM-v4 steps in; the choice stays remembered.
                let fallback = active.is_none() && id != DEFAULT && self.library.installed(DEFAULT);
                let rest = match &active {
                    Some(old) => format!("Работает {}.", self.name_of(old)),
                    None if fallback => format!("Включается {}.", self.name_of(DEFAULT)),
                    None => "Выберите другую модель.".into(),
                };
                // A chosen device is named: it may be what failed.
                let name = match self.target() {
                    Some(target) if self.is_gguf(&id) => {
                        format!("{} ({target})", self.name_of(&id))
                    }
                    _ => self.name_of(&id),
                };
                let text = format!("{name}: {message}. {rest}");
                log::warn!("{text}");
                self.model = active;
                self.notice = Some(Notice { text, bad: true });
                if self.window.get().is_none() {
                    self.error(format!("{}: {message}", self.name_of(&id)), cx);
                }
                if fallback {
                    self.loading = Some(DEFAULT.into());
                    self.load(DEFAULT);
                } else if self.remote.on.is_some() && self.model.is_none() {
                    // The API works without a local model.
                    self.loading = Some(crate::remote::ID.into());
                    self.load(crate::remote::ID);
                }
            }
            Output::Text { id, text } => {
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
            Output::Done { id, text, audio } => self.finished(id, text.all(), audio, cx),
            Output::Failed { id, failure } => {
                self.input(Input::Failed { id, failure }, cx);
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
        self.dictated = Instant::now();
        // Before the paste, which may fail.
        if let Effect::Paste { text, .. } = &effect {
            self.keep(text, None);
        }
        match effect {
            Effect::Start(id) => {
                self.stop_meter();
                self.failing = false;
                self.remote.aside = None;
                self.text = Text::default();
                self.recognizer.start(id);
                self.show(View::default(), cx);
                self.quiet.lower(self.options.active.quiet_percent);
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
                self.drop_request(id);
                self.recognizer.cancel(id);
                self.stop_capture();
            }
            Effect::Refine { text, .. } => {
                let view = View::text(&text, text.clone(), Status::Refining);
                self.show(view, cx);
            }
            // Into its own window there is nothing to paste: show it there.
            Effect::Paste { id, text } if self.settings_focused(cx) => {
                self.tried = Some((id, text));
                let _ = self
                    .sender
                    .unbounded_send(Event::Input(Input::Pasted { id, error: None }));
            }
            Effect::Paste { id, text } => {
                // A panel without text stays as it is until the paste is done.
                if self.live {
                    let view = View::text(&text, text.clone(), Status::Finishing);
                    self.show(view, cx);
                }
                let method = self.options.active.paste;
                let _ = self.paster.send(Job::Paste(id, text, method));
            }
            Effect::Hide => match self.remote.aside.take() {
                Some(aside) => self.error(aside, cx),
                None => self.hide(cx),
            },
            Effect::Error(message) => self.error(message, cx),
        }
    }

    fn keep(&mut self, text: &str, file: Option<String>) {
        let keep = self.options.wanted.history;
        self.history.add(text, file, history::now(), keep);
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
        self.quiet.raise();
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

    /// Asks the updater in the background, unless the user turned checks off and does not
    /// ask for this one.
    fn check_update(&mut self, asked: bool) {
        self.update.forbidden = !update::checks_enabled();
        if self.update.forbidden && !asked {
            self.update.offer = None;
            return;
        }
        let running = self.update.look == update::Look::Running;
        let Some(install) = self.install.clone().filter(|_| !running) else {
            return;
        };
        self.update.look = update::Look::Running;
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let _ = sender.unbounded_send(Event::UpdateChecked(update::check(&install)));
        });
    }

    fn update_checked(&mut self, checked: Checked) {
        match &checked {
            Checked::Failed(why) => log::info!("update check failed: {why}"),
            checked => log::info!("update check: {checked:?}"),
        }
        self.update.checked(checked, crate::VERSION);
    }

    /// Nobody would notice a restart: nothing is dictated, transcribed or downloaded, no
    /// window is open and no other program has asked for anything lately.
    fn unused(&self) -> bool {
        self.machine.is_idle()
            && self.dictated.elapsed() >= UNUSED
            && self.window.get().is_none()
            && !self.opening.get()
            && self.loading.is_none()
            && !self.files.items().iter().any(|file| file.active())
            && !self.library.busy()
            && self.service.unused_for(UNUSED)
    }

    /// Carries an update on without the user, as far as that goes.
    fn auto_update(&mut self, cx: &mut AsyncApp) {
        if !self.options.wanted.auto_update || self.update.forbidden {
            return;
        }
        let Some(install) = self.install.clone() else {
            return;
        };
        let mut memory = update::Memory::load();
        let again = match self.update.plan(&memory) {
            Plan::Nothing => return,
            Plan::Remind(version) => {
                memory.reminded.clone_from(&version);
                memory.save();
                let sender = self.sender.clone();
                std::thread::spawn(move || {
                    if update::remind(&version) {
                        let _ = sender.unbounded_send(Event::InstallUpdate);
                    }
                });
                return;
            }
            Plan::Install if update::running_elsewhere(&update::cache_dir()) => {
                // What it installs is news by then.
                self.after(update::OTHER_WAIT, Event::CheckUpdate(false), cx);
                return;
            }
            Plan::Install if self.machine.is_idle() => {
                self.install_update(true);
                return;
            }
            Plan::Restart(version) if self.unused() => {
                if update::arrived(&install, &version) {
                    let _ = self.sender.unbounded_send(Event::Restart(false));
                } else {
                    log::info!("{version} came without a new kwispr-live: no restart");
                }
                return;
            }
            Plan::Install | Plan::Restart(_) => update::BUSY_WAIT,
        };
        if !std::mem::replace(&mut self.waiting, true) {
            self.after(again, Event::AutoUpdate, cx);
        }
    }

    fn install_update(&mut self, by_itself: bool) {
        // The password dialog would take the text of a dictation.
        if !self.machine.is_idle() {
            return;
        }
        let Some(install) = self.install.clone() else {
            return;
        };
        let cache = update::cache_dir();
        if update::running_elsewhere(&cache) {
            if !matches!(self.update.stage, update::Stage::Running { .. }) {
                self.update.busy_elsewhere();
            }
            return;
        }
        let Some(offer) = self.update.start() else {
            return;
        };
        log::info!("updating to {}", offer.version);
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            update::run(
                &install,
                &offer,
                &cache,
                update::systemd_run().as_deref(),
                by_itself,
                |step| {
                    let _ = sender.unbounded_send(Event::UpdateStep(step));
                },
            );
        });
    }

    fn update_step(&mut self, step: Step) {
        let failed = matches!(step, Step::Done(Err(_)));
        if let Step::Done(result) = &step {
            log::info!("update finished: {result:?}");
            if let (Err(message), update::Stage::Running { version, .. }) =
                (result, &self.update.stage)
                && !update::passing(message)
            {
                let mut memory = update::Memory::load();
                memory.failed.clone_from(version);
                memory.save();
            }
        }
        self.update.step(step);
        // The offer may be stale: another program may have updated the package.
        if failed {
            self.check_update(false);
        }
    }

    /// Whether the app may give way to a new copy of itself.
    fn restart(&mut self, window: bool) -> bool {
        // The queue of files does not outlive the process.
        if !self.machine.is_idle() || self.files.items().iter().any(|file| file.active()) {
            return false;
        }
        let mut arguments: Vec<std::ffi::OsString> = Vec::new();
        if self.path != Config::default_path() {
            arguments.extend(["--config".into(), self.path.clone().into()]);
        }
        arguments.push(if window { "--settings" } else { "--background" }.into());
        let Some(install) = &self.install else {
            return false;
        };
        match update::restart(install, &arguments, update::systemd_run().as_deref()) {
            Ok(()) => true,
            Err(error) => {
                log::error!("restart: {error}");
                self.update.fail(
                    "Не получилось перезапустить. Выйдите из программы и запустите снова.",
                    vec![error],
                );
                false
            }
        }
    }

    fn event(&mut self, event: Event, cx: &mut AsyncApp) {
        match event {
            Event::Input(input) => self.input(input, cx),
            Event::Recognizer(output) => self.recognizer_output(output, cx),
            Event::Refiner(output) => self.refiner_output(output, cx),
            Event::Compute(devices) => {
                for device in devices.iter().flatten() {
                    log::info!("compute device: {}", device.encode());
                }
                self.compute = Some(devices);
            }
            Event::RefineLimit(id) => {
                if self.machine.refining(id) {
                    log::info!("kept the live text: the second pass took too long");
                    self.second = None;
                    self.input(Input::Refined { id, text: None }, cx);
                }
            }
            Event::Library(report) => self.report(report),
            Event::Model(action) => self.model_action(action),
            Event::ResetSettings => self.reset_settings(),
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
            Event::Change(change) => {
                let follow = change == Change::AutoUpdate(true);
                self.change(change);
                if follow {
                    self.update.resting = false;
                    self.check_update(false);
                }
            }
            Event::CopyLast => {
                if let Some(text) = self.history.last() {
                    let _ = self.paster.send(Job::Copy(text.to_owned()));
                }
            }
            Event::CopyFailed(message) => self.error(message, cx),
            Event::Forget(Some(id)) => self.history.forget(id),
            Event::Forget(None) => self.history.clear(),
            Event::Remote(id, result) => self.answered(id, result, cx),
            Event::SetRemote(settings) => self.set_remote(settings),
            Event::CheckRemote => self.check_remote(),
            Event::Fallback(on) => {
                let mut settings = self.options.wanted.remote.clone();
                settings.fallback = on;
                self.set_remote(settings);
            }
            Event::RemoteChecked(settings, outcome) => self.checked(&settings, outcome),
            Event::ImportKwispr => self.import_kwispr(),
            Event::Retry => self.retry(cx),
            Event::Autostart(on) => {
                if let Err(error) = autostart::set(on, &self.path) {
                    log::error!("autostart: {error}");
                    self.save_error = Some(format!("Не удалось изменить автозапуск ({error})"));
                }
                self.autostart = autostart::enabled();
            }
            Event::NewApiKey => self.new_api_key(),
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
            Event::RefreshCompute => self.refresh_compute(),
            Event::Devices(devices) => self.devices = Some(devices),
            Event::ShowSettings => {
                self.update_wanted = false;
                // Asked for once, the page of files is not where every later window opens.
                if self.window.get().is_none() {
                    self.show_files = 0;
                }
                self.show_settings(cx);
            }
            Event::ShowUpdate => {
                self.update_wanted = true;
                self.updates_asked += 1;
                self.show_settings(cx);
            }
            Event::UpdateTick => {
                let wait = if self.machine.is_idle() {
                    self.update.resting = false;
                    self.check_update(false);
                    update::NEXT_CHECK
                } else {
                    update::BUSY_WAIT
                };
                self.after(wait, Event::UpdateTick, cx);
            }
            Event::CheckUpdate(asked) => self.check_update(asked),
            Event::UpdateChecked(checked) => {
                self.update_checked(checked);
                self.auto_update(cx);
            }
            Event::AutoUpdate => {
                self.waiting = false;
                self.auto_update(cx);
            }
            Event::InstallUpdate => self.install_update(false),
            Event::UpdateStep(step) => {
                let installed = step == Step::Done(Ok(()));
                self.update_step(step);
                if installed {
                    self.auto_update(cx);
                }
            }
            // Handled by the loop, which has to end.
            Event::Restart(_) => {}
            Event::RaiseCheck => self.check_raise(cx),
            Event::ShowFiles => {
                self.show_files += 1;
                self.show_settings(cx);
            }
            Event::File(action) => match action {
                FileAction::Add(paths) => {
                    let model = Some(self.options.wanted.file_model.clone())
                        .filter(|id| self.library.installed(id));
                    for path in paths {
                        self.files.add(path, model.clone());
                    }
                }
                FileAction::Track(id, track) => self.files.choose_track(id, track),
                FileAction::Cancel(id) => self.files.cancel(id),
                FileAction::Retry(id) => self.files.retry(id),
                FileAction::Remove(id) => self.files.remove(id),
                FileAction::Rename(id, speaker, name, remember) => {
                    let speaker = self.files.rename(id, speaker, &name);
                    if remember {
                        self.files.remember(id, speaker);
                    }
                }
                FileAction::Suggestion(id, speaker, accept) => {
                    self.files.suggestion(id, speaker, accept)
                }
                FileAction::Forget(name) => self.files.forget(name.as_deref()),
                FileAction::Move(id, phrases, speaker) => self.files.assign(id, phrases, speaker),
            },
            Event::FilesChanged => {
                for file in self.files.take_finished() {
                    let text = text::plain(&file.phrases, &file.names, &self.vocabulary, false);
                    self.keep(&text, Some(file.name));
                }
            }
            Event::SettingsOpened => {}
            Event::SettingsActivated => {
                self.reload();
                self.library.refresh();
                self.autostart = autostart::enabled();
                self.look_for_kwispr();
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

    fn reset_settings(&mut self) {
        match config::reset(&self.path) {
            Ok(copy) => {
                log::info!("settings reset; the old file is {}", copy.display());
                self.file_error = None;
                self.save_error = None;
                // Read as a change made by hand.
                self.seen.clear();
                self.seen.push('\0');
                self.reload();
            }
            Err(error) => {
                self.save_error = Some(format!("Не удалось сбросить настройки ({error})"));
            }
        }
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
    // The rest of a parse error quotes the file, which may hold a key.
    log::warn!("config file: {}", error.lines().next().unwrap_or_default());
    "Настройки повреждены: действуют прежние или стандартные, изменения не сохраняются.".into()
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
        Input::Draft { id, text } => {
            format!("Draft {{ id: {id}, chars: {} }}", text.chars().count())
        }
        Input::Refined { id, text } => {
            let chars = text.as_ref().map(|t| t.chars().count());
            format!("Refined {{ id: {id}, chars: {chars:?} }}")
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
    /// These files are to be queued; the page of files is shown.
    Transcribe(Vec<PathBuf>),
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
            Launch::Transcribe(paths) => {
                for path in paths {
                    control::send(&format!("transcribe\t{}", path.display()))?;
                }
                control::send("files")
            }
            _ => control::send("settings"),
        };
    };
    match launch {
        Launch::Settings => {
            let _ = sender.unbounded_send(Event::ShowSettings);
        }
        Launch::Transcribe(paths) => {
            let _ = sender.unbounded_send(Event::File(FileAction::Add(paths)));
            let _ = sender.unbounded_send(Event::ShowFiles);
        }
        Launch::Plain | Launch::Background => {}
    }
    if let Some(error) = &file_error {
        let first = error.lines().next().unwrap_or_default();
        log::error!("{first}; running with the defaults");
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
    let load = loader(config.engine(), config.ort_library.clone());
    let recognizer = Recognizer::spawn(load, move |output| {
        let _ = results.unbounded_send(Event::Recognizer(output));
    });
    let results = sender.clone();
    let refiner = Refiner::spawn(refine::loader(config.engine()), move |output| {
        let _ = results.unbounded_send(Event::Refiner(output));
    });
    let results = sender.clone();
    let mut library = Library::new(
        Catalog::load(),
        models::store_of(&config),
        download::Settings::default(),
        move |report| {
            let _ = results.unbounded_send(Event::Library(report));
        },
    );
    library.refresh();
    let startup = if config.remote.enabled {
        Some(remote::local_id(&library, &config))
    } else {
        library.startup(&config.model).map(|m| m.id.clone())
    };
    let spec = startup
        .as_deref()
        .and_then(|id| remote::spec_of(&config, &library, id));
    if let Some(spec) = spec {
        recognizer.switch(spec);
    } else {
        log::warn!("no usable model; showing the models page");
        let _ = sender.unbounded_send(Event::ShowSettings);
    }
    let show_models = u64::from(startup.is_none());
    let service = Service::new(
        config.clone(),
        Catalog::load(),
        loader(config.engine(), config.ort_library.clone()),
    );

    let results = sender.clone();
    let documents = text::documents(&config::home(), &config::config_home());
    let files = files::Queue::new(
        service.clone(),
        Tools::default(),
        documents.join("Kwispr/Transcriptions"),
        files::speakers::engine(Catalog::load(), config.engine()),
        files::voices::Voices {
            store: files::voices::Store::new(files::voices::Store::default_path()),
            loader: files::voices::engine(Catalog::load()),
        },
        move || {
            let _ = results.unbounded_send(Event::FilesChanged);
        },
    );

    let (paster, jobs) = mpsc::channel::<Job>();
    let results = sender.clone();
    std::thread::Builder::new()
        .name("paste".into())
        .spawn(move || {
            let mut paster = Paster::new();
            for job in jobs {
                match job {
                    Job::Paste(id, text, method) => {
                        let started = Instant::now();
                        let error = paster.paste(&text, method).err();
                        log::info!("paste step took {} ms", started.elapsed().as_millis());
                        let _ = results.unbounded_send(Event::Input(Input::Pasted { id, error }));
                    }
                    Job::Copy(text) => {
                        if let Err(message) = paster.paste(&text, PasteMethod::None) {
                            let _ = results.unbounded_send(Event::CopyFailed(message));
                        }
                    }
                }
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
        models: Vec::new(),
        model: None,
        update: None,
        retry: false,
        last: false,
    };
    let install = update::this_install();
    let tray = tray::spawn(sender.clone(), tray_view.clone());
    let file_error = file_error.as_deref().map(broken_file);

    gpui_platform::application()
        // The overlay window is destroyed on hide; the app lives on.
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            theme::load_fonts(cx);
            let placed = config.compute.clone();
            let mut dictation = Dictation {
                machine: Machine::new(config.mode),
                vocabulary: Vocabulary::new(&config),
                seen: std::fs::read_to_string(&path).unwrap_or_default(),
                file_error,
                save_error: None,
                path,
                sender,
                recognizer,
                refiner,
                service,
                remote: remote::State::new(&config),
                options: Options::new(config),
                access: Default::default(),
                files,
                show_files: 0,
                refine_spec: None,
                refine_state: Default::default(),
                compute: None,
                placed: placed.clone(),
                runs_on: None,
                note: None,
                second: None,
                overlay: Default::default(),
                tray,
                paster,
                history: History::load(history::default_path(), history::now()),
                dictated: Instant::now(),
                capture: None,
                quiet: Quiet::new(),
                text: Text::default(),
                view: View::default(),
                hotkey,
                hotkey_error: None,
                hotkey_registered: false,
                requested_hotkey: None,
                capturing: false,
                model_ok: startup.is_none().then_some(false),
                library,
                model: None,
                loading: startup,
                picked: None,
                live: true,
                notice: None,
                show_models,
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
                update: update::Status {
                    covered: install.is_some(),
                    source: install.as_ref().is_some_and(|i| i.source),
                    ready: update::comes_ready(),
                    ..Default::default()
                },
                install,
                waiting: false,
                updates_asked: 0,
                update_wanted: false,
            };
            dictation.refresh_compute();
            dictation.share();
            dictation.overlay.warm_up(cx);
            let warmed = cx.background_executor().timer(WARM_UP);
            let first_check = cx.background_executor().timer(update::FIRST_CHECK);
            cx.spawn(async move |cx| {
                let server = server;
                if dictation.install.is_some() {
                    let sender = dictation.sender.clone();
                    cx.background_executor()
                        .spawn(async move {
                            first_check.await;
                            let _ = sender.unbounded_send(Event::UpdateTick);
                        })
                        .detach();
                }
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
                    if matches!(event, Event::Quit)
                        || matches!(event, Event::Restart(window) if dictation.restart(window))
                    {
                        break;
                    }
                    dictation.event(event, cx);
                }
                dictation.stop_capture();
                dictation.quiet.finish();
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
