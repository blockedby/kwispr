//! Other sounds are turned down while the microphone is open: the volume of the default output
//! is lowered and then put back. A volume the user has changed meanwhile is theirs and stays.
//! What was lowered is also kept in a file, so that a killed app puts it back when it starts.

use std::{
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{config, instance};

/// The way back is a short ramp; the way down is one step, before the first word.
const STEPS: u32 = 6;
const STEP: Duration = Duration::from_millis(25);
/// An output may be away or show another volume for a moment: a headset leaves its call
/// profile only some seconds after the microphone has closed.
const AGAIN: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(4),
];
/// Volumes this near are the same one, rounded by the hardware. `pactl` counts 65536 as 100 %.
const NEAR: u32 = 655;
/// How long the app waits for the volume when it quits.
const LAST: Duration = Duration::from_secs(2);

/// One volume per channel.
type Volumes = Vec<u32>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Lowered {
    output: String,
    before: Volumes,
    after: Volumes,
}

impl Lowered {
    fn untouched(&self, now: &Volumes) -> bool {
        now.len() == self.after.len()
            && (now.iter().zip(&self.after)).all(|(a, b)| a.abs_diff(*b) <= NEAR)
    }
}

trait Mixer {
    /// The default output with its volumes, if it plays something and is not muted.
    fn playing(&self) -> Option<(String, Volumes)>;
    /// `None` if there is no such output now.
    fn volumes(&self, output: &str) -> Option<Volumes>;
    fn set(&self, output: &str, volumes: &Volumes);
}

struct Pactl;

#[derive(Deserialize)]
struct Info {
    default_sink_name: String,
}

#[derive(Deserialize)]
struct Sink {
    name: String,
    state: String,
    mute: bool,
    channel_map: String,
    volume: std::collections::HashMap<String, Channel>,
}

#[derive(Deserialize)]
struct Channel {
    value: u32,
}

impl Sink {
    /// In the order in which `pactl set-sink-volume` takes them.
    fn volumes(&self) -> Option<Volumes> {
        let volumes: Option<Volumes> = (self.channel_map.split(','))
            .map(|channel| self.volume.get(channel).map(|c| c.value))
            .collect();
        volumes.filter(|v| !v.is_empty())
    }
}

impl Pactl {
    fn ask<T: for<'a> Deserialize<'a>>(arguments: &[&str]) -> Option<T> {
        let output = Command::new("pactl")
            .arg("--format=json")
            .args(arguments)
            // Some locales put decimal commas into the JSON.
            .env("LC_NUMERIC", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        serde_json::from_slice(&output.stdout).ok()
    }

    fn sink(name: &str) -> Option<Sink> {
        let sinks: Vec<Sink> = Self::ask(&["list", "sinks"])?;
        sinks.into_iter().find(|s| s.name == name)
    }
}

impl Mixer for Pactl {
    fn playing(&self) -> Option<(String, Volumes)> {
        let info: Info = Self::ask(&["info"])?;
        let sink = Self::sink(&info.default_sink_name)?;
        if sink.mute || sink.state != "RUNNING" {
            return None;
        }
        let volumes = sink.volumes()?;
        Some((sink.name, volumes))
    }

    fn volumes(&self, output: &str) -> Option<Volumes> {
        Self::sink(output)?.volumes()
    }

    fn set(&self, output: &str, volumes: &Volumes) {
        let done = Command::new("pactl")
            .args(["set-sink-volume", output])
            .args(volumes.iter().map(u32::to_string))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !done.is_ok_and(|status| status.success()) {
            log::warn!("pactl could not set the volume");
        }
    }
}

enum Order {
    /// By this many percent of what the volume is.
    Lower(u32),
    Raise,
}

struct Worker<M> {
    mixer: M,
    file: PathBuf,
    lowered: Vec<Lowered>,
    orders: Receiver<Order>,
    /// Came while the volume was on its way back.
    next: Option<Order>,
    again: &'static [Duration],
}

impl<M: Mixer> Worker<M> {
    fn new(mixer: M, file: PathBuf, orders: Receiver<Order>, again: &'static [Duration]) -> Self {
        let lowered = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        Self {
            mixer,
            file,
            lowered,
            orders,
            next: None,
            again,
        }
    }

