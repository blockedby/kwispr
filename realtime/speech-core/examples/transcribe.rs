//! WAV in, captions and a timing report out.
//!
//! ORT_DYLIB_PATH=/path/libonnxruntime.so cargo run --release --example transcribe -- \
//!     --model DIR [--threads N] [--device cpu|cuda|cuda-main] [--packet SAMPLES]
//!     [--warmup N] [--profile PREFIX] [--quiet] file.wav...

mod common;

use serde_json::json;
use speech_core::{create_session, gigaam, Device, Event, ModelDescription};
use std::path::PathBuf;
use std::time::Instant;

const USAGE: &str = "usage: transcribe --model DIR [--threads N] [--device cpu|cuda|cuda-main] \
[--packet SAMPLES] [--warmup N] [--profile PREFIX] [--quiet] file.wav...";

fn print(events: &[Event]) {
    for event in events {
        let (kind, t) = match event {
            Event::Partial(t) => ("partial", t),
            Event::Final(t) => ("final  ", t),
        };
        println!(
            "{kind} {}:{} [{:>6}..{:>6} ms] {}",
            t.segment.generation, t.segment.index, t.start_ms, t.end_ms, t.text
        );
    }
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1e3
}

/// Nearest-rank percentiles.
fn summary(mut values: Vec<f64>) -> serde_json::Value {
    values.sort_by(f64::total_cmp);
    let at = |q: f64| {
        let rank = ((values.len() as f64 * q).ceil() as usize).max(1);
        values.get(rank - 1).map(|v| (v * 1000.0).round() / 1000.0)
    };
    json!({"n": values.len(), "p50": at(0.50), "p95": at(0.95), "max": at(1.0)})
}

fn memory_mb(key: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with(key))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut description = ModelDescription {
        family: gigaam::FAMILY.into(),
        directory: PathBuf::new(),
        threads: 2,
        device: Device::Cpu,
        profile_prefix: None,
    };
    let (mut packet, mut warmup, mut quiet) = (2560, 10, false);
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(USAGE);
        match arg.as_str() {
            "--model" => description.directory = value()?.into(),
            "--threads" => description.threads = value()?.parse()?,
            "--device" => {
                description.device = match value()?.as_str() {
                    "cpu" => Device::Cpu,
                    "cuda" => Device::Cuda {
                        device_id: 0,
                        all_networks: true,
                    },
                    "cuda-main" => Device::Cuda {
                        device_id: 0,
                        all_networks: false,
                    },
                    _ => return Err(USAGE.into()),
                }
            }
            "--packet" => packet = value()?.parse()?,
            "--warmup" => warmup = value()?.parse()?,
            "--profile" => description.profile_prefix = Some(value()?.into()),
            "--quiet" => quiet = true,
            _ if arg.starts_with('-') => return Err(USAGE.into()),
            _ => files.push(PathBuf::from(arg)),
        }
    }
    if files.is_empty() || description.directory.as_os_str().is_empty() || packet == 0 {
        return Err(USAGE.into());
    }
    let audio = files
        .iter()
        .map(|f| common::read_wav(f))
        .collect::<Result<Vec<_>, _>>()?;

    let started = Instant::now();
    let mut session = create_session(&description)?;
    let load_ms = ms(started);
    let rss_loaded = memory_mb("VmRSS");

    let (mut warm, mut pushes, mut finishes) = (Vec::new(), Vec::new(), Vec::new());
    let mut busy_ms = 0.0;
    for (index, pcm) in audio.iter().enumerate() {
        if index > 0 {
            session.reset();
        }
        if !quiet {
            println!("== {}", files[index].display());
        }
        for chunk in pcm.chunks(packet) {
            let started = Instant::now();
            let events = session.push(chunk)?;
            let elapsed = ms(started);
            busy_ms += elapsed;
            if warm.len() < warmup {
                warm.push(elapsed);
            } else if chunk.len() == packet {
                pushes.push(elapsed);
            }
            if !quiet {
                print(&events);
            }
        }
        let started = Instant::now();
        let events = session.finish()?;
        finishes.push(ms(started));
        busy_ms += finishes[finishes.len() - 1];
        if !quiet {
            print(&events);
        }
    }
    let audio_s = audio.iter().map(Vec::len).sum::<usize>() as f64 / 16_000.0;
    println!(
        "{}",
        json!({
            "device": format!("{:?}", description.device),
            "threads": description.threads,
            "packet_samples": packet,
            "files": files.len(),
            "audio_s": audio_s,
            "load_ms": load_ms.round(),
            "warmup_push_ms": summary(warm),
            "push_ms": summary(pushes),
            "finish_ms": summary(finishes),
            "rtf": busy_ms / (audio_s * 1e3),
            "rss_after_load_mb": rss_loaded,
            "peak_rss_mb": memory_mb("VmHWM"),
        })
    );
    Ok(())
}
