//! New versions of the Kwispr installation this program belongs to: the Arch package or
//! a source install with live dictation. All the work is done by its `kwispr update`, the
//! updater of the whole project: this module runs it as the KDE tray does and keeps what
//! it said. Everything that waits is blocking and belongs on a thread of its own.

use std::{
    ffi::OsString,
    fs::File,
    io::{Read as _, Seek as _, SeekFrom},
    os::{fd::AsRawFd as _, unix::process::CommandExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config;

/// A stand-in for the updater, to try the interface without a real update.
const OVERRIDE: &str = "KWISPR_LIVE_UPDATER";

pub const FIRST_CHECK: Duration = Duration::from_secs(20);
pub const NEXT_CHECK: Duration = Duration::from_secs(24 * 60 * 60);
/// A check that fell on a dictation waits this long.
pub const BUSY_WAIT: Duration = Duration::from_secs(60);
/// Another updater is at work; look again after this long.
pub const OTHER_WAIT: Duration = Duration::from_secs(10 * 60);
const CHECK_LIMIT: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(400);
/// Lines of the installer's output that are kept.
const LOG_LINES: usize = 6;

/// The installation whose updater brings new versions of this program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// The words that run its `kwispr`.
    command: Vec<OsString>,
    /// What to start again. Noted at the start: an update may move the running file.
    program: PathBuf,
    /// It belongs to `install.sh`, not to the system's package manager.
    pub source: bool,
}

/// Which installation this copy belongs to; `None` for a developer's one, which no
/// updater covers. `read` gives the text of an `install.json`.
fn detect(exe: &Path, read: impl Fn(&Path) -> Option<String>) -> Option<Install> {
    let (prefix, source) = if exe.starts_with("/usr/lib/kwispr/live") {
        (Path::new("/usr"), false)
    } else if exe.ends_with("share/kwispr-live/bin/kwispr-live") {
        (exe.ancestors().nth(4)?, true)
    } else {
        return None;
    };
    let said: Value =
        serde_json::from_str(&read(&prefix.join("share/kwispr/install.json"))?).ok()?;
    let covered = if source {
        said["method"] == "source" && said["options"]["with_live"] == true
    } else {
        said["method"] == "pacman"
    };
    covered.then(|| Install {
        command: vec![prefix.join("bin/kwispr").into()],
        program: exe.into(),
        source,
    })
}

pub fn this_install() -> Option<Install> {
    let exe = std::env::current_exe().unwrap_or_default();
    match std::env::var_os(OVERRIDE).filter(|s| !s.is_empty()) {
        Some(stand_in) => Some(Install {
            command: vec![stand_in],
            program: exe,
            source: false,
        }),
        None => detect(&exe, |path| std::fs::read_to_string(path).ok()),
    }
}

/// The settings file of the older Kwispr, which holds the switch for the checks.
fn kwispr_config() -> PathBuf {
    match std::env::var_os("KWISPR_CONFIG_FILE").filter(|p| !p.is_empty()) {
        Some(path) => path.into(),
        None => config::config_home().join("kwispr/config.env"),
    }
}

/// `KWISPR_UPDATE_CHECK`, read as the KDE tray reads it: on unless it says otherwise.
/// Nothing else in the file is looked at; it holds keys.
fn checks_allowed(file: &str) -> bool {
    let value = file
        .lines()
        .rev()
        .find_map(|line| line.trim_start().strip_prefix("KWISPR_UPDATE_CHECK="))
        .map_or("", |value| value.trim().trim_matches(['"', '\'']).trim());
    !["0", "false", "no"].contains(&value.to_ascii_lowercase().as_str())
}

pub fn checks_enabled() -> bool {
    std::fs::read_to_string(kwispr_config()).map_or(true, |text| checks_allowed(&text))
}

/// What automatic updating has to know the next time the app runs.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// The version that could not be installed here; only the user tries it again.
    pub failed: String,
    /// The version the user has been reminded of.
    pub reminded: String,
}

