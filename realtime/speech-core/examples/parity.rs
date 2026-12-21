//! Dumps token ids, emission frames and the publication sequence as JSON lines, in the same
//! layout as a harness around the Java engine, so the two can be compared.
//!
//! parity MODEL_DIR PACKET_SAMPLES THREADS cpu|cuda file.wav... > rust.jsonl

mod common;

use serde_json::{json, Value};
use speech_core::gigaam::{self, Engine};
use speech_core::publication::{LedgerOutput, Publisher, TokenLedger};
use speech_core::{Device, Event, ModelDescription, StreamingSession};
use std::path::Path;

fn fnv(features: &[f32]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for value in features {
        for byte in value.to_bits().to_be_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

fn rows(packet: usize, events: Vec<Event>, out: &mut Vec<Value>) {
    for event in events {
        let (kind, t) = match event {
            Event::Partial(t) => ("P", t),
            Event::Final(t) => ("F", t),
        };
        let words: Vec<Value> = t
            .words
            .iter()
            .map(|w| json!([w.text, w.start_ms, w.end_ms]))
            .collect();
        let id = format!("{}:{}", t.segment.generation, t.segment.index);
        out.push(json!([
            packet, kind, id, t.start_ms, t.end_ms, t.text, words
        ]));
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, packet, threads, device, files @ ..] = args.as_slice() else {
        return Err("usage: parity MODEL_DIR PACKET THREADS cpu|cuda file.wav...".into());
    };
    let packet: usize = packet.parse()?;
    let description = ModelDescription {
        family: gigaam::FAMILY.into(),
        directory: model.into(),
        threads: threads.parse()?,
        device: if device == "cuda" {
            Device::Cuda {
                device_id: 0,
                all_networks: true,
            }
        } else {
            Device::Cpu
        },
        profile_prefix: None,
    };
    let mut engine = Engine::load(&description)?;
    let mut publisher = Publisher::new(Engine::load(&description)?);
    for (index, file) in files.iter().enumerate() {
        let pcm = common::read_wav(Path::new(file))?;
        engine.reset();
        if index > 0 {
            publisher.reset();
        }
        let mut emitted = Vec::new();
        let mut publication = Vec::new();
        for (p, chunk) in pcm.chunks(packet).enumerate() {
            let output = engine.accept(chunk, false)?;
            emitted.push(output.total_tokens_emitted);
            rows(p, publisher.push(chunk)?, &mut publication);
        }
        let LedgerOutput {
            text,
            tokens,
            frames,
            ..
        } = engine.accept(&[], true)?;
        rows(
            pcm.len().div_ceil(packet),
            publisher.finish()?,
            &mut publication,
        );
        println!(
            "{}",
            json!({
                "file": Path::new(file).file_name().and_then(|n| n.to_str()),
                "samples": pcm.len(),
                "features": fnv(&engine.debug_features(&pcm)),
                "tokens": tokens,
                "frames": frames,
                "emitted": emitted,
                "text": String::from_utf16(&text)?,
                "publication": publication,
                "loopRecoveries": publisher.loop_recoveries(),
            })
        );
    }
    Ok(())
}
