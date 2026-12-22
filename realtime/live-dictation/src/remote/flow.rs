//! Which request is under way, what is pasted for its answer and which recording is kept
//! for «Повторить». No window and no threads, so that all of it can be tested.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::Error;

struct Pending {
    id: u64,
    cancelled: Arc<AtomicBool>,
    /// The local recognizer's text of the same recording, cleaned; empty without the
    /// fallback switch.
    local: String,
    audio: Arc<Vec<f32>>,
    retry: bool,
}

/// What to do with an answer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// To be pasted; empty pastes nothing.
    pub text: String,
    /// Said once the local text is pasted.
    pub aside: Option<String>,
    /// Said when nothing is pasted.
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Requests {
    pending: Option<Pending>,
    /// A recording the API has given no text for; in memory only.
    failed: Option<Arc<Vec<f32>>>,
}

impl Requests {
    /// The returned flag stops the retries of the request.
    pub fn start(&mut self, id: u64, local: String, audio: Arc<Vec<f32>>) -> Arc<AtomicBool> {
        self.begin(id, local, audio, false)
    }

    fn begin(
        &mut self,
        id: u64,
        local: String,
        audio: Arc<Vec<f32>>,
        retry: bool,
    ) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.pending = Some(Pending {
            id,
            cancelled: cancelled.clone(),
            local,
            audio,
            retry,
        });
        cancelled
    }

    /// Sends the kept recording again, as dictation `id`.
    pub fn retry(&mut self, id: u64) -> Option<(Arc<Vec<f32>>, Arc<AtomicBool>)> {
        let audio = self.failed.clone()?;
        let cancelled = self.begin(id, String::new(), audio.clone(), true);
        Some((audio, cancelled))
    }

    pub fn can_retry(&self) -> bool {
        self.failed.is_some()
    }

    /// Dictation `id` is over without its answer.
    pub fn cancel(&mut self, id: u64) {
        if let Some(pending) = self.pending.take_if(|p| p.id == id) {
            pending.cancelled.store(true, Ordering::SeqCst);
        }
    }

    /// `None` for an answer nobody waits for. `fallback` is the switch, `no_model` that
    /// there was nothing to recognize with on this computer.
    pub fn answer(
        &mut self,
        id: u64,
        result: Result<String, Error>,
        fallback: bool,
        no_model: bool,
    ) -> Option<Outcome> {
        let pending = self.pending.take_if(|p| p.id == id)?;
        Some(match result {
            Ok(text) => {
                self.failed = None;
                Outcome {
                    text,
                    ..Outcome::default()
                }
            }
            Err(error) => {
                self.failed = Some(pending.audio);
                let again = "Запись можно повторить из трея.";
                if pending.local.trim().is_empty() {
                    // A repeated request has had its local text already.
                    let why = if pending.retry || !fallback {
                        ""
                    } else if no_model {
                        " Локальной модели нет."
                    } else {
                        " Локально ничего не распознано."
                    };
                    Outcome {
                        error: Some(format!("API: {error}.{why} {again}")),
                        ..Outcome::default()
                    }
                } else {
                    Outcome {
                        text: pending.local,
                        aside: Some(format!("Вставлено без API: {error}. {again}")),
                        error: None,
                    }
                }
            }
        })
    }
}