impl Memory {
    fn path() -> PathBuf {
        config::state_dir().join("update.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = Self::path();
        let text = serde_json::to_string(self).expect("two strings serialize");
        let folder = path.parent().expect("a file in a directory");
        if let Err(error) =
            std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, text))
        {
            log::warn!("{}: {error}", path.display());
        }
    }
}

/// What automatic updating does about a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Nothing,
    /// Nobody has to be asked.
    Install,
    /// The system wants a password, so the user has to agree first.
    Remind(String),
    /// The installed program is newer than this one.
    Restart(String),
}

/// `MAJOR.MINOR.PATCH`, as the updater accepts it.
fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.').map(|part| {
        let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let plain = digits && part.len() <= 9 && (part == "0" || !part.starts_with('0'));
        plain.then(|| part.parse().ok()).flatten()
    });
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

/// A newer release that was offered, and the install it was offered to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub fingerprint: String,
}

/// What a check said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    Available {
        offer: Offer,
        installed: Option<String>,
    },
    Current {
        installed: Option<String>,
    },
    /// The updater does not handle this install.
    Unsupported,
    /// No network, a limit of GitHub, an updater that did not run.
    Failed(String),
}

fn parse_check(output: &str) -> Checked {
    let Ok(said) = serde_json::from_str::<Value>(output.trim()) else {
        return Checked::Failed("unreadable output".into());
    };
    let text = |key: &str| said.get(key).and_then(Value::as_str).map(str::to_owned);
    let installed = text("installed");
    let mut status = text("status");
    // A source install of unknown version may be updated; the KDE tray offers it too.
    if status.as_deref() == Some("unknown") && text("method").as_deref() == Some("source") {
        status = Some("available".into());
    }
    match status.as_deref() {
        Some("available") => match text("latest").filter(|v| version(v).is_some()) {
            Some(latest) => Checked::Available {
                offer: Offer {
                    version: latest,
                    fingerprint: text("fingerprint").unwrap_or_default(),
                },
                installed,
            },
            None => Checked::Failed("no usable version".into()),
        },
        Some("current") => Checked::Current { installed },
        Some("unsupported" | "unknown") => Checked::Unsupported,
        _ => Checked::Failed(text("message").unwrap_or_default()),
    }
}

/// `kwispr update --check --json`.
pub fn check(install: &Install) -> Checked {
    let mut command = Command::new(&install.command[0]);
    command
        .args(&install.command[1..])
        .args(["update", "--check", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Checked::Failed(error.to_string()),
    };
    let started = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if started.elapsed() > CHECK_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            return Checked::Failed("the check did not finish".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut output = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        // A single short line: it fits the pipe, so it is read after the exit.
        let _ = stdout.read_to_string(&mut output);
    }
    parse_check(&output)
}

/// The cache directory the updater and the KDE tray share.
pub fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
        })
        .join("kwispr")
}

/// Whether some updater holds the lock, say the one the KDE tray started.
pub fn running_elsewhere(cache: &Path) -> bool {
    let Ok(lock) = File::open(cache.join("update.lock")) else {
        return false;
    };
    // SAFETY: the descriptor is open for as long as `lock` lives; closing it unlocks.
    let taken = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    taken != 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
}

/// Whether install.sh finds ready programs for this computer: the release has an Arch package.
pub fn comes_ready() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("pacman").is_file()))
}

/// `systemd-run`, if there is a user manager to ask.
pub fn systemd_run() -> Option<PathBuf> {
    let bus = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("bus");
    let program = std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join("systemd-run"))
        .find(|path| path.is_file())?;
    bus.exists().then_some(program)
}

