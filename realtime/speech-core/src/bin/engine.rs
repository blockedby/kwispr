//! `kwispr-engine`: one GGUF model behind the frames of `speech_core::wire` on stdin and
//! stdout. It leaves when stdin closes. Native libraries log to stderr.

use std::{
    io::{self, BufReader, Write},
    os::fd::{AsFd, FromRawFd},
};

use speech_core::{
    cpp::{devices, CppDiarizer, CppSession},
    remote::LoadError,
    wire, StreamingSession,
};
use speech_core::{create_session, gigaam, Device, ModelDescription};

extern "C" {
    fn dup2(old: i32, new: i32) -> i32;
    fn dlopen(name: *const std::ffi::c_char, flags: i32) -> *mut std::ffi::c_void;
    fn dlsym(handle: *mut std::ffi::c_void, name: *const std::ffi::c_char)
        -> *mut std::ffi::c_void;
}

/// Makes CUDA sleep while the card works. By default it spins on a processor core, which
/// costs more of the processor than recognizing on it. Without the library the load fails
/// later and says so.
fn wait_asleep() {
    const RTLD_NOW: i32 = 2;
    const BLOCKING_SYNC: u32 = 4;
    // SAFETY: NUL-terminated names; `cudaSetDeviceFlags` takes the flags and returns a
    // status, and the runtime stays loaded for ONNX Runtime to share.
    unsafe {
        let runtime = dlopen(c"libcudart.so.13".as_ptr(), RTLD_NOW);
        if runtime.is_null() {
            return;
        }
        let set = dlsym(runtime, c"cudaSetDeviceFlags".as_ptr());
        if !set.is_null() {
            let set: extern "C" fn(u32) -> i32 = std::mem::transmute(set);
            let status = set(BLOCKING_SYNC);
            if status != 0 {
                eprintln!("cudaSetDeviceFlags failed: {status}");
            }
        }
    }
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

fn load_gigaam(request: wire::LoadGigaam) -> speech_core::Result<Box<dyn StreamingSession>> {
    wait_asleep();
    create_session(&ModelDescription {
        family: gigaam::FAMILY.into(),
        directory: request.directory.into(),
        threads: request.threads,
        device: Device::Cuda {
            device_id: 0,
            all_networks: true,
        },
        profile_prefix: None,
    })
}

fn diarize(diarizer: &mut CppDiarizer, kind: u8, payload: &[u8]) -> (u8, Vec<u8>) {
    let result = match kind {
        wire::PUSH => diarizer
            .push(&wire::decode_samples(payload))
            .map(|()| Vec::new()),
        wire::FINISH => diarizer.finish().map(|turns| wire::encode_turns(&turns)),
        _ => {
            diarizer.reset();
            Ok(Vec::new())
        }
    };
    match result {
        Ok(payload) => (wire::OK, payload),
        Err(error) => (wire::FAILED, error.to_string().into_bytes()),
    }
}

fn main() -> io::Result<()> {
    // The window lists them; one line each, best first.
    if std::env::args().any(|a| a == "--devices") {
        let mut answer = take_stdout()?;
        for device in devices() {
            writeln!(answer, "{}", device.encode())?;
        }
        drop(answer);
        std::process::exit(0);
    }
    let mut replies = take_stdout()?;
    // SAFETY: fd 0 is stdin, read only here.
    let mut requests = BufReader::new(unsafe { std::fs::File::from_raw_fd(0) });
    let mut session: Option<Box<dyn StreamingSession>> = None;
    // At most one of the two is loaded.
    let mut diarizer: Option<CppDiarizer> = None;
    loop {
        let (kind, payload) = match wire::read(&mut requests) {
            Ok(frame) => frame,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error),
        };
        if matches!(kind, wire::LOAD | wire::LOAD_GIGAAM | wire::LOAD_DIARIZER) {
            session = None;
            diarizer = None;
        }
        if let (Some(diarizer), wire::PUSH | wire::FINISH | wire::RESET) = (&mut diarizer, kind) {
            let (kind, payload) = diarize(diarizer, kind, &payload);
            wire::write(&mut replies, kind, &payload)?;
            continue;
        }
        let (kind, payload) = match (kind, &mut session) {
            (wire::LOAD_DIARIZER, _) => {
                match wire::Load::decode(&payload).map(|request| CppDiarizer::load(&request)) {
                    Some(Ok(loaded)) => {
                        let device = loaded.info().encode().into_bytes();
                        diarizer = Some(loaded);
                        (wire::OK, device)
                    }
                    Some(Err(LoadError::NoMemory(m))) => (wire::NO_MEMORY, m.into_bytes()),
                    Some(Err(error)) => (wire::FAILED, error.to_string().into_bytes()),
                    None => (wire::FAILED, b"bad request".to_vec()),
                }
            }
            (wire::LOAD, _) => {
                match wire::Load::decode(&payload).map(|request| CppSession::load(&request)) {
                    Some(Ok(loaded)) => {
                        let device = loaded.info().encode().into_bytes();
                        session = Some(Box::new(loaded));
                        (wire::OK, device)
                    }
                    Some(Err(LoadError::NoMemory(m))) => (wire::NO_MEMORY, m.into_bytes()),
                    Some(Err(error)) => (wire::FAILED, error.to_string().into_bytes()),
                    None => (wire::FAILED, b"bad request".to_vec()),
                }
            }
            (wire::LOAD_GIGAAM, _) => match wire::LoadGigaam::decode(&payload).map(load_gigaam) {
                Some(Ok(loaded)) => {
                    session = Some(loaded);
                    (wire::OK, Vec::new())
                }
                Some(Err(error)) => (wire::FAILED, error.to_string().into_bytes()),
                None => (wire::FAILED, b"bad request".to_vec()),
            },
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
