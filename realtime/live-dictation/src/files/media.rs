//! What a file holds, by ffprobe, and one of its sound tracks as samples, by ffmpeg,
//! read as it is decoded: an hour of sound never has to be in memory at once.

use std::{
    ffi::{OsStr, OsString},
    io::Read,
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
};

const RATE: u32 = speech_core::SAMPLE_RATE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NoFfmpeg,
    Unreadable,
    NoAudio,
    /// Decoding stopped with an error part of the way.
    Damaged,
}

impl Error {
    pub fn message(&self) -> &'static str {
        match self {
            Self::NoFfmpeg => "Не найден ffmpeg. Установите пакет ffmpeg и повторите.",
            Self::Unreadable => "Файл не читается: он повреждён или это не аудио и не видео.",
            Self::NoAudio => "В файле нет звуковой дорожки.",
            Self::Damaged => "Файл повреждён: звук не удалось прочитать до конца.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// `None` if the container does not tell.
    pub duration_ms: Option<u64>,
    /// One entry per sound track: its title or language, possibly empty.
    pub tracks: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: OsString,
    pub ffprobe: OsString,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
        }
    }
}

/// Only the file itself: a playlist inside it cannot name addresses.
const PROTOCOLS: [&str; 2] = ["-protocol_whitelist", "file,pipe"];

fn input(path: &Path) -> OsString {
    let mut input = OsString::from("file:");
    input.push(path);
    input
}

fn spawn_error(error: &std::io::Error) -> Error {
    match error.kind() {
        std::io::ErrorKind::NotFound => Error::NoFfmpeg,
        _ => Error::Unreadable,
    }
}

pub fn probe(tools: &Tools, path: &Path) -> Result<Info, Error> {
    let output = Command::new(&tools.ffprobe)
        .args(["-v", "quiet"])
        .args(PROTOCOLS)
        .args([
            "-show_entries",
            "format=duration:stream=codec_type:stream_tags=title,language",
            "-of",
            "json",
            "-i",
        ])
        .arg(input(path))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| spawn_error(&e))?;
    if !output.status.success() {
        return Err(Error::Unreadable);
    }
    parse(&output.stdout)
}

fn parse(json: &[u8]) -> Result<Info, Error> {
    let value: serde_json::Value = serde_json::from_slice(json).map_err(|_| Error::Unreadable)?;
    let streams = value["streams"].as_array().ok_or(Error::Unreadable)?;
    let tracks: Vec<String> = streams
        .iter()
        .filter(|s| s["codec_type"] == "audio")
        .map(|s| {
            let tags = &s["tags"];
            let tag = |name: &str| tags[name].as_str().filter(|v| *v != "und");
            tag("title")
                .or_else(|| tag("language"))
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    if tracks.is_empty() {
        return Err(Error::NoAudio);
    }
    let duration_ms = (value["format"]["duration"].as_str())
        .and_then(|d| d.parse::<f64>().ok())
        .filter(|d| *d > 0.)
        .map(|d| (d * 1000.) as u64);
    Ok(Info {
        duration_ms,
        tracks,
    })
}

/// A running ffmpeg; it is ended when this is dropped.
pub struct Decoder {
    child: Child,
    output: ChildStdout,
}

impl Decoder {
    /// Mono samples of sound track `track`, counted from 0; a video is not looked at.
    pub fn open(ffmpeg: &OsStr, path: &Path, track: usize) -> Result<Self, Error> {
        let mut child = Command::new(ffmpeg)
            .args(["-v", "quiet", "-nostdin"])
            .args(PROTOCOLS)
            .arg("-i")
            .arg(input(path))
            .args(["-map", &format!("0:a:{track}"), "-vn", "-sn", "-dn"])
            // Gaps and a late start stay where they are on the file's clock.
            .args(["-af", "aresample=async=1:first_pts=0"])
            .args([
                "-ac",
                "1",
                "-ar",
                &RATE.to_string(),
                "-f",
                "f32le",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| spawn_error(&e))?;
        let output = child.stdout.take().expect("stdout is piped");
        Ok(Self { child, output })
    }

    /// Appends up to `count` samples; fewer mean that the track has ended.
    pub fn read(&mut self, into: &mut Vec<f32>, count: usize) -> Result<usize, Error> {
        let mut bytes = Vec::with_capacity(count * 4);
        (&mut self.output)
            .take(count as u64 * 4)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Damaged)?;
        let samples = bytes.as_chunks::<4>().0;
        into.extend(samples.iter().map(|&b| f32::from_le_bytes(b)));
        Ok(samples.len())
    }

    /// Whether the end was reached without an error.
    pub fn end(mut self) -> Result<(), Error> {
        match self.child.wait() {
            Ok(status) if status.success() => Ok(()),
            _ => Err(Error::Damaged),
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_and_duration_are_read_and_video_is_not_a_track() {
        let json = br#"{"streams":[{"codec_type":"video"},
            {"codec_type":"audio","tags":{"title":"Mic"}},
            {"codec_type":"audio","tags":{"language":"und"}}],"format":{"duration":"2.5"}}"#;
        assert_eq!(
            parse(json),
            Ok(Info {
                duration_ms: Some(2500),
                tracks: vec!["Mic".into(), String::new()]
            })
        );
        assert_eq!(
            parse(br#"{"streams":[{"codec_type":"video"}],"format":{}}"#),
            Err(Error::NoAudio)
        );
        let tools = Tools {
            ffmpeg: "/nonexistent/ffmpeg".into(),
            ffprobe: "/nonexistent/ffprobe".into(),
        };
        assert_eq!(probe(&tools, Path::new("/x")), Err(Error::NoFfmpeg));
    }
}