/// The command of the KDE tray: in a systemd scope of its own, so that it outlives the
/// app, with the version and the install the user agreed to.
fn install_command(
    install: &Install,
    offer: &Offer,
    status: &Path,
    systemd_run: Option<&Path>,
    by_itself: bool,
) -> Vec<OsString> {
    let mut command: Vec<OsString> = Vec::new();
    if let Some(systemd_run) = systemd_run {
        command.push(systemd_run.into());
        command.extend(["--user", "--scope", "--quiet", "--collect", "--"].map(OsString::from));
    }
    if by_itself {
        command.extend(["nice", "-n", "19"].map(OsString::from));
    }
    command.extend_from_slice(&install.command);
    command.extend(
        [
            "update",
            "--yes",
            "--version",
            &offer.version,
            "--status-file",
        ]
        .map(Into::into),
    );
    command.push(status.into());
    // As the tray does: the build may need packages, asked for in a graphical dialog. No
    // dialog comes up unasked.
    if install.source && !by_itself {
        command.push("--allow-package-install".into());
    }
    if !offer.fingerprint.is_empty() {
        command.extend(["--expected-install", &offer.fingerprint].map(OsString::from));
    }
    command
}

/// One line of the updater's status file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Phase(String),
    Log(String),
    Done(Result<(), String>),
}

fn parse_step(line: &str) -> Option<Step> {
    let event: Value = serde_json::from_str(line).ok()?;
    let text = |key: &str| event.get(key).and_then(Value::as_str).map(str::to_owned);
    if let Some(ok) = event.get("ok").and_then(Value::as_bool) {
        return Some(Step::Done(if ok {
            Ok(())
        } else {
            Err(text("message").unwrap_or_default())
        }));
    }
    text("phase")
        .map(Step::Phase)
        .or_else(|| text("log").map(Step::Log))
}

/// Runs the update and reports every step; the last one is always `Done`. One that nobody
/// asked for (`by_itself`) leaves most of the processor alone.
pub fn run(
    install: &Install,
    offer: &Offer,
    cache: &Path,
    systemd_run: Option<&Path>,
    by_itself: bool,
    mut report: impl FnMut(Step),
) {
    // Its own file: the updater empties it before it takes the lock, so sharing the
    // tray's one would wipe the progress of an update the tray runs.
    let status = cache.join("live-update-status.jsonl");
    let _ = std::fs::create_dir_all(cache);
    let _ = std::fs::remove_file(&status);
    let words = install_command(install, offer, &status, systemd_run, by_itself);
    let mut command = Command::new(&words[0]);
    if by_itself {
        // A build in a container has a control group of its own, where `nice` counts little.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let jobs = (threads / 4).clamp(1, 4).to_string();
        for variable in ["JOBS", "CARGO_BUILD_JOBS", "CMAKE_BUILD_PARALLEL_LEVEL"] {
            command.env(variable, &jobs);
        }
    }
    command
        .args(&words[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return report(Step::Done(Err(format!("cannot start: {error}")))),
    };
    let (mut offset, mut pending) = (0, Vec::new());
    loop {
        // Asked first, so that what a finished updater wrote is all read below.
        let exited = !matches!(child.try_wait(), Ok(None));
        if let Ok(mut file) = File::open(&status)
            && file.seek(SeekFrom::Start(offset)).is_ok()
            && let Ok(read) = file.read_to_end(&mut pending)
        {
            offset += read as u64;
        }
        while let Some(end) = pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            if let Some(step) = parse_step(&String::from_utf8_lossy(&line)) {
                let done = matches!(step, Step::Done(_));
                report(step);
                if done {
                    let _ = child.wait();
                    return;
                }
            }
        }
        if exited {
            return report(Step::Done(Err("stopped without a result".into())));
        }
        std::thread::sleep(POLL);
    }
}

/// A failure that says nothing about the version: the next try may go well.
pub fn passing(message: &str) -> bool {
    [
        "network error",
        "HTTP status",
        "download of",
        "ended after",
        "already running",
        "the latest release is now",
        "changed",
    ]
    .iter()
    .any(|part| message.contains(part))
}

/// Shows a desktop notification with a button and waits for it to go away. Whether the
/// button was pressed.
pub fn remind(version: &str) -> bool {
    let shown = Command::new("notify-send")
        .args(["--app-name=Kwispr Live", "--icon=kwispr-live"])
        .arg("--action=update=Обновить")
        .arg(format!("Вышла версия {version}"))
        .arg("Система спросит пароль, чтобы её установить.")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match shown {
        Ok(output) => output.stdout.trim_ascii() == b"update",
        Err(error) => {
            log::info!("no notification: {error}");
            false
        }
    }
}

