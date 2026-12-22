//! The recognition thread. The model is loaded once; audio queues without limit,
//! so a slow push delays captions but never drops sound.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Instant,
};

use speech_core::{Device, Event, ModelDescription, StreamingSession, create_session};

use crate::{
    config::{Config, DeviceKind},
    state::Failure,
};

/// The packet the recognizer is fed with: 160 ms, as in the `transcribe` example.
const PACKET: usize = 2560;

/// The raw text of one dictation.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Text {
    finals: String,
    partial: String,
}

fn join(head: &str, tail: &str) -> String {
    match (head.is_empty(), tail.is_empty()) {
        (false, false) => format!("{head} {tail}"),
        (true, _) => tail.into(),
        _ => head.into(),
    }
}

impl Text {
    pub fn apply(&mut self, events: &[Event]) {
        for event in events {
            match event {
                Event::Partial(t) => self.partial.clone_from(&t.text),
                Event::Final(t) => {
                    self.finals = join(&self.finals, &t.text);
                    self.partial.clear();
                }
            }
        }
    }

    /// Text that will not be revised.
    pub fn confirmed(&self) -> &str {
        &self.finals
    }

    pub fn all(&self) -> String {
        join(&self.finals, &self.partial)
    }
}

pub enum Output {
    /// The model loaded or failed to.
    Model(bool),
    Text {
        id: u64,
        text: Text,
    },
    Done {
        id: u64,
        text: Text,
    },
    Failed {
        id: u64,
        failure: Failure,
    },
}

enum Command {
    Start(u64),
    Audio(u64, Vec<f32>),
    Finish(u64),
}

#[derive(Clone)]
pub struct Recognizer {
    commands: mpsc::Sender<Command>,
    cancelled: Arc<AtomicU64>,
}

impl Recognizer {
    pub fn spawn(config: &Config, output: impl FnMut(Output) + Send + 'static) -> Self {
        let description = ModelDescription {
            family: config.model_family.clone(),
            directory: config.model_directory.clone(),
            threads: config.threads,
            device: match config.device {
                DeviceKind::Cpu => Device::Cpu,
                DeviceKind::Cuda => Device::Cuda {
                    device_id: 0,
                    all_networks: true,
                },
            },
            profile_prefix: None,
        };
        let library = config.ort_library.clone();
        let (commands, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicU64::new(0));
        let flag = cancelled.clone();
        std::thread::Builder::new()
            .name("recognizer".into())
            .spawn(move || {
                let load = move || -> Option<Box<dyn StreamingSession>> {
                    let started = Instant::now();
                    // Without the library `ort` panics instead of returning an error.
                    if !library.is_file() {
                        log::error!("no ONNX Runtime at {}", library.display());
                        return None;
                    }
                    let loaded = std::panic::catch_unwind(|| {
                        let mut session = create_session(&description)?;
                        // The first inference is slow; spend it here.
                        session.push(&vec![0.0; PACKET * 4])?;
                        session.finish()?;
                        Ok::<_, speech_core::Error>(session)
                    });
                    match loaded {
                        Ok(Ok(session)) => {
                            log::info!("model loaded in {} ms", started.elapsed().as_millis());
                            Some(session)
                        }
                        Ok(Err(error)) => {
                            log::error!("{error}");
                            None
                        }
                        Err(_) => None,
                    }
                };
                run(load, receiver, &flag, output);
            })
            .expect("the recognizer thread starts");
        Self {
            commands,
            cancelled,
        }
    }

    pub fn start(&self, id: u64) {
        let _ = self.commands.send(Command::Start(id));
    }

    pub fn audio(&self, id: u64, samples: Vec<f32>) {
        let _ = self.commands.send(Command::Audio(id, samples));
    }

    pub fn finish(&self, id: u64) {
        let _ = self.commands.send(Command::Finish(id));
    }

    /// Skips whatever is still queued for `id` and earlier dictations.
    pub fn cancel(&self, id: u64) {
        self.cancelled.fetch_max(id, Ordering::SeqCst);
    }
}

fn run(
    load: impl Fn() -> Option<Box<dyn StreamingSession>>,
    commands: mpsc::Receiver<Command>,
    cancelled: &AtomicU64,
    mut output: impl FnMut(Output),
) {
    let mut session = load();
    output(Output::Model(session.is_some()));
    let mut current = 0;
    let mut pending = Vec::new();
    let mut text = Text::default();
    for command in commands {
        let id = match command {
            Command::Start(id) | Command::Audio(id, _) | Command::Finish(id) => id,
        };
        if id <= cancelled.load(Ordering::SeqCst) {
            continue;
        }
        if let Command::Start(_) = command {
            if session.is_none() {
                // The files may have been installed since.
                session = load();
                output(Output::Model(session.is_some()));
            }
            let Some(session) = &mut session else {
                output(Output::Failed {
                    id,
                    failure: Failure::Model,
                });
                continue;
            };
            session.reset();
            current = id;
            pending.clear();
            text = Text::default();
            continue;
        }
        let Some(session) = session.as_mut().filter(|_| id == current) else {
            continue;
        };
        let before = text.clone();
        let result = match command {
            Command::Audio(_, samples) => {
                pending.extend(samples);
                let mut used = 0;
                let mut result = Ok(());
                while result.is_ok() && pending.len() - used >= PACKET {
                    result = session
                        .push(&pending[used..used + PACKET])
                        .map(|events| text.apply(&events));
                    used += PACKET;
                }
                pending.drain(..used);
                result
            }
            Command::Finish(_) => {
                let started = Instant::now();
                let result = (if pending.is_empty() {
                    Ok(Vec::new())
                } else {
                    session.push(&pending)
                })
                .and_then(|events| {
                    text.apply(&events);
                    text.apply(&session.finish()?);
                    Ok(())
                });
                pending.clear();
                if result.is_ok() {
                    log::info!("finish took {} ms", started.elapsed().as_millis());
                    current = 0;
                    output(Output::Done {
                        id,
                        text: std::mem::take(&mut text),
                    });
                    continue;
                }
                result
            }
            Command::Start(_) => unreachable!("handled above"),
        };
        match result {
            Ok(()) if text != before => output(Output::Text {
                id,
                text: text.clone(),
            }),
            Ok(()) => {}
            Err(error) => {
                log::error!("{error}");
                current = 0;
                output(Output::Failed {
                    id,
                    failure: Failure::Recognition,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use speech_core::{SegmentId, Transcript};

    fn transcript(text: &str) -> Transcript {
        Transcript {
            segment: SegmentId {
                generation: 1,
                index: 0,
            },
            start_ms: 0,
            end_ms: 0,
            text: text.into(),
            stable_len: 0,
            words: Vec::new(),
        }
    }

    #[test]
    fn finals_accumulate_and_partials_replace() {
        let mut text = Text::default();
        text.apply(&[Event::Partial(transcript("один"))]);
        text.apply(&[Event::Partial(transcript("один два"))]);
        assert_eq!((text.confirmed(), text.all().as_str()), ("", "один два"));
        text.apply(&[
            Event::Final(transcript("Один, два.")),
            Event::Partial(transcript("Три")),
        ]);
        assert_eq!(text.confirmed(), "Один, два.");
        assert_eq!(text.all(), "Один, два. Три");
        text.apply(&[Event::Final(transcript("Три."))]);
        assert_eq!(text.all(), "Один, два. Три.");
    }
}
