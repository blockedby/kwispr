//! Downloads, one at a time with a queue. Bytes go into a `.part` file that survives a pause, a
//! broken connection and a restart and is continued by an HTTP range; the files move into place
//! only when every checksum matches. Proxies come from the environment.

use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{Read, Write as _},
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, mpsc},
    time::{Duration, Instant},
};

use super::{
    catalog::{Model, Part},
    store::{Store, sha256_file},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Loading {
        done: u64,
        total: u64,
        /// Bytes per second; 0 until measured.
        speed: u64,
    },
    Verifying,
    Done,
    Paused,
    Cancelled,
    /// A message for the user.
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Pause,
    Cancel,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Model>,
    current: Option<String>,
    stop: Option<Stop>,
}

pub struct Settings {
    pub stall: Duration,
    /// Attempts without a single new byte before giving up.
    pub attempts: u32,
    pub pause_between: Duration,
    /// `None` reads the proxies of the environment.
    pub agent: Option<ureq::Agent>,
    /// Free bytes under a path.
    pub free: fn(&Path) -> Option<u64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            stall: Duration::from_secs(30),
            attempts: 4,
            pause_between: Duration::from_secs(2),
            agent: None,
            free: free_space,
        }
    }
}

pub fn free_space(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let name = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: a valid C string and a buffer of the right type.
    if unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: filled by the successful call.
    let stat = unsafe { stat.assume_init() };
    Some(stat.f_bavail * stat.f_frsize)
}

pub fn bytes_text(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1e6;
    if megabytes >= 995. {
        format!("{:.1} ГБ", megabytes / 1000.).replace('.', ",")
    } else if megabytes >= 1. {
        format!("{megabytes:.0} МБ")
    } else {
        format!("{:.0} КБ", bytes as f64 / 1e3)
    }
}

#[derive(Clone)]
pub struct Downloads {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    store: Store,
}

impl Downloads {
    pub fn spawn(
        store: Store,
        settings: Settings,
        report: impl Fn(&str, Progress) + Send + 'static,
    ) -> Self {
        let queue: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let downloads = Self {
            queue: queue.clone(),
            store: store.clone(),
        };
        let agent = settings.agent.clone().unwrap_or_else(|| {
            ureq::Agent::config_builder()
                .timeout_connect(Some(Duration::from_secs(20)))
                .timeout_recv_response(Some(Duration::from_secs(30)))
                .http_status_as_error(false)
                .build()
                .into()
        });
        std::thread::Builder::new()
            .name("download".into())
            .spawn(move || {
                let worker = Worker {
                    store,
                    settings,
                    agent,
                    queue,
                };
                loop {
                    let model = {
                        let (lock, ready) = &*worker.queue;
                        let mut queue = lock.lock().expect("queue");
                        loop {
                            if let Some(model) = queue.waiting.pop_front() {
                                queue.current = Some(model.id.clone());
                                queue.stop = None;
                                break model;
                            }
                            queue = ready.wait(queue).expect("queue");
                        }
                    };
                    let outcome = worker.fetch(&model, &|p| report(&model.id, p));
                    worker.queue.0.lock().expect("queue").current = None;
                    let last = match outcome {
                        Ok(()) => Progress::Done,
                        Err(Ended::Stopped(Stop::Pause)) => Progress::Paused,
                        Err(Ended::Stopped(Stop::Cancel)) => {
                            worker.store.remove_partial(&model);
                            Progress::Cancelled
                        }
                        Err(Ended::Failed(message)) => Progress::Failed(message),
                    };
                    report(&model.id, last);
                }
            })
            .expect("the download thread starts");
        downloads
    }

    /// Queues the model; `false` if it already waits or runs.
    pub fn start(&self, model: &Model) -> bool {
        let (lock, ready) = &*self.queue;
        let mut queue = lock.lock().expect("queue");
        // A download on its way out may be asked for again.
        let running = queue.current.as_deref() == Some(&model.id) && queue.stop.is_none();
        if running || queue.waiting.iter().any(|m| m.id == model.id) {
            return false;
        }
        queue.waiting.push_back(model.clone());
        ready.notify_one();
        true
    }

    fn stop(&self, model: &Model, stop: Stop) -> bool {
        let mut queue = self.queue.0.lock().expect("queue");
        if queue.current.as_deref() == Some(&model.id) {
            queue.stop = Some(stop);
            return false;
        }
        queue.waiting.retain(|m| m.id != model.id);
        true
    }

    /// `true` if it was not running, so that no report will follow.
    pub fn pause(&self, model: &Model) -> bool {
        self.stop(model, Stop::Pause)
    }

    /// Stops and drops what was downloaded.
    pub fn cancel(&self, model: &Model) -> bool {
        let idle = self.stop(model, Stop::Cancel);
        if idle {
            self.store.remove_partial(model);
        }
        idle
    }
}

