//! Reader for `gigaam-mobile.bin` (big-endian, written for Java's `DataInputStream`).

use super::frontend::{BINS, FFT, MELS};
use crate::{Error, Result};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

pub(super) struct Spec {
    pub file: String,
    pub names: Vec<String>,
    /// Shapes of the recurrent state tensors.
    pub shapes: Vec<Vec<i64>>,
}

pub(super) struct Metadata {
    pub window: Vec<f32>,
    pub bank: Vec<f32>,
    /// Vocabulary piece and SentencePiece type.
    pub pieces: Vec<(String, i32)>,
    /// Frontend, encoder, decoder, joint.
    pub specs: [Spec; 4],
}

struct Reader<R>(R);

fn invalid(what: &str) -> Error {
    Error::Model(format!("gigaam-mobile.bin: {what}"))
}

impl<R: Read> Reader<R> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.0
            .read_exact(&mut bytes)
            .map_err(|_| invalid("truncated"))?;
        Ok(bytes)
    }

    fn int(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.bytes()?))
    }

    fn count(&mut self, limit: usize) -> Result<usize> {
        usize::try_from(self.int()?)
            .ok()
            .filter(|&n| n <= limit)
            .ok_or_else(|| invalid("invalid length"))
    }

    fn string(&mut self) -> Result<String> {
        let mut bytes = vec![0; self.count(65_536)?];
        self.0
            .read_exact(&mut bytes)
            .map_err(|_| invalid("truncated"))?;
        String::from_utf8(bytes).map_err(|_| invalid("string is not UTF-8"))
    }

    fn floats(&mut self) -> Result<Vec<f32>> {
        (0..self.count(1_000_000)?)
            .map(|_| Ok(f32::from_be_bytes(self.bytes()?)))
            .collect()
    }

    fn spec(&mut self, states: bool) -> Result<Spec> {
        let file = self.string()?;
        let names = (0..self.count(1024)?)
            .map(|_| self.string())
            .collect::<Result<_>>()?;
        let shapes = (0..if states { self.count(1024)? } else { 0 })
            .map(|_| {
                (0..self.count(16)?)
                    .map(|_| Ok(i64::from(self.int()?)))
                    .collect()
            })
            .collect::<Result<_>>()?;
        Ok(Spec {
            file,
            names,
            shapes,
        })
    }
}

impl Metadata {
    pub fn read(path: &Path) -> Result<Self> {
        let file =
            File::open(path).map_err(|e| Error::Model(format!("{}: {e}", path.display())))?;
        let mut r = Reader(BufReader::new(file));
        if r.int()? != 0x4749_4734 || r.int()? != 1 {
            return Err(invalid("unsupported version"));
        }
        let window = r.floats()?;
        let bank = r.floats()?;
        if window.len() != FFT || bank.len() != BINS * MELS {
            return Err(invalid("invalid frontend constants"));
        }
        let pieces = (0..r.count(65_536)?)
            .map(|_| Ok((r.string()?, r.int()?)))
            .collect::<Result<Vec<_>>>()?;
        if pieces.len() != 1024 {
            return Err(invalid("unexpected vocabulary"));
        }
        if pieces.iter().any(|(_, kind)| *kind == 3) {
            return Err(invalid("byte fallback tokens are not supported"));
        }
        let specs = [r.spec(true)?, r.spec(true)?, r.spec(false)?, r.spec(false)?];
        Ok(Self {
            window,
            bank,
            pieces,
            specs,
        })
    }
}