/// The updater's reason in plain words.
fn explain(message: &str) -> &'static str {
    let has = |part: &str| message.contains(part);
    if has("permission to install") {
        "Пароль не введён или доступ отклонён, поэтому ничего не установлено."
    } else if has("already running") {
        "Обновление уже идёт в другой программе Kwispr."
    } else if has("network error") || has("HTTP status") || has("download of") || has("ended after")
    {
        "Не получилось скачать с GitHub. Проверьте интернет и повторите."
    } else if has("checksum") || has("SHA256SUMS") {
        "Скачанный файл не прошёл проверку, поэтому ничего не установлено."
    } else if has("the latest release is now") || has("changed") {
        "Пока вы решали, вышла другая версия или изменилась установка. Повторите."
    } else if has("pkexec") {
        "Не найден pkexec (пакет polkit): без него пакет не установить."
    } else if has("installer failed") {
        "Установить обновление не получилось. Прежняя версия на месте."
    } else {
        "Обновить не получилось."
    }
}

fn phase_words(phase: &str, source: bool, ready: bool) -> &'static str {
    match phase {
        "downloading" => "Скачиваю новую версию…",
        "verifying" => "Проверяю скачанный файл…",
        "installing" if source && ready => {
            "Скачиваю готовую программу и устанавливаю. Если она не подойдёт этому \
             компьютеру, соберу её здесь, это долго."
        }
        "installing" if source => {
            "Собираю и устанавливаю на этом компьютере. Это долго: от 10 минут до часа."
        }
        "installing" => "Устанавливаю. Система может спросить пароль.",
        _ => "Сверяюсь с GitHub…",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Stage {
    #[default]
    Idle,
    Running {
        version: String,
        words: &'static str,
        log: Vec<String>,
    },
    Failed {
        reason: &'static str,
        /// The updater's own words and the end of its output.
        details: Vec<String>,
    },
    /// The package is newer than the program that is running.
    Installed { version: String },
}

/// The last look for a newer version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Look {
    #[default]
    Never,
    Running,
    Failed,
    Done,
}

/// What the window and the tray show about versions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    /// An updater covers this copy.
    pub covered: bool,
    /// It goes in without the package manager, and so without a password.
    pub source: bool,
    /// The programs of a source install come from the Arch package of the release, as
    /// `take_ready_files` of install.sh does it. Otherwise they are built here.
    pub ready: bool,
    pub offer: Option<Offer>,
    pub stage: Stage,
    pub look: Look,
    /// The settings of the older Kwispr forbid looking by itself.
    pub forbidden: bool,
    /// An update has failed; nothing is tried by itself until the next daily check.
    pub resting: bool,
}

impl Status {
    pub fn checked(&mut self, checked: Checked, running: &str) {
        self.look = match checked {
            Checked::Failed(_) => Look::Failed,
            _ => Look::Done,
        };
        if matches!(self.stage, Stage::Running { .. }) {
            return;
        }
        let newer = |installed: &Option<String>| {
            installed
                .as_deref()
                .filter(|v| version(v).zip(version(running)).is_some_and(|(a, b)| a > b))
                .map(str::to_owned)
        };
        let (offer, installed) = match checked {
            Checked::Available { offer, installed } => (Some(offer), newer(&installed)),
            Checked::Current { installed } => (None, newer(&installed)),
            Checked::Unsupported => (None, None),
            // Offline or the like says nothing new.
            Checked::Failed(_) => return,
        };
        if let Some(version) = installed {
            // A release newer still comes after the restart.
            self.offer = None;
            self.stage = Stage::Installed { version };
        } else {
            if offer.is_none() {
                self.stage = Stage::Idle;
            }
            self.offer = offer;
        }
    }