#[derive(Debug)]
enum Ended {
    Stopped(Stop),
    Failed(String),
}

fn disk(error: std::io::Error) -> Ended {
    Ended::Failed(if error.raw_os_error() == Some(libc::ENOSPC) {
        "Закончилось место на диске. Освободите его и нажмите «Продолжить».".into()
    } else {
        format!("Не удалось записать файл на диск ({error}).")
    })
}

const NO_CONNECTION: &str = "Нет связи с сервером. Проверьте интернет и нажмите «Продолжить».";

/// Why one request stopped short.
enum Broken {
    Ended(Ended),
    /// Worth another try; the text is for the user if it was the last one.
    Again(String),
}

impl From<Ended> for Broken {
    fn from(ended: Ended) -> Self {
        Broken::Ended(ended)
    }
}

struct Worker {
    store: Store,
    settings: Settings,
    agent: ureq::Agent,
    queue: Arc<(Mutex<Queue>, Condvar)>,
}

/// Counts bytes and reports them a few times a second.
struct Meter<'a> {
    done: u64,
    total: u64,
    speed: f64,
    measured: (Instant, u64),
    report: &'a dyn Fn(Progress),
}

impl Meter<'_> {
    fn add(&mut self, bytes: u64) {
        self.done += bytes;
        let (since, from) = self.measured;
        let passed = since.elapsed().as_secs_f64();
        if passed >= 0.25 {
            let now = (self.done - from) as f64 / passed;
            self.speed = if self.speed == 0. {
                now
            } else {
                self.speed * 0.7 + now * 0.3
            };
            self.measured = (Instant::now(), self.done);
            self.send();
        }
    }

    fn send(&self) {
        (self.report)(Progress::Loading {
            done: self.done,
            total: self.total,
            speed: self.speed as u64,
        });
    }
}

impl Worker {
    fn stopped(&self) -> Result<(), Ended> {
        match self.queue.0.lock().expect("queue").stop {
            Some(stop) => Err(Ended::Stopped(stop)),
            None => Ok(()),
        }
    }

    fn fetch(&self, model: &Model, report: &dyn Fn(Progress)) -> Result<(), Ended> {
        let staging = self.store.staging(model);
        std::fs::create_dir_all(&staging).map_err(disk)?;
        let done = self.store.partial(model);
        let inflated: u64 = model
            .parts
            .iter()
            .filter(|p| p.deflate)
            .map(|p| p.size)
            .sum();
        let need = model.download_size() - done + inflated;
        if let Some(free) = (self.settings.free)(&staging)
            && free < need + 50_000_000
        {
            return Err(Ended::Failed(format!(
                "Мало места на диске: нужно {}, свободно {}.",
                bytes_text(need + 50_000_000),
                bytes_text(free)
            )));
        }
        let mut meter = Meter {
            done,
            total: model.download_size(),
            speed: 0.,
            measured: (Instant::now(), done),
            report,
        };
        meter.send();
        let mut url = model.urls[0].as_str();
        for part in &model.parts {
            url = self.part(model, part, &mut meter)?;
        }
        report(Progress::Verifying);
        let mut files = Vec::new();
        for part in &model.parts {
            self.stopped()?;
            let partial = self.store.partial_path(model, part);
            let file = if part.deflate {
                let out = partial.with_extension("out");
                inflate(&partial, &out, part.size).map_err(disk)?;
                out
            } else {
                partial.clone()
            };
            if sha256_file(&file).map_err(disk)? != part.sha256 {
                let _ = std::fs::remove_file(&partial);
                let _ = std::fs::remove_file(&file);
                return Err(Ended::Failed(
                    "Скачанный файл повреждён: не совпала контрольная сумма. Скачайте ещё раз."
                        .into(),
                ));
            }
            files.push(file);
        }
        self.store.install(model, &files, url).map_err(disk)
    }

