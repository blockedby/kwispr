//! A [`StreamingSession`] whose model lives in a `kwispr-engine` child process. Dropping the
//! session ends the process, which returns every byte of its memory, on the device too; a
//! native crash loses one dictation and not the caller.

use std::{
    io::{BufReader, ErrorKind},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

use crate::{device, wire, Error, Event, StreamingSession, Turn};

/// Loading reads gigabytes and compiles shaders.
const LOAD_TIMEOUT: Duration = Duration::from_secs(300);
/// The longest dictation on the processor.
const REPLY_TIMEOUT: Duration = Duration::from_secs(600);

/// Why a model could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The engine program or one of its libraries cannot be started.
    NoEngine(String),
    /// The device has no room for it next to what is already there.
    NoMemory(String),
    Failed(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoEngine(m) => write!(f, "engine: {m}"),
            Self::NoMemory(m) => write!(f, "not enough device memory: {m}"),
            Self::Failed(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Where the engine and its libraries are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    pub program: PathBuf,
    /// Searched for `libtranscribe`; the backend modules sit next to it.
    pub libraries: Option<PathBuf>,
}

impl Engine {
    /// `kwispr-engine` next to `executable`, with its libraries in `../lib/engine` when
    /// installed there and beside it in a build directory.
    pub fn beside(executable: &Path) -> Self {
        let dir = executable.parent().unwrap_or(Path::new("."));
        let installed = dir.join("../lib/engine");
        Self {
            program: dir.join("kwispr-engine"),
            libraries: Some(if installed.is_dir() {
                installed
            } else {
                dir.to_owned()
            }),
        }
    }
}

impl Engine {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        if let Some(libraries) = &self.libraries {
            let mut path = libraries.as_os_str().to_owned();
            if let Some(old) = std::env::var_os("LD_LIBRARY_PATH") {
                path.push(":");
                path.push(old);
            }
            command.env("LD_LIBRARY_PATH", path);
        }
        command
    }

    /// What models can run on here, best first; `None` if the engine cannot tell.
    pub fn devices(&self) -> Option<Vec<device::Info>> {
        let output = self
            .command()
            .arg("--devices")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let lines = std::str::from_utf8(&output.stdout).ok()?;
        let devices: Vec<_> = lines.lines().filter_map(device::Info::decode).collect();
        // The processor is always there: nothing at all is an engine that failed.
        (!devices.is_empty()).then_some(devices)
    }
}

pub struct RemoteSession {
    child: Child,
    requests: Option<ChildStdin>,
    replies: mpsc::Receiver<std::io::Result<(u8, Vec<u8>)>>,
    live: bool,
    /// The device the model runs on.
    pub device: Option<device::Info>,
    /// The engine stopped answering.
    dead: bool,
    reply_timeout: Duration,
}

/// What the engine needs to reach CUDA: its own ONNX Runtime and one card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cuda {
    /// Holds `libonnxruntime.so`, its providers and cuDNN.
    pub libraries: PathBuf,
    /// The card's `GPU-…` UUID.
    pub uuid: String,
}

impl RemoteSession {
    pub fn load(engine: &Engine, request: &wire::Load) -> Result<Self, LoadError> {
        Self::start(
            engine,
            engine.command(),
            wire::LOAD,
            &request.encode(),
            request.live,
        )
    }

    /// The live GigaAM-v4 on a CUDA card. ONNX Runtime is loaded once per process, so the
    /// GPU build of it lives in this one; ending it returns the card's memory.
    pub fn load_gigaam(
        engine: &Engine,
        cuda: &Cuda,
        request: &wire::LoadGigaam,
    ) -> Result<Self, LoadError> {
        let mut with_cuda = engine.clone();
        // cuDNN is looked for beside the engine's own libraries.
        let mut path = cuda.libraries.as_os_str().to_owned();
        if let Some(libraries) = &engine.libraries {
            path.push(":");
            path.push(libraries);
        }
        with_cuda.libraries = Some(path.into());
        let mut command = with_cuda.command();
        command
            .env("ORT_DYLIB_PATH", cuda.libraries.join("libonnxruntime.so"))
            .env("CUDA_VISIBLE_DEVICES", &cuda.uuid);
        Self::start(engine, command, wire::LOAD_GIGAAM, &request.encode(), true)
    }

