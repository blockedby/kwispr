//! GigaAM-v4 RNNT streaming with 160 ms right context: a port of `GigaAmEngine.java`
//! (four ONNX graphs, e2e head). Audio and text are never written anywhere.

mod frontend;
mod metadata;

use crate::publication::{LedgerOutput, TokenLedger};
use crate::{Device, Error, ModelDescription, Result};
use frontend::{Frontend, FFT, HOP, MELS};
use metadata::{Metadata, Spec};
use ort::environment::Environment;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue, SessionOutputs};
use ort::value::Tensor;
use std::path::Path;
use std::sync::Mutex;

pub const FAMILY: &str = "gigaam-v4-rnnt";

const DIM: usize = 768;
const HIDDEN: usize = 320;
const CHUNK: usize = 16;
const MAX_PENDING_TOKENS: usize = 4096;

struct Graph {
    session: Session,
    spec: Spec,
}

type Inputs = Vec<SessionInputValue<'static>>;

impl Graph {
    fn run(&mut self, values: Inputs) -> Result<SessionOutputs<'_>> {
        if values.len() != self.spec.names.len() {
            return Err(Error::Runtime("tensor contract mismatch".into()));
        }
        let named: Vec<(&str, SessionInputValue<'static>)> = self
            .spec
            .names
            .iter()
            .map(String::as_str)
            .zip(values)
            .collect();
        self.session.run(named).map_err(runtime)
    }
}

fn runtime(error: impl std::fmt::Display) -> Error {
    Error::Runtime(error.to_string())
}

fn tensor<T>(shape: &[i64], data: Vec<T>) -> Result<SessionInputValue<'static>>
where
    T: ort::value::PrimitiveTensorElementType + std::fmt::Debug + Clone + 'static,
{
    Ok(Tensor::from_array((shape.to_vec(), data))
        .map_err(runtime)?
        .into())
}

fn scalar(value: i64) -> Result<SessionInputValue<'static>> {
    tensor(&[1], vec![value])
}

fn floats<'a>(outputs: &'a SessionOutputs<'_>, index: usize) -> Result<(&'a [i64], &'a [f32])> {
    let (shape, data) = outputs[index]
        .try_extract_tensor::<f32>()
        .map_err(runtime)?;
    Ok((shape, data))
}

fn number(outputs: &SessionOutputs<'_>, index: usize) -> Result<i64> {
    // Scalar outputs are int64 or int32 depending on the graph.
    if let Ok((_, data)) = outputs[index].try_extract_tensor::<i64>() {
        return Ok(data[0]);
    }
    let (_, data) = outputs[index]
        .try_extract_tensor::<i32>()
        .map_err(runtime)?;
    Ok(data[0].into())
}

fn zeros(spec: &Spec) -> Vec<Vec<f32>> {
    spec.shapes
        .iter()
        .map(|shape| vec![0.0; shape.iter().product::<i64>() as usize])
        .collect()
}

/// ONNX Runtime allows one environment per process and cannot recreate a dropped one.
fn environment() -> Result<&'static Environment> {
    static ENVIRONMENT: Mutex<Option<&'static Environment>> = Mutex::new(None);
    let mut slot = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(environment) = *slot {
        return Ok(environment);
    }
    let environment = ort::init()
        .with_telemetry(false)
        .build()
        .map_err(|e| Error::Model(e.to_string()))?;
    Ok(*slot.insert(Box::leak(Box::new(environment))))
}

