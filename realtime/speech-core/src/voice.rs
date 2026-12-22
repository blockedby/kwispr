//! A voice print: ReDimNet2-B3 (VoxCeleb2, MIT) as a self-contained ONNX graph that takes
//! 16 kHz mono audio and gives 192 numbers, through the ONNX Runtime of GigaAM.

use std::path::Path;

use ort::{session::Session, value::Tensor};

use crate::{gigaam, Error, Result, SAMPLE_RATE};

/// Shorter speech says too little about who speaks.
pub const MIN_SAMPLES: usize = SAMPLE_RATE as usize * 3 / 2;
pub const DIMENSIONS: usize = 192;

pub struct VoiceModel(Session);

impl VoiceModel {
    /// Always on the processor: it is a small model and a few stretches of a file.
    pub fn load(path: &Path, threads: usize) -> Result<Self> {
        gigaam::open(path, threads, None, None).map(Self)
    }

    /// The print of one person's speech, of length 1.
    pub fn embed(&mut self, samples: &[f32]) -> Result<Vec<f32>> {
        if samples.len() < MIN_SAMPLES || !samples.iter().all(|s| s.is_finite()) {
            return Err(Error::InvalidInput("too little speech for a voice".into()));
        }
        let failed = |e: &dyn std::fmt::Display| Error::Runtime(e.to_string());
        let audio = Tensor::from_array((vec![1, samples.len() as i64], samples.to_vec()))
            .map_err(|e| failed(&e))?;
        let outputs = self.0.run(ort::inputs![audio]).map_err(|e| failed(&e))?;
        let (_, raw) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| failed(&e))?;
        let norm = raw.iter().map(|v| v * v).sum::<f32>().sqrt();
        if raw.len() != DIMENSIONS || !norm.is_normal() {
            return Err(Error::Runtime("not a voice print".into()));
        }
        Ok(raw.iter().map(|v| v / norm).collect())
    }
}