    /// What to do without being asked, after a check or an update.
    pub fn plan(&self, memory: &Memory) -> Plan {
        match (&self.stage, &self.offer) {
            (Stage::Running { .. }, _) => Plan::Nothing,
            (Stage::Installed { version }, _) => Plan::Restart(version.clone()),
            (_, Some(offer)) if self.source => {
                if self.resting || memory.failed == offer.version {
                    Plan::Nothing
                } else {
                    Plan::Install
                }
            }
            (_, Some(offer)) if memory.reminded != offer.version => {
                Plan::Remind(offer.version.clone())
            }
            _ => Plan::Nothing,
        }
    }

    /// The offer to act on, unless an update is under way.
    pub fn start(&mut self) -> Option<Offer> {
        if matches!(self.stage, Stage::Running { .. } | Stage::Installed { .. }) {
            return None;
        }
        let offer = self.offer.clone()?;
        self.stage = Stage::Running {
            version: offer.version.clone(),
            words: phase_words("checking", self.source, self.ready),
            log: Vec::new(),
        };
        Some(offer)
    }

    pub fn fail(&mut self, reason: &'static str, details: Vec<String>) {
        self.stage = Stage::Failed { reason, details };
    }

    pub fn busy_elsewhere(&mut self) {
        self.fail(explain("already running"), Vec::new());
    }

    pub fn step(&mut self, step: Step) {
        let (source, ready) = (self.source, self.ready);
        let Stage::Running {
            version,
            words,
            log,
        } = &mut self.stage
        else {
            return;
        };
        match step {
            Step::Phase(phase) => *words = phase_words(&phase, source, ready),
            Step::Log(line) => {
                log.push(line);
                if log.len() > LOG_LINES {
                    log.remove(0);
                }
            }
            Step::Done(Ok(())) => {
                let version = std::mem::take(version);
                self.offer = None;
                self.stage = Stage::Installed { version };
            }
            Step::Done(Err(message)) => {
                self.resting = true;
                let mut details = std::mem::take(log);
                details.push(message.clone());
                self.fail(explain(&message), details);
            }
        }
    }

    /// The tray's line, if there is something to say.
    pub fn menu_label(&self) -> Option<String> {
        match (&self.stage, &self.offer) {
            (Stage::Running { .. }, _) => Some("Идёт обновление…".into()),
            (Stage::Installed { version }, _) => {
                Some(format!("Перезапустить для версии {version}…"))
            }
            (_, Some(offer)) => Some(format!("Доступна версия {} · Обновить…", offer.version)),
            _ => None,
        }
    }
}

/// Whether the program that a restart would run is that version: the rest of Kwispr may
/// have been updated without it.
pub fn arrived(install: &Install, version: &str) -> bool {
    Command::new(&install.program)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| out.stdout.trim_ascii() == format!("kwispr-live {version}").as_bytes())
}

/// Starts the program anew once this process has gone. It runs as a service of its
/// own, since the unit of the app takes its children down with it.
pub fn restart(
    install: &Install,
    arguments: &[OsString],
    systemd_run: Option<&Path>,
) -> Result<(), String> {
    let mut helper: Vec<OsString> = [
        "/bin/sh",
        "-c",
        r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; shift; exec "$@""#,
        "kwispr-live-restart",
    ]
    .map(OsString::from)
    .into();
    helper.push(std::process::id().to_string().into());
    helper.push(install.program.clone().into());
    helper.extend_from_slice(arguments);
    let Some(systemd_run) = systemd_run else {
        return Command::new(&helper[0])
            .args(&helper[1..])
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .map(drop)
            .map_err(|e| e.to_string());
    };
    let mut command = Command::new(systemd_run);
    command.args([
        "--user",
        "--collect",
        "--service-type=exec",
        "--expand-environment=no",
    ]);
    if let Ok(instance) = std::env::var("KWISPR_LIVE_INSTANCE") {
        command.arg(format!("--setenv=KWISPR_LIVE_INSTANCE={instance}"));
    }
    let done = command.arg("--").args(helper).status();
    match done {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(status.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests;
