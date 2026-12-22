//! `kwispr-engine`: one GGUF model behind the frames of `speech_core::wire` on stdin and
//! stdout. It leaves when stdin closes. Native libraries log to stderr.

use std::{
    io::{self, BufReader, Write},
    os::fd::{AsFd, FromRawFd},
};

use speech_core::{
    cpp::{accelerated, CppSession},
    remote::LoadError,
    wire, StreamingSession,
};

extern "C" {
    fn dup2(old: i32, new: i32) -> i32;
}

/// Keeps the reply pipe for ourselves and points fd 1 at stderr, so that a print inside a
/// native library cannot corrupt a frame.
fn take_stdout() -> io::Result<std::fs::File> {
    let pipe = io::stdout().as_fd().try_clone_to_owned()?;
    // SAFETY: both descriptors are open for the life of the process.
    if unsafe { dup2(2, 1) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(std::fs::File::from(pipe))
}

fn main() -> io::Result<()> {
    // Asked before any model is loaded, so that the window can warn about a slow one.
    if std::env::args().any(|a| a == "--accelerated") {
        let mut answer = take_stdout()?;
        writeln!(answer, "{}", if accelerated() { "yes" } else { "no" })?;
        drop(answer);
        std::process::exit(0);
    }
    let mut replies = take_stdout()?;
    // SAFETY: fd 0 is stdin, read only here.
    let mut requests = BufReader::new(unsafe { std::fs::File::from_raw_fd(0) });
    let mut session: Option<CppSession> = None;
    loop {
        let (kind, payload) = match wire::read(&mut requests) {
            Ok(frame) => frame,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error),
        };
        let (kind, payload) = match (kind, &mut session) {
            (wire::LOAD, _) => {
                session = None;
                match wire::Load::decode(&payload).map(|request| CppSession::load(&request)) {
                    Some(Ok(loaded)) => {
                        let device = loaded.device().as_bytes().to_vec();
                        session = Some(loaded);
                        (wire::OK, device)
                    }
                    Some(Err(LoadError::NoMemory(m))) => (wire::NO_MEMORY, m.into_bytes()),
                    Some(Err(error)) => (wire::FAILED, error.to_string().into_bytes()),
                    None => (wire::FAILED, b"bad request".to_vec()),
                }
            }
            (wire::RESET, Some(session)) => {
                session.reset();
                (wire::OK, Vec::new())
            }
            (kind @ (wire::PUSH | wire::FINISH), Some(session)) => {
                let result = if kind == wire::PUSH {
                    session.push(&wire::decode_samples(&payload))
                } else {
                    session.finish()
                };
                match result {
                    Ok(events) => (wire::OK, wire::encode_events(&events)),
                    Err(error) => (wire::FAILED, error.to_string().into_bytes()),
                }
            }
            _ => (wire::FAILED, b"no model".to_vec()),
        };
        wire::write(&mut replies, kind, &payload)?;
        replies.flush()?;
    }
    // Tearing a GPU context down can hang or abort; the process ends anyway.
    drop(replies);
    std::process::exit(0);
}