    /// Completes the part file, moving through the mirrors; returns the one that served.
    fn part<'m>(
        &self,
        model: &'m Model,
        part: &Part,
        meter: &mut Meter<'_>,
    ) -> Result<&'m str, Ended> {
        let path = self.store.partial_path(model, part);
        let size = part.download_size();
        let mut mirror = 0;
        let mut failures = 0;
        let mut base = None;
        loop {
            self.stopped()?;
            let mut have = path.metadata().map(|m| m.len()).unwrap_or(0);
            if have > size {
                std::fs::remove_file(&path).map_err(disk)?;
                have = 0;
            }
            let url = model.urls[mirror].as_str();
            if have == size {
                return Ok(url);
            }
            let before = have;
            let attempt = self
                .base(url, part, &mut base)
                .and_then(|base| self.range(url, &path, base, size, part.offset.is_none(), meter));
            match attempt {
                Ok(()) => failures = 0,
                Err(Broken::Ended(ended)) => return Err(ended),
                Err(Broken::Again(message)) => {
                    let now = path.metadata().map(|m| m.len()).unwrap_or(0);
                    failures = if now > before { 0 } else { failures + 1 };
                    mirror = (mirror + 1) % model.urls.len();
                    base = None;
                    if failures >= self.settings.attempts.max(model.urls.len() as u32) {
                        return Err(Ended::Failed(message));
                    }
                    // Stays responsive to pause and cancel.
                    let until = Instant::now() + self.settings.pause_between;
                    while Instant::now() < until {
                        self.stopped()?;
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        }
    }

    /// Where the part's bytes start on the server: after the local header of its zip entry.
    fn base(&self, url: &str, part: &Part, known: &mut Option<u64>) -> Result<u64, Broken> {
        let Some(header) = part.offset else {
            return Ok(0);
        };
        if let Some(base) = known {
            return Ok(*base);
        }
        let response = self.get(url, header, header + 29)?;
        if response.0 != 206 {
            return Err(status(response.0));
        }
        let mut bytes = [0; 30];
        response
            .1
            .into_reader()
            .read_exact(&mut bytes)
            .map_err(|_| Broken::Again(NO_CONNECTION.into()))?;
        if bytes[..4] != *b"PK\x03\x04" {
            return Err(Broken::Ended(Ended::Failed(
                "Файл на сервере не тот, что ожидался.".into(),
            )));
        }
        let length = |at: usize| u64::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
        let base = header + 30 + length(26) + length(28);
        *known = Some(base);
        Ok(base)
    }

    fn get(&self, url: &str, first: u64, last: u64) -> Result<(u16, ureq::Body), Broken> {
        let response = self
            .agent
            .get(url)
            .header("Range", format!("bytes={first}-{last}"))
            .header("Accept-Encoding", "identity")
            .header("User-Agent", "kwispr-live")
            .call()
            .map_err(|error| {
                log::warn!("download: {error}");
                Broken::Again(NO_CONNECTION.into())
            })?;
        Ok((response.status().as_u16(), response.into_body()))
    }

    /// Appends what one request gives of `base..base + size`.
    fn range(
        &self,
        url: &str,
        path: &Path,
        base: u64,
        size: u64,
        whole_file: bool,
        meter: &mut Meter<'_>,
    ) -> Result<(), Broken> {
        let mut have = path.metadata().map(|m| m.len()).unwrap_or(0);
        let (code, body) = self.get(url, base + have, base + size - 1)?;
        let mut file: File = match code {
            206 => OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(disk)?,
            // The server sends everything: start over.
            200 if whole_file => {
                meter.done -= have;
                meter.measured = (Instant::now(), meter.done);
                have = 0;
                File::create(path).map_err(disk)?
            }
            416 => {
                std::fs::remove_file(path).map_err(disk)?;
                meter.done -= have;
                return Err(Broken::Again(status_text(416)));
            }
            code => return Err(status(code)),
        };
        // A read can block for ever; it happens on a thread that may be left behind.
        let (sender, chunks) = mpsc::sync_channel::<std::io::Result<Vec<u8>>>(4);
        let mut reader = body.into_reader();
        std::thread::spawn(move || {
            loop {
                let mut chunk = vec![0; 1 << 16];
                let read = reader.read(&mut chunk).map(|n| {
                    chunk.truncate(n);
                    chunk
                });
                let last = !matches!(&read, Ok(c) if !c.is_empty());
                if sender.send(read).is_err() || last {
                    break;
                }
            }
        });
        let mut heard = Instant::now();
        while have < size {
            self.stopped()?;
            match chunks.recv_timeout(Duration::from_millis(100)) {
                Ok(Ok(chunk)) if !chunk.is_empty() => {
                    heard = Instant::now();
                    let count = (chunk.len() as u64).min(size - have);
                    file.write_all(&chunk[..count as usize]).map_err(disk)?;
                    have += count;
                    meter.add(count);
                }
                Err(mpsc::RecvTimeoutError::Timeout) if heard.elapsed() < self.settings.stall => {}
                _ => return Err(Broken::Again(NO_CONNECTION.into())),
            }
        }
        file.flush().map_err(disk)?;
        Ok(())
    }
}

fn status_text(code: u16) -> String {
    format!("Сервер ответил ошибкой {code}. Попробуйте позже.")
}

fn status(code: u16) -> Broken {
    Broken::Again(status_text(code))
}

fn inflate(from: &Path, to: &PathBuf, size: u64) -> std::io::Result<()> {
    let mut decoder = flate2::read::DeflateDecoder::new(File::open(from)?).take(size + 1);
    let mut out = File::create(to)?;
    // A broken stream is caught by the checksum.
    match std::io::copy(&mut decoder, &mut out) {
        Err(e) if e.raw_os_error().is_some() => Err(e),
        _ => Ok(()),
    }
}
