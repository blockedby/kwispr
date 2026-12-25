//! The frames between [`crate::remote`] and the `kwispr-engine` process: one byte of kind,
//! a little-endian `u32` length, the payload. Strings are UTF-8.

use std::io::{self, Read, Write};

use crate::{Event, SegmentId, Transcript, Turn, Word};

pub const LOAD: u8 = b'L';
/// The live GigaAM-v4 on CUDA; see [`LoadGigaam`].
pub const LOAD_GIGAAM: u8 = b'G';
/// A diarization model; the payload is a [`Load`]. `PUSH`, `FINISH` and `RESET` then go to
/// it: a push is answered with nothing, the finish with [`encode_turns`].
pub const LOAD_DIARIZER: u8 = b'D';
pub const PUSH: u8 = b'P';
pub const FINISH: u8 = b'F';
pub const RESET: u8 = b'R';
pub const OK: u8 = b'O';
pub const NO_MEMORY: u8 = b'M';
pub const FAILED: u8 = b'E';

/// An hour of audio is 230 MB; nothing legitimate is longer.
const LIMIT: usize = 256 << 20;

pub fn write(to: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    let length = u32::try_from(payload.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    to.write_all(&[kind])?;
    to.write_all(&length.to_le_bytes())?;
    to.write_all(payload)?;
    to.flush()
}

pub fn read(from: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 5];
    from.read_exact(&mut head)?;
    let length = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if length > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut payload = vec![0; length];
    from.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

/// What the engine is asked to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Load {
    pub model: String,
    /// The language as the model spells it, or empty to let it decide.
    pub language: String,
    /// Recognize while audio arrives.
    pub live: bool,
    /// Device memory the model is expected to take, in MiB; 0 skips the check.
    pub memory_mib: u32,
    /// The wanted device, as [`crate::device::Choice::encode`] writes it.
    pub device: String,
}

impl Load {
    pub fn encode(&self) -> Vec<u8> {
        format!(
            "{}\0{}\0{}\0{}\0{}",
            self.model, self.language, self.live as u8, self.memory_mib, self.device
        )
        .into_bytes()
    }

    pub fn decode(payload: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(payload).ok()?;
        let mut fields = text.split('\0');
        Some(Self {
            model: fields.next()?.into(),
            language: fields.next()?.into(),
            live: fields.next()? == "1",
            memory_mib: fields.next()?.parse().ok()?,
            device: fields.next().unwrap_or_default().into(),
        })
    }
}

/// GigaAM-v4 on the first CUDA device the engine is allowed to see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadGigaam {
    pub directory: String,
    pub threads: usize,
}

impl LoadGigaam {
    pub fn encode(&self) -> Vec<u8> {
        format!("{}\0{}", self.directory, self.threads).into_bytes()
    }

    pub fn decode(payload: &[u8]) -> Option<Self> {
        let (directory, threads) = std::str::from_utf8(payload).ok()?.split_once('\0')?;
        Some(Self {
            directory: directory.into(),
            threads: threads.parse().ok()?,
        })
    }
}

/// Word timings travel with final captions only; partial ones have no use for them.
pub fn encode_events(events: &[Event]) -> Vec<u8> {
    let mut out = Vec::new();
    for event in events {
        let (kind, t) = match event {
            Event::Partial(t) => (0u8, t),
            Event::Final(t) => (1u8, t),
        };
        out.push(kind);
        for value in [
            t.segment.generation,
            t.segment.index,
            t.stable_len as u32,
            t.text.len() as u32,
        ] {
            out.extend(value.to_le_bytes());
        }
        out.extend(t.start_ms.to_le_bytes());
        out.extend(t.end_ms.to_le_bytes());
        out.extend(t.text.as_bytes());
        let words = if kind == 1 { &t.words[..] } else { &[] };
        out.extend((words.len() as u32).to_le_bytes());
        for w in words {
            out.extend(w.start_ms.to_le_bytes());
            out.extend(w.end_ms.to_le_bytes());
            out.extend((w.text.len() as u32).to_le_bytes());
            out.extend(w.text.as_bytes());
        }
    }
    out
}