pub(crate) fn open(
    path: &Path,
    threads: usize,
    cuda: Option<i32>,
    profile: Option<std::path::PathBuf>,
) -> Result<Session> {
    let model = |e: &dyn std::fmt::Display| Error::Model(format!("{}: {e}", path.display()));
    macro_rules! step {
        ($e:expr) => {
            $e.map_err(|e| model(&e))?
        };
    }
    let mut builder = step!(Session::builder(environment()?));
    builder = step!(builder.with_intra_threads(threads));
    builder = step!(builder.with_inter_threads(1));
    builder = step!(builder.with_optimization_level(GraphOptimizationLevel::All));
    builder = step!(builder.with_config_entry("session.intra_op.allow_spinning", "0"));
    if let Some(prefix) = profile {
        builder = step!(builder.with_profiling(prefix));
    }
    if let Some(device_id) = cuda {
        #[cfg(feature = "cuda")]
        {
            let provider = ort::ep::CUDA::default()
                .with_device_id(device_id)
                .build()
                .error_on_failure();
            builder = step!(builder.with_execution_providers([provider]));
        }
        #[cfg(not(feature = "cuda"))]
        {
            let _ = device_id;
            return Err(Error::Model("built without the `cuda` feature".into()));
        }
    }
    Ok(step!(builder.commit_from_file(path)))
}

/// One GigaAM stream: native caches, mel tail and an acknowledged token ledger.
pub struct Engine {
    front: Graph,
    encoder: Graph,
    decoder: Graph,
    joint: Graph,
    frontend: Frontend,
    pieces: Vec<(String, i32)>,
    wave: Vec<f32>,
    pending: Vec<[f32; MELS]>,
    front_state: Vec<Vec<f32>>,
    encoder_state: Vec<Vec<f32>>,
    position: i64,
    cache_valid: i64,
    previous: Option<u32>,
    frame_offset: u64,
    h: Vec<f32>,
    c: Vec<f32>,
    /// Decoder output, hidden and cell for `previous`, computed lazily.
    prediction: Option<(Vec<f32>, Vec<f32>, Vec<f32>)>,
    tokens: Vec<u32>,
    token_frames: Vec<u64>,
    finished: bool,
    strip_initial_space: bool,
    emitted_tokens: u64,
}

impl Engine {
    pub fn load(description: &ModelDescription) -> Result<Self> {
        let threads = description.threads;
        if !(1..=8).contains(&threads) {
            return Err(Error::Model("threads must be 1..8".into()));
        }
        let directory = &description.directory;
        let metadata = Metadata::read(&directory.join("gigaam-mobile.bin"))?;
        let (main_cuda, small_cuda) = match description.device {
            Device::Cpu => (None, None),
            Device::Cuda {
                device_id,
                all_networks,
            } => (Some(device_id), all_networks.then_some(device_id)),
        };
        let graph = |name: &str, spec: Spec, threads, cuda| -> Result<Graph> {
            let profile = description.profile_prefix.as_ref().map(|prefix| {
                let mut path = prefix.clone().into_os_string();
                path.push(format!("-{name}"));
                path.into()
            });
            let session = open(&directory.join(&spec.file), threads, cuda, profile)?;
            Ok(Graph { session, spec })
        };
        let [front, encoder, decoder, joint] = metadata.specs;
        let mut engine = Self {
            front: graph("front", front, 1, small_cuda)?,
            encoder: graph("encoder", encoder, threads, main_cuda)?,
            decoder: graph("decoder", decoder, 1, small_cuda)?,
            joint: graph("joint", joint, 1, small_cuda)?,
            frontend: Frontend::new(metadata.window, metadata.bank),
            pieces: metadata.pieces,
            wave: Vec::new(),
            pending: Vec::new(),
            front_state: Vec::new(),
            encoder_state: Vec::new(),
            position: 0,
            cache_valid: 0,
            previous: None,
            frame_offset: 0,
            h: Vec::new(),
            c: Vec::new(),
            prediction: None,
            tokens: Vec::new(),
            token_frames: Vec::new(),
            finished: false,
            strip_initial_space: true,
            emitted_tokens: 0,
        };
        TokenLedger::reset(&mut engine);
        Ok(engine)
    }