    fn save(&self) {
        let saved = if self.lowered.is_empty() {
            match std::fs::remove_file(&self.file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            let text = serde_json::to_vec(&self.lowered).expect("volumes serialize");
            (self.file.parent().map_or(Ok(()), std::fs::create_dir_all))
                .and_then(|()| std::fs::write(&self.file, text))
        };
        if let Err(error) = saved {
            log::warn!("could not note the volume: {error}");
        }
    }

    fn lower(&mut self, percent: u32) {
        let Some((output, now)) = self.mixer.playing() else {
            return;
        };
        let known = self.lowered.iter().position(|l| l.output == output);
        let before = match known.map(|at| self.lowered.remove(at)) {
            // Not all the way back since the last time.
            Some(last) if last.untouched(&now) => last.before,
            _ => now,
        };
        let left = u64::from(100 - percent.min(100));
        let after = (before.iter())
            .map(|&v| (u64::from(v) * left / 100) as u32)
            .collect();
        let new = Lowered {
            output,
            before,
            after,
        };
        self.lowered.push(new.clone());
        self.save();
        self.mixer.set(&new.output, &new.after);
    }

    /// `true` when nothing is left to do later.
    fn raise(&mut self, last: bool) -> bool {
        let mut left = Vec::new();
        let mut waiting = false;
        for mut one in std::mem::take(&mut self.lowered) {
            // The next dictation has begun: the rest stays low for it.
            if self.next.is_some() {
                left.push(one);
                continue;
            }
            match self.mixer.volumes(&one.output) {
                // It may come back with the low volume much later.
                None => {
                    waiting = true;
                    left.push(one);
                }
                Some(now) if one.untouched(&now) => {
                    if !self.ramp(&mut one) {
                        left.push(one);
                    }
                }
                Some(_) if last => log::info!("the volume was changed meanwhile and stays"),
                Some(_) => {
                    waiting = true;
                    left.push(one);
                }
            }
        }
        self.lowered = left;
        self.save();
        !waiting
    }

    /// `false` if another dictation has interrupted it.
    fn ramp(&mut self, one: &mut Lowered) -> bool {
        let from = one.after.clone();
        for step in 1..=STEPS {
            one.after = (from.iter().zip(&one.before))
                .map(|(&low, &high)| {
                    let (low, high) = (i64::from(low), i64::from(high));
                    (low + (high - low) * i64::from(step) / i64::from(STEPS)) as u32
                })
                .collect();
            self.mixer.set(&one.output, &one.after);
            if step == STEPS {
                break;
            }
            match self.orders.recv_timeout(STEP) {
                Ok(Order::Lower(percent)) => {
                    self.next = Some(Order::Lower(percent));
                    return false;
                }
                Ok(Order::Raise) | Err(RecvTimeoutError::Timeout) => {}
                // The app quits: no time for the rest of the ramp.
                Err(RecvTimeoutError::Disconnected) => {
                    self.mixer.set(&one.output, &one.before);
                    break;
                }
            }
        }
        true
    }

    fn run(mut self) {
        // Left by a copy that was killed.
        if !self.lowered.is_empty() {
            self.next = Some(Order::Raise);
        }
        let mut tries = None;
        loop {
            let order = match (self.next.take(), tries) {
                (Some(order), _) => Some(order),
                (None, None) => match self.orders.recv() {
                    Ok(order) => Some(order),
                    Err(_) => break,
                },
                (None, Some(n)) => match self.orders.recv_timeout(self.again[n]) {
                    Ok(order) => Some(order),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
            };
            tries = match order {
                Some(Order::Lower(percent)) => {
                    self.lower(percent);
                    None
                }
                // The first attempt, or one more.
                order => {
                    let next = if order.is_some() {
                        0
                    } else {
                        tries.map_or(0, |n: usize| n + 1)
                    };
                    let last = next == self.again.len();
                    let done = self.lowered.is_empty() || self.raise(last);
                    (!done && !last).then_some(next)
                }
            };
        }
        // Whoever waits for this is quitting.
        if !self.lowered.is_empty() {
            self.raise(false);
        }
    }
}

pub struct Quiet {
    orders: Option<Sender<Order>>,
    done: Receiver<()>,
}

/// `$XDG_STATE_HOME/kwispr-live/quiet.json`; volumes outlive the session too.
fn file() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| config::home().join(".local/state"))
        .join(instance::name())
        .join("quiet.json")
}

impl Quiet {
    pub fn new() -> Self {
        Self::with(Pactl, file(), &AGAIN)
    }

    fn with(mixer: impl Mixer + Send + 'static, file: PathBuf, again: &'static [Duration]) -> Self {
        let (orders, inbox) = channel();
        let (finished, done) = channel();
        std::thread::Builder::new()
            .name("quiet".into())
            .spawn(move || {
                Worker::new(mixer, file, inbox, again).run();
                let _ = finished.send(());
            })
            .expect("the volume thread starts");
        Self {
            orders: Some(orders),
            done,
        }
    }

    fn order(&self, order: Order) {
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }

    /// Turns other sounds down by `percent`; nothing at 0.
    pub fn lower(&self, percent: u32) {
        if percent > 0 {
            self.order(Order::Lower(percent));
        }
    }

    /// Puts the volume back, if it was lowered.
    pub fn raise(&self) {
        self.order(Order::Raise);
    }

    /// Waits until the volume is back; for the end of the app.
    pub fn finish(&mut self) {
        self.orders = None;
        let _ = self.done.recv_timeout(LAST);
    }
}

#[cfg(test)]
mod tests;