pub fn decode_events(mut payload: &[u8]) -> Option<Vec<Event>> {
    fn take<'a>(from: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
        let (head, tail) = from.split_at_checked(count)?;
        *from = tail;
        Some(head)
    }
    let word = |from: &mut &[u8]| Some(u32::from_le_bytes(take(from, 4)?.try_into().ok()?));
    let long = |from: &mut &[u8]| Some(u64::from_le_bytes(take(from, 8)?.try_into().ok()?));
    let mut events = Vec::new();
    while !payload.is_empty() {
        let kind = take(&mut payload, 1)?[0];
        let (generation, index) = (word(&mut payload)?, word(&mut payload)?);
        let (stable, length) = (word(&mut payload)?, word(&mut payload)?);
        let (start_ms, end_ms) = (long(&mut payload)?, long(&mut payload)?);
        let text = String::from_utf8(take(&mut payload, length as usize)?.to_vec()).ok()?;
        let mut words = Vec::new();
        for _ in 0..word(&mut payload)? {
            let (start_ms, end_ms) = (long(&mut payload)?, long(&mut payload)?);
            let length = word(&mut payload)? as usize;
            words.push(Word {
                text: String::from_utf8(take(&mut payload, length)?.to_vec()).ok()?,
                start_ms,
                end_ms,
            });
        }
        let transcript = Transcript {
            segment: SegmentId { generation, index },
            start_ms,
            end_ms,
            stable_len: (stable as usize).min(text.len()),
            text,
            words,
        };
        events.push(match kind {
            0 => Event::Partial(transcript),
            _ => Event::Final(transcript),
        });
    }
    Some(events)
}

pub fn encode_turns(turns: &[Turn]) -> Vec<u8> {
    let mut out = Vec::with_capacity(turns.len() * 20);
    for t in turns {
        out.extend(t.speaker.to_le_bytes());
        out.extend(t.start_ms.to_le_bytes());
        out.extend(t.end_ms.to_le_bytes());
    }
    out
}

pub fn decode_turns(payload: &[u8]) -> Option<Vec<Turn>> {
    let (turns, rest) = payload.as_chunks::<20>();
    let long = |b: &[u8]| Some(u64::from_le_bytes(b.try_into().ok()?));
    if !rest.is_empty() {
        return None;
    }
    turns
        .iter()
        .map(|t| {
            Some(Turn {
                speaker: u32::from_le_bytes(t[..4].try_into().ok()?),
                start_ms: long(&t[4..12])?,
                end_ms: long(&t[12..])?,
            })
        })
        .collect()
}

/// Samples as little-endian `f32`.
pub fn encode_samples(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

pub fn decode_samples(payload: &[u8]) -> Vec<f32> {
    payload
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| f32::from_le_bytes(b))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_events_and_requests_survive_the_wire() {
        let event = Event::Partial(Transcript {
            segment: SegmentId {
                generation: 2,
                index: 1,
            },
            start_ms: 3,
            end_ms: 4,
            text: "да, нет".into(),
            stable_len: 4,
            words: Vec::new(),
        });
        let mut pipe = Vec::new();
        write(&mut pipe, OK, &encode_events(std::slice::from_ref(&event))).unwrap();
        let (kind, payload) = read(&mut pipe.as_slice()).unwrap();
        assert_eq!(kind, OK);
        assert_eq!(decode_events(&payload), Some(vec![event.clone()]));
        assert_eq!(decode_events(&payload[..payload.len() - 1]), None);
        let Event::Partial(mut timed) = event else {
            unreachable!()
        };
        timed.words = vec![Word {
            text: "да".into(),
            start_ms: 3,
            end_ms: 4,
        }];
        let timed = [Event::Final(timed)];
        assert_eq!(decode_events(&encode_events(&timed)), Some(timed.to_vec()));

        let load = Load {
            model: "/m/a b.gguf".into(),
            language: "ru-RU".into(),
            live: true,
            memory_mib: 900,
            device: "cpu".into(),
        };
        assert_eq!(Load::decode(&load.encode()), Some(load));
        let gigaam = LoadGigaam {
            directory: "/m/a b".into(),
            threads: 1,
        };
        assert_eq!(LoadGigaam::decode(&gigaam.encode()), Some(gigaam));
        assert_eq!(decode_samples(&encode_samples(&[0.5, -1.])), [0.5, -1.]);

        let turns = [
            Turn {
                speaker: 1,
                start_ms: 0,
                end_ms: 1_500,
            },
            Turn {
                speaker: 8,
                start_ms: 1_000,
                end_ms: 14_400_000,
            },
        ];
        let encoded = encode_turns(&turns);
        assert_eq!(decode_turns(&encoded), Some(turns.to_vec()));
        assert_eq!(decode_turns(&encoded[..encoded.len() - 1]), None);
        assert_eq!(decode_turns(&[]), Some(Vec::new()));
    }
}
