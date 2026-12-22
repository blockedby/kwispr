//! `--wav`: the recognition and cleanup pipeline on a file instead of a microphone.

use std::{
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use crate::{
    config::Config,
    models::{self, catalog::Catalog},
    recognizer::{Output, Recognizer, loader},
    words::Vocabulary,
};

/// What `parec` delivers at once: 20 ms.
const CHUNK: usize = 320;

/// Mono 16 kHz PCM16 RIFF.
fn read(path: &Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = || format!("{}: expected a mono 16 kHz PCM16 WAV", path.display());
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad());
    }
    let (mut rest, mut format) = (&bytes[12..], false);
    while rest.len() >= 8 {
        let size = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]) as usize;
        let body = rest.get(8..8 + size).ok_or_else(bad)?;
        if &rest[..4] == b"fmt " {
            // PCM, one channel, 16000 Hz, 16 bits.
            format = size >= 16
                && body[..8] == [1, 0, 1, 0, 0x80, 0x3e, 0, 0]
                && body[14..16] == [16, 0];
        } else if &rest[..4] == b"data" && format {
            return Ok(body
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0)
                .collect());
        }
        rest = rest.get(8 + size + (size & 1)..).unwrap_or_default();
    }
    Err(bad())
}

/// Prints `raw<TAB>text` and `text<TAB>cleaned` for each file.
pub fn run(config: &Config, model: &str, files: &[String], full_speed: bool) -> Result<(), String> {
    let catalog = Catalog::load();
    let model = catalog
        .get(model)
        .ok_or_else(|| format!("unknown model {model}"))?;
    let (sender, results) = mpsc::channel();
    let load = loader(config.engine(), config.ort_library.clone());
    let recognizer = Recognizer::spawn(load, move |output| {
        let _ = sender.send(output);
    });
    recognizer.switch(models::spec(config, &models::store_of(config), model));
    let vocabulary = Vocabulary::new(config);
    let started = Instant::now();
    loop {
        match results.recv().map_err(|e| e.to_string())? {
            Output::Ready { .. } => break,
            Output::LoadFailed { message, .. } => return Err(message),
            _ => {}
        }
    }
    eprintln!("model ready in {} ms", started.elapsed().as_millis());
    for (id, file) in (1..).zip(files) {
        let audio = read(Path::new(file))?;
        let started = Instant::now();
        recognizer.start(id);
        for (i, chunk) in audio.chunks(CHUNK).enumerate() {
            if !full_speed {
                let due = Duration::from_millis(20 * (i as u64 + 1));
                std::thread::sleep(due.saturating_sub(started.elapsed()));
            }
            recognizer.audio(id, chunk.to_vec());
        }
        let released = Instant::now();
        recognizer.finish(id);
        loop {
            match results.recv().map_err(|e| e.to_string())? {
                Output::Done { text, .. } => {
                    let raw = text.all();
                    println!("raw\t{raw}");
                    println!("text\t{}", vocabulary.apply(&raw));
                    eprintln!(
                        "{file}: audio {:.2} s, done {} ms after the last sample",
                        audio.len() as f64 / 16_000.0,
                        released.elapsed().as_millis()
                    );
                    break;
                }
                Output::Failed { failure, .. } => return Err(format!("{file}: {failure:?}")),
                _ => {}
            }
        }
    }
    Ok(())
}