    fn start(
        engine: &Engine,
        mut command: Command,
        kind: u8,
        payload: &[u8],
        live: bool,
    ) -> Result<Self, LoadError> {
        if !engine.program.is_file() {
            return Err(LoadError::NoEngine(format!(
                "no {}",
                engine.program.display()
            )));
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| LoadError::NoEngine(e.to_string()))?;
        let requests = child.stdin.take();
        let output = child.stdout.take().expect("stdout is piped");
        let (sender, replies) = mpsc::channel();
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let reply = wire::read(&mut output);
                let last = reply.is_err();
                if sender.send(reply).is_err() || last {
                    break;
                }
            }
        });
        let mut session = Self {
            child,
            requests,
            replies,
            live,
            device: None,
            dead: false,
            reply_timeout: REPLY_TIMEOUT,
        };
        match session.ask(kind, payload, LOAD_TIMEOUT) {
            Ok((wire::OK, payload)) => {
                session.device = device::Info::decode(&String::from_utf8_lossy(&payload));
                Ok(session)
            }
            Ok((wire::NO_MEMORY, payload)) => Err(LoadError::NoMemory(
                String::from_utf8_lossy(&payload).into_owned(),
            )),
            Ok((_, payload)) => Err(LoadError::Failed(
                String::from_utf8_lossy(&payload).into_owned(),
            )),
            Err(error) => {
                // 127 is the dynamic loader's "library not found".
                let status = session.child.wait().ok().and_then(|s| s.code());
                Err(if status == Some(127) {
                    LoadError::NoEngine("a library of the engine is missing".into())
                } else {
                    LoadError::Failed(format!("the engine stopped: {error}"))
                })
            }
        }
    }

    /// How long a reply is waited for before the engine is given up and killed.
    pub fn set_reply_timeout(&mut self, timeout: Duration) {
        self.reply_timeout = timeout;
    }

    /// The engine's process id.
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    fn ask(&mut self, kind: u8, payload: &[u8], wait: Duration) -> std::io::Result<(u8, Vec<u8>)> {
        let requests = self.requests.as_mut().ok_or(ErrorKind::BrokenPipe)?;
        let reply = wire::write(requests, kind, payload).and_then(|()| {
            match self.replies.recv_timeout(wait) {
                Ok(reply) => reply,
                Err(mpsc::RecvTimeoutError::Timeout) => Err(ErrorKind::TimedOut.into()),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(ErrorKind::BrokenPipe.into()),
            }
        });
        if reply.is_err() {
            self.dead = true;
            self.requests = None;
            if reply
                .as_ref()
                .is_err_and(|e| e.kind() == ErrorKind::TimedOut)
            {
                let _ = self.child.kill();
            }
        }
        reply
    }

    /// The payload of a successful reply.
    fn reply(&mut self, kind: u8, payload: &[u8]) -> crate::Result<Vec<u8>> {
        let (kind, payload) = self
            .ask(kind, payload, self.reply_timeout)
            .map_err(|e| Error::Runtime(format!("the engine stopped: {e}")))?;
        if kind != wire::OK {
            return Err(Error::Runtime(
                String::from_utf8_lossy(&payload).into_owned(),
            ));
        }
        Ok(payload)
    }

    fn events(&mut self, kind: u8, payload: &[u8]) -> crate::Result<Vec<Event>> {
        let payload = self.reply(kind, payload)?;
        wire::decode_events(&payload).ok_or_else(|| Error::Runtime("bad engine reply".into()))
    }
}

impl StreamingSession for RemoteSession {
    fn push(&mut self, samples: &[f32]) -> crate::Result<Vec<Event>> {
        self.events(wire::PUSH, &wire::encode_samples(samples))
    }

    fn finish(&mut self) -> crate::Result<Vec<Event>> {
        self.events(wire::FINISH, &[])
    }

    fn reset(&mut self) {
        if !self.dead {
            // A failure marks the session dead; the next call reports it.
            let _ = self.ask(wire::RESET, &[], REPLY_TIMEOUT);
        }
    }

    fn live(&self) -> bool {
        self.live
    }

    fn device(&self) -> Option<&device::Info> {
        self.device.as_ref()
    }
}

impl Drop for RemoteSession {
    fn drop(&mut self) {
        // An idle engine leaves on the closed pipe; a busy one is not waited for.
        self.requests = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A diarization model in an engine process of its own; see `cpp::CppDiarizer`.
pub struct RemoteDiarizer(RemoteSession);

impl RemoteDiarizer {
    /// Only `model`, `memory_mib` and `device` of the request are used.
    pub fn load(engine: &Engine, request: &wire::Load) -> Result<Self, LoadError> {
        RemoteSession::start(
            engine,
            engine.command(),
            wire::LOAD_DIARIZER,
            &request.encode(),
            false,
        )
        .map(Self)
    }

    pub fn device(&self) -> Option<&device::Info> {
        self.0.device.as_ref()
    }

    /// The next stretch of the recording, at most a few minutes at a time.
    pub fn push(&mut self, samples: &[f32]) -> crate::Result<()> {
        self.0
            .reply(wire::PUSH, &wire::encode_samples(samples))
            .map(drop)
    }

    /// Every turn of the recording, by start time.
    pub fn finish(&mut self) -> crate::Result<Vec<Turn>> {
        let payload = self.0.reply(wire::FINISH, &[])?;
        wire::decode_turns(&payload).ok_or_else(|| Error::Runtime("bad engine reply".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_model_and_a_dead_engine_are_errors() {
        let request = wire::Load {
            model: "m".into(),
            language: String::new(),
            live: false,
            memory_mib: 0,
            device: String::new(),
        };
        let engine = |program: &str| Engine {
            program: program.into(),
            libraries: None,
        };
        // `false` leaves at once, as a crashed engine does.
        assert!(matches!(
            RemoteDiarizer::load(&engine("/usr/bin/false"), &request),
            Err(LoadError::Failed(_))
        ));
        // A reply that refuses, then silence.
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf 'E\\003\\000\\000\\000bad'; cat >/dev/null"]);
        assert!(matches!(
            RemoteSession::start(&engine("/bin/sh"), command, wire::LOAD_DIARIZER, &[], false),
            Err(LoadError::Failed(message)) if message == "bad"
        ));
    }

    #[test]
    fn a_missing_engine_is_reported_and_not_started() {
        let engine = Engine::beside(Path::new("/nonexistent/bin/kwispr-live"));
        assert_eq!(engine.program, Path::new("/nonexistent/bin/kwispr-engine"));
        let request = wire::Load {
            model: "m".into(),
            language: String::new(),
            live: false,
            memory_mib: 0,
            device: String::new(),
        };
        assert!(matches!(
            RemoteSession::load(&engine, &request),
            Err(LoadError::NoEngine(_))
        ));
        assert!(matches!(
            RemoteDiarizer::load(&engine, &request),
            Err(LoadError::NoEngine(_))
        ));
    }
}
