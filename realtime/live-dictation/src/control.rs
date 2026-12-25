//! Single instance and `kwispr-live ctl`.

use std::{
    fs::File,
    io::{BufRead as _, BufReader, Write as _},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    time::Duration,
};

use crate::{
    app::{Event, Sender},
    instance,
    settings::FileAction,
    state::Input,
};

pub const COMMANDS: [&str; 6] = ["start", "stop", "toggle", "cancel", "settings", "quit"];

fn runtime_path(name: &str) -> Result<PathBuf, String> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|dir| PathBuf::from(dir).join(name))
        .ok_or_else(|| "XDG_RUNTIME_DIR is not set".into())
}

fn socket() -> Result<PathBuf, String> {
    runtime_path(&format!("{}.sock", instance::name()))
}

/// Where a running copy listens, whatever its switches say.
pub fn socket_path() -> Option<PathBuf> {
    socket().ok()
}

fn event(command: &str) -> Option<Event> {
    Some(match command {
        "start" => Event::Input(Input::Start),
        "stop" => Event::Input(Input::Stop),
        "toggle" => Event::Input(Input::Toggle),
        "cancel" => Event::Input(Input::Cancel),
        "settings" => Event::ShowSettings,
        "files" => Event::ShowFiles,
        "quit" => Event::Quit,
        _ => return None,
    })
}

/// Holds the single-instance lock while alive.
pub struct Server {
    _lock: File,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Ok(path) = socket() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// `None` when another copy holds the lock.
pub fn serve(sender: Sender) -> Result<Option<Server>, String> {
    let lock = File::create(runtime_path(&format!("{}.lock", instance::name()))?)
        .map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() {
        return Ok(None);
    }
    // Holding the lock, a socket file can only be a leftover.
    let path = socket()?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
            let mut line = String::new();
            let command = BufReader::new(&stream).read_line(&mut line).is_ok();
            let line = line.trim_end_matches('\n');
            let event = match line.strip_prefix("transcribe\t") {
                Some(path) => Some(Event::File(FileAction::Add(vec![path.into()]))),
                None => event(line.trim()),
            };
            if command && let Some(event) = event {
                let _ = sender.unbounded_send(event);
                let _ = writeln!(stream, "ok");
            }
        }
    });
    Ok(Some(Server { _lock: lock }))
}

pub fn send(command: &str) -> Result<(), String> {
    let mut stream =
        UnixStream::connect(socket()?).map_err(|_| "kwispr-live is not running".to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{command}").map_err(|e| e.to_string())?;
    let mut answer = String::new();
    BufReader::new(stream)
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    if answer.trim() == "ok" {
        Ok(())
    } else {
        Err("no answer from kwispr-live".into())
    }
}
