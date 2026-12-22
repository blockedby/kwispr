//! An uploaded recording as samples: 16-bit WAV is read here, everything else by ffmpeg.
//! Nothing is written to disk: ffmpeg reads the upload from memory.

use std::{
    ffi::OsStr,
    fs::File,
    io::{Read as _, Seek as _, Write as _},
    os::fd::FromRawFd as _,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const RATE: u32 = speech_core::SAMPLE_RATE;
/// Longer recordings are refused.
pub const MAX_SECONDS: usize = 30 * 60;
const MAX_SAMPLES: usize = MAX_SECONDS * RATE as usize;
const FFMPEG_LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    TooLong,
    Unreadable,
    NoFfmpeg,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLong => write!(
                f,
                "the recording is longer than {} minutes; send it in parts",
                MAX_SECONDS / 60
            ),
            Self::Unreadable => write!(f, "the file is not audio that can be read"),
            Self::NoFfmpeg => write!(
                f,
                "only 16-bit WAV can be read without ffmpeg; install ffmpeg for other formats"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Mono samples at the models' rate.
pub fn decode(bytes: &[u8]) -> Result<Vec<f32>, Error> {
    decode_with(bytes, OsStr::new("ffmpeg"))
}

pub fn decode_with(bytes: &[u8], ffmpeg: &OsStr) -> Result<Vec<f32>, Error> {
    let samples = match wav(bytes) {
        Some(result) => result?,
        None => convert(bytes, ffmpeg)?,
    };
    if samples.is_empty() {
        return Err(Error::Unreadable);
    }
    Ok(samples)
}

fn number(bytes: &[u8]) -> u32 {
    bytes.iter().rev().fold(0, |n, &b| n << 8 | u32::from(b))
}

/// `None` if this is not a 16-bit PCM WAV.
fn wav(bytes: &[u8]) -> Option<Result<Vec<f32>, Error>> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut rest = &bytes[12..];
    let mut format = None;
    while rest.len() >= 8 {
        let size = number(&rest[4..8]) as usize;
        let body = &rest[8..];
        if &rest[..4] == b"fmt " {
            let body = body.get(..size.min(body.len()))?;
            if body.len() < 16 {
                return None;
            }
            let tag = match number(&body[..2]) {
                // WAVE_FORMAT_EXTENSIBLE keeps the real one further on.
                0xfffe => number(body.get(24..26)?),
                tag => tag,
            };
            let channels = number(&body[2..4]) as usize;
            let rate = number(&body[4..8]);
            if tag != 1 || number(&body[14..16]) != 16 {
                return None;
            }
            if !(1..=32).contains(&channels) || !(4_000..=384_000).contains(&rate) {
                return Some(Err(Error::Unreadable));
            }
            format = Some((channels, rate));
        } else if &rest[..4] == b"data" {
            let (channels, rate) = format?;
            // A recorder writing to a pipe does not know the length.
            let data = if size == 0 || size == u32::MAX as usize {
                body
            } else if let Some(data) = body.get(..size) {
                data
            } else {
                // Cut short: not to be recognized as if it were whole.
                return Some(Err(Error::Unreadable));
            };
            let frames = data.len() / (2 * channels);
            if frames as u64 > MAX_SECONDS as u64 * u64::from(rate) {
                return Some(Err(Error::TooLong));
            }
            let mono = data
                .chunks_exact(2 * channels)
                .map(|frame| {
                    let sum: f32 = (frame.as_chunks::<2>().0.iter())
                        .map(|&s| f32::from(i16::from_le_bytes(s)))
                        .sum();
                    sum / (32768.0 * channels as f32)
                })
                .collect();
            return Some(Ok(resample(mono, rate)));
        }
        rest = rest.get(8 + size + (size & 1)..).unwrap_or_default();
    }
    Some(Err(Error::Unreadable))
}

/// A windowed sinc: enough not to fold high frequencies into speech.
fn resample(input: Vec<f32>, rate: u32) -> Vec<f32> {
    if rate == RATE {
        return input;
    }
    let step = f64::from(rate) / f64::from(RATE);
    let cutoff = (1.0 / step).min(1.0);
    let half = (8.0 / cutoff).ceil() as isize;
    let count = (input.len() as f64 / step) as usize;
    (0..count)
        .map(|i| {
            let at = i as f64 * step;
            let centre = at as isize;
            let (mut sum, mut weight) = (0.0, 0.0);
            for k in centre - half + 1..=centre + half {
                let x = at - k as f64;
                let t = std::f64::consts::PI * x * cutoff;
                let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                let window = 0.5 + 0.5 * (std::f64::consts::PI * x / half as f64).cos();
                let w = sinc * window;
                if let Some(&s) = usize::try_from(k).ok().and_then(|k| input.get(k)) {
                    sum += w * f64::from(s);
                }
                weight += w;
            }
            (sum / weight) as f32
        })
        .collect()
}

/// A file that exists only in memory and goes with its last handle.
fn in_memory(bytes: &[u8]) -> std::io::Result<File> {
    // SAFETY: the name is a C string; a returned descriptor is ours.
    let fd = unsafe { libc::memfd_create(c"kwispr-upload".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: just opened and owned by nobody else.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file)
}

fn convert(bytes: &[u8], ffmpeg: &OsStr) -> Result<Vec<f32>, Error> {
    let input = in_memory(bytes).map_err(|_| Error::Unreadable)?;
    let mut child = Command::new(ffmpeg)
        // Only the upload itself: a playlist inside it cannot name files or addresses.
        .args(["-v", "quiet", "-protocol_whitelist", "fd", "-i", "fd:"])
        .args(["-vn", "-ac", "1", "-ar", &RATE.to_string()])
        // One second more than allowed tells a long one from a full one.
        .args(["-t", &(MAX_SECONDS + 1).to_string()])
        .args(["-f", "f32le", "pipe:1"])
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NoFfmpeg,
            _ => Error::Unreadable,
        })?;
    let mut pipe = child.stdout.take().expect("stdout is piped");
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        pipe.read_to_end(&mut output).map(|_| output)
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < FFMPEG_LIMIT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let output = reader.join().ok().and_then(Result::ok);
    let (Some(status), Some(output)) = (status, output) else {
        return Err(Error::Unreadable);
    };
    if !status.success() {
        return Err(Error::Unreadable);
    }
    if output.len() / 4 > MAX_SAMPLES {
        return Err(Error::TooLong);
    }
    Ok(output
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| f32::from_le_bytes(b))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
        file.extend(channels.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * 2 * u32::from(channels)).to_le_bytes());
        file.extend((2 * channels).to_le_bytes());
        file.extend(b"\x10\0data");
        file.extend((samples.len() as u32 * 2).to_le_bytes());
        file.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        file
    }

    #[test]
    fn wav_needs_no_ffmpeg_whatever_its_rate_and_channels() {
        let none = OsStr::new("/nonexistent/ffmpeg");
        let stereo = wav(16_000, 2, &[16384, 0, -16384, 0]);
        assert_eq!(decode_with(&stereo, none), Ok(vec![0.25, -0.25]));
        let high = decode_with(&wav(48_000, 1, &[8192; 4800]), none).unwrap();
        assert_eq!(high.len(), 1600);
        assert!((high[800] - 0.25).abs() < 0.001, "{}", high[800]);
        assert_eq!(decode_with(b"OggS....", none), Err(Error::NoFfmpeg));
        let mut cut = wav(16_000, 1, &[1; 100]);
        cut.truncate(100);
        assert_eq!(decode_with(&cut, none), Err(Error::Unreadable));
    }

    #[test]
    fn a_long_recording_is_refused_and_not_cut() {
        let long = vec![0; (MAX_SECONDS + 1) * 4000];
        assert_eq!(decode(&wav(4000, 1, &long)), Err(Error::TooLong));
    }
}