    /// Log-mel features of a whole buffer, row major `[64, frames]`; for parity checks.
    pub fn debug_features(&mut self, pcm: &[f32]) -> Vec<f32> {
        let n = if pcm.len() < FFT {
            0
        } else {
            (pcm.len() - FFT) / HOP + 1
        };
        let mut out = vec![0.0; MELS * n];
        for t in 0..n {
            let features = self.frontend.mel(&pcm[t * HOP..]);
            for m in 0..MELS {
                out[m * n + t] = features[m];
            }
        }
        out
    }

    fn encode(&mut self, count: usize) -> Result<()> {
        let physical = count.div_ceil(CHUNK) * CHUNK;
        let mut mel = vec![0.0f32; MELS * physical];
        for (t, frame) in self.pending.drain(..count).enumerate() {
            for m in 0..MELS {
                mel[m * physical + t] = frame[m];
            }
        }
        let mut values = vec![
            tensor(&[1, MELS as i64, physical as i64], mel)?,
            scalar(count as i64)?,
        ];
        for (state, shape) in self.front_state.iter().zip(&self.front.spec.shapes) {
            values.push(tensor(shape, state.clone())?);
        }
        let (mut values, valid) = {
            let outputs = self.front.run(values)?;
            let (shape, features) = floats(&outputs, 0)?;
            let valid = number(&outputs, 1)?;
            for (i, state) in self.front_state.iter_mut().enumerate() {
                state.clear();
                state.extend_from_slice(floats(&outputs, i + 2)?.1);
            }
            (vec![tensor(shape, features.to_vec())?], valid)
        };
        for scalar_value in [valid, 4, self.position, self.cache_valid] {
            values.push(scalar(scalar_value)?);
        }
        for (state, shape) in self.encoder_state.iter().zip(&self.encoder.spec.shapes) {
            values.push(tensor(shape, state.clone())?);
        }
        let (signal, frames, length) = {
            let outputs = self.encoder.run(values)?;
            let (shape, signal) = floats(&outputs, 0)?;
            let (frames, signal) = (shape[2] as usize, signal.to_vec());
            let length = number(&outputs, 1)? as usize;
            self.position = number(&outputs, 2)?;
            self.cache_valid = number(&outputs, 3)?;
            for (i, state) in self.encoder_state.iter_mut().enumerate() {
                state.clear();
                state.extend_from_slice(floats(&outputs, i + 4)?.1);
            }
            (signal, frames, length)
        };
        self.decode(&signal, frames, length)
    }

    fn predict(&mut self) -> Result<(Vec<f32>, Vec<f32>, Vec<f32>)> {
        // The blank id (vocabulary size) starts a stream.
        let label = self.previous.map_or(self.pieces.len() as i64, i64::from);
        let values = vec![
            tensor(&[1, 1], vec![label])?,
            tensor(&[1, 1, HIDDEN as i64], self.h.clone())?,
            tensor(&[1, 1, HIDDEN as i64], self.c.clone())?,
        ];
        let outputs = self.decoder.run(values)?;
        Ok((
            floats(&outputs, 0)?.1.to_vec(),
            floats(&outputs, 1)?.1.to_vec(),
            floats(&outputs, 2)?.1.to_vec(),
        ))
    }

    fn decode(&mut self, encoded: &[f32], physical: usize, valid: usize) -> Result<()> {
        let blank = self.pieces.len();
        let (mut t, mut repeats) = (0, 0);
        while t < valid {
            let prediction = match self.prediction.take() {
                Some(prediction) => prediction,
                None => self.predict()?,
            };
            // Same greedy result as upstream's 8-frame blank skip, one frame per joint call.
            let frame: Vec<f32> = (0..DIM).map(|d| encoded[d * physical + t]).collect();
            let values = vec![
                tensor(&[1, DIM as i64, 1], frame)?,
                tensor(&[1, HIDDEN as i64, 1], prediction.0.clone())?,
            ];
            let label = {
                let outputs = self.joint.run(values)?;
                let logits = floats(&outputs, 0)?.1;
                let mut label = 0;
                for k in 1..logits.len() {
                    if logits[k] > logits[label] {
                        label = k;
                    }
                }
                label
            };
            if label == blank {
                self.prediction = Some(prediction);
                t += 1;
                repeats = 0;
            } else {
                if self.tokens.len() >= MAX_PENDING_TOKENS {
                    return Err(Error::Runtime(
                        "unacknowledged text exceeded the bounded ledger".into(),
                    ));
                }
                self.tokens.push(label as u32);
                self.token_frames.push(self.frame_offset + t as u64);
                self.emitted_tokens += 1;
                self.previous = Some(label as u32);
                (_, self.h, self.c) = prediction;
                repeats += 1;
                if repeats >= 10 {
                    t += 1;
                    repeats = 0;
                }
            }
        }
        self.frame_offset += valid as u64;
        Ok(())
    }

