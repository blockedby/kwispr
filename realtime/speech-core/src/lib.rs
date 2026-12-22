//! Streaming speech recognition: push 16 kHz mono audio, receive caption events.
//!
//! [`StreamingSession`] is model independent. [`publication`] holds the rules that turn a
//! growing token ledger into partial and final captions; [`gigaam`] is the first model.
//! `cpp` (feature `transcribe-cpp`) runs GGUF models through transcribe.cpp; [`remote`] runs
//! them in a child process, so the caller links none of its native libraries.

#[cfg(feature = "transcribe-cpp")]
pub mod cpp;
pub mod device;
pub mod gigaam;
pub mod publication;
pub mod remote;
pub mod voice;
pub mod wire;

use std::path::PathBuf;

/// The only input rate sessions accept.
pub const SAMPLE_RATE: u32 = 16_000;

/// The stretch whose loudness is compared when looking for a place to cut: 100 ms.
const CUT_WINDOW: usize = SAMPLE_RATE as usize / 10;

/// Approximate interval of one emitted word, derived from token emission frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// A stretch in which one speaker talks. Stretches of different speakers may overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    /// Stays the same person through the whole recording.
    pub speaker: u32,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Identifies a caption across revisions. `generation` grows on every reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SegmentId {
    pub generation: u32,
    pub index: u32,
}

/// Times are relative to the first sample pushed after creation or reset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    pub segment: SegmentId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// Bytes at the start of a partial `text` that later revisions will keep; 0 if unknown.
    pub stable_len: usize,
    pub words: Vec<Word>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Replaces any earlier partial with the same segment id.
    Partial(Transcript),
    /// Last revision of the segment.
    Final(Transcript),
}

#[derive(Debug)]
pub enum Error {
    /// The caller passed something unusable; the session is unchanged.
    InvalidInput(String),
    /// `push` after `finish` without `reset`.
    Finished,
    /// Model files or description are unusable.
    Model(String),
    /// Inference failed; `reset` before reuse.
    Runtime(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::InvalidInput(m) => write!(f, "invalid input: {m}"),
            Error::Finished => write!(f, "stream already finished; reset the session"),
            Error::Model(m) => write!(f, "model: {m}"),
            Error::Runtime(m) => write!(f, "inference: {m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// One serialized recognition stream.
pub trait StreamingSession: Send {
    /// Feeds the next contiguous mono samples at [`SAMPLE_RATE`], any length.
    fn push(&mut self, samples: &[f32]) -> Result<Vec<Event>>;
    /// Flushes the tail (the key was released). Further calls return nothing until `reset`.
    fn finish(&mut self) -> Result<Vec<Event>>;
    /// Drops all stream state; loaded model weights stay.
    fn reset(&mut self);
    /// `false` for models that only recognize in `finish`: `push` yields nothing.
    fn live(&self) -> bool {
        true
    }
    /// Why the model is not on the device it was asked for, in the user's words.
    fn note(&self) -> Option<&str> {
        None
    }
    /// The compute device of the model, when the session can tell.
    fn device(&self) -> Option<&device::Info> {
        None
    }
}

/// How far back from a limit a quiet place to cut is looked for.
const SEEK: usize = 5 * SAMPLE_RATE as usize;

/// Splits audio longer than `limit` samples at the quietest window before each boundary.
pub fn pieces(samples: &[f32], limit: usize) -> Vec<&[f32]> {
    let mut rest = samples;
    let mut pieces = Vec::new();
    while limit > 0 && rest.len() > limit {
        let from = limit.saturating_sub(SEEK.min(limit / 2));
        let energy = |at: &usize| {
            let window = &rest[*at..(*at + CUT_WINDOW).min(limit)];
            window.iter().map(|s| s * s).sum::<f32>() / window.len() as f32
        };
        let cut = (from..limit)
            .step_by(CUT_WINDOW)
            .min_by(|a, b| energy(a).total_cmp(&energy(b)))
            .map_or(limit, |at| (at + CUT_WINDOW / 2).min(limit));
        pieces.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    pieces.push(rest);
    pieces
}

/// Where inference runs. CUDA needs the `cuda` cargo feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Device {
    #[default]
    Cpu,
    Cuda {
        device_id: i32,
        /// `false` keeps the small helper networks on CPU and offloads only the main one.
        all_networks: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ModelDescription {
    /// Model family, for example [`gigaam::FAMILY`].
    pub family: String,
    pub directory: PathBuf,
    /// CPU threads for the main network.
    pub threads: usize,
    pub device: Device,
    /// If set, ONNX Runtime writes node-level profiles with this file prefix.
    pub profile_prefix: Option<PathBuf>,
}

/// Loads the described model and returns a fresh stream.
pub fn create_session(description: &ModelDescription) -> Result<Box<dyn StreamingSession>> {
    match description.family.as_str() {
        gigaam::FAMILY => Ok(Box::new(publication::Publisher::new(gigaam::Engine::load(
            description,
        )?))),
        other => Err(Error::Model(format!("unknown model family {other:?}"))),
    }
}