    /// Returns the text, per-token end offsets and whether any piece had characters.
    fn decoded(&self, ids: &[u32]) -> (Vec<u16>, Vec<usize>, bool) {
        let mut text = Vec::new();
        let mut ends = Vec::with_capacity(ids.len());
        let (mut first, mut had_characters) = (self.strip_initial_space, false);
        for &id in ids {
            let (piece, kind) = &self.pieces[id as usize];
            let mut piece = match kind {
                1 => String::new(),
                2 => " \u{2047} ".to_owned(),
                _ => piece.replace('\u{2581}', " "),
            };
            if !piece.is_empty() {
                had_characters = true;
                if first {
                    first = false;
                    if piece.starts_with(' ') {
                        piece.remove(0);
                    }
                }
                text.extend(piece.encode_utf16());
            }
            ends.push(text.len());
        }
        (text, ends, had_characters)
    }
}

impl TokenLedger for Engine {
    fn frame_ms(&self) -> u64 {
        40
    }

    fn max_segment_frames(&self) -> u64 {
        125
    }

    fn accept(&mut self, pcm: &[f32], last: bool) -> Result<LedgerOutput> {
        if self.finished {
            return Err(Error::Finished);
        }
        self.wave.extend_from_slice(pcm);
        // Buffers shorter than the FFT cannot form a frame.
        let frames = if self.wave.len() < FFT {
            0
        } else {
            (self.wave.len() - FFT) / HOP + 1
        };
        for t in 0..frames {
            let features = self.frontend.mel(&self.wave[t * HOP..]);
            self.pending.push(features);
        }
        self.wave.drain(..frames * HOP);
        let count = if last {
            self.pending.len()
        } else {
            self.pending.len() / CHUNK * CHUNK
        };
        if count > 0 {
            self.encode(count)?;
        }
        if last {
            self.finished = true;
        }
        let (text, token_end_chars, _) = self.decoded(&self.tokens);
        Ok(LedgerOutput {
            text,
            tokens: self.tokens.clone(),
            frames: self.token_frames.clone(),
            token_end_chars,
            total_tokens_emitted: self.emitted_tokens,
        })
    }

    /// Acoustic and RNNT state and the absolute frame clock are untouched.
    fn acknowledge_prefix(&mut self, count: usize) -> usize {
        if count == 0 {
            return 0;
        }
        let (removed, _, had_characters) = self.decoded(&self.tokens[..count]);
        if had_characters {
            self.strip_initial_space = false;
        }
        self.tokens.drain(..count);
        self.token_frames.drain(..count);
        removed.len()
    }

    fn reset(&mut self) {
        self.wave.clear();
        self.pending.clear();
        self.front_state = zeros(&self.front.spec);
        self.encoder_state = zeros(&self.encoder.spec);
        self.position = 0;
        self.cache_valid = 0;
        self.previous = None;
        self.frame_offset = 0;
        self.h = vec![0.0; HIDDEN];
        self.c = vec![0.0; HIDDEN];
        self.prediction = None;
        self.tokens.clear();
        self.token_frames.clear();
        self.finished = false;
        self.strip_initial_space = true;
        self.emitted_tokens = 0;
    }
}
