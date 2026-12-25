//! Clipboard, synthetic paste keys, clipboard restore. Runs on its own thread.

use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::{
    clipboard::{Clipboard, Contents, Selection, hidden, text_contents},
    config::PasteMethod,
    keystate::Modifiers,
};

const IN_CLIPBOARD: &str = "Не вставилось: текст в буфере обмена";
const NO_YDOTOOL: &str = "ydotool не установлен: текст в буфере обмена";
const NO_CLIPBOARD: &str = "Буфер обмена недоступен";

/// How long held modifiers are waited out before giving up.
const MODIFIER_LIMIT: Duration = Duration::from_secs(5);
/// Clipboard managers read a new selection at once; keys go out after they have.
const SETTLE: Duration = Duration::from_millis(100);
/// Waiting for the target to read, then for it to stop reading.
const READ_LIMIT: Duration = Duration::from_millis(1500);
const QUIET: Duration = Duration::from_millis(200);

/// Linux input key codes: down and up.
fn keys(method: PasteMethod) -> &'static [&'static str] {
    match method {
        PasteMethod::ShiftInsert => &["42:1", "110:1", "110:0", "42:0"],
        PasteMethod::CtrlV => &["29:1", "47:1", "47:0", "29:0"],
        PasteMethod::CtrlShiftV => &["29:1", "42:1", "47:1", "47:0", "42:0", "29:0"],
        PasteMethod::None => &[],
    }
}

fn ydotool(args: &[&str]) -> Result<(), String> {
    // SAFETY: getuid cannot fail.
    let socket = format!("/run/user/{}/.ydotool_socket", unsafe { libc::getuid() });
    let mut child = Command::new("ydotool")
        .arg("key")
        .args(args)
        .env("YDOTOOL_SOCKET", socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => NO_YDOTOOL.to_string(),
            _ => format!("ydotool: {e}"),
        })?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("ydotool: {status}")),
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("ydotool: timed out".into());
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn press(method: PasteMethod) -> Result<(), String> {
    let result = ydotool(keys(method));
    if result.is_err() {
        // Never leave a modifier stuck after a half-sent combination.
        let _ = ydotool(&["110:0", "47:0", "42:0", "29:0"]);
    }
    result
}

/// What the paste thread is asked for.
pub enum Job {
    /// Into the window with the focus, for dictation so-and-so.
    Paste(u64, String, PasteMethod),
    /// To the clipboard only, at the user's wish.
    Copy(String),
}

pub struct Paster {
    clipboard: Option<Clipboard>,
    modifiers: Option<Modifiers>,
}

impl Paster {
    pub fn new() -> Self {
        Self {
            clipboard: Clipboard::connect()
                .inspect_err(|e| log::error!("{e}"))
                .ok(),
            modifiers: Modifiers::connect()
                .inspect_err(|e| log::warn!("{e}; held modifiers will not be waited for"))
                .ok(),
        }
    }

    /// The error is the short message for the overlay.
    pub fn paste(&mut self, text: &str, method: PasteMethod) -> Result<(), String> {
        let Some(clipboard) = &self.clipboard else {
            return Err(NO_CLIPBOARD.into());
        };
        let report = |e: String| {
            log::error!("{e}");
            NO_CLIPBOARD.to_string()
        };
        if method == PasteMethod::None {
            return clipboard
                .set(Selection::Clipboard, Some(text_contents(text, false)))
                .map_err(report);
        }

        // Some programs take the primary selection on Shift+Insert, so it gets
        // the text too.
        let selections: &[Selection] = if method == PasteMethod::ShiftInsert {
            &[Selection::Clipboard, Selection::Primary]
        } else {
            &[Selection::Clipboard]
        };
        let started = Instant::now();
        let saved: Vec<(Selection, Result<Option<Contents>, String>)> =
            selections.iter().map(|&s| (s, clipboard.save(s))).collect();
        for &selection in selections {
            clipboard
                .set(selection, Some(text_contents(text, true)))
                .map_err(report)?;
        }
        // The text stays for a manual paste, this time as an ordinary entry.
        let keep = |message: &str| {
            let _ = clipboard.set(Selection::Clipboard, Some(text_contents(text, false)));
            restore(clipboard, &saved[1..]);
            Err(message.to_string())
        };
        if let Some(modifiers) = &mut self.modifiers {
            match modifiers.wait_released(MODIFIER_LIMIT) {
                Ok(true) => {}
                Ok(false) => return keep("Клавиши не отпущены: текст в буфере обмена"),
                Err(error) => log::warn!("{error}"),
            }
        }
        std::thread::sleep(SETTLE);
        let pressed = Instant::now();
        if let Err(error) = press(method) {
            log::error!("{error}");
            return keep(if error == NO_YDOTOOL {
                NO_YDOTOOL
            } else {
                IN_CLIPBOARD
            });
        }

        let last_read = || {
            selections
                .iter()
                .filter_map(|&s| clipboard.status(s).ok()?.1)
                .filter(|&at| at > pressed)
                .max()
        };
        loop {
            std::thread::sleep(Duration::from_millis(10));
            match last_read() {
                Some(at) if at.elapsed() >= QUIET => break,
                None if pressed.elapsed() >= READ_LIMIT => {
                    log::warn!("nothing read the clipboard after the paste keys");
                    return keep(IN_CLIPBOARD);
                }
                _ => {}
            }
            if pressed.elapsed() >= READ_LIMIT * 3 {
                break;
            }
        }
        log::info!(
            "paste: read {} ms after the keys, {} ms in all",
            last_read().map_or(0, |at| (at - pressed).as_millis()),
            started.elapsed().as_millis()
        );

        restore(clipboard, &saved);
        Ok(())
    }
}

type Saved = [(Selection, Result<Option<Contents>, String>)];

fn restore(clipboard: &Clipboard, saved: &Saved) {
    for (selection, previous) in saved {
        // Something else was copied meanwhile: leave it alone.
        if !matches!(clipboard.status(*selection), Ok((true, _))) {
            continue;
        }
        let result = match previous {
            Ok(previous) => clipboard.set(*selection, previous.as_ref().map(hidden)),
            Err(error) => Err(format!("{selection:?} not restored: {error}")),
        };
        if let Err(error) = result {
            log::warn!("{error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pressed_key_is_released() {
        for method in [
            PasteMethod::ShiftInsert,
            PasteMethod::CtrlV,
            PasteMethod::CtrlShiftV,
        ] {
            let mut down = Vec::new();
            for event in keys(method) {
                let (code, state) = event.split_once(':').unwrap();
                if state == "1" {
                    down.push(code);
                } else {
                    assert!(down.contains(&code));
                    down.retain(|&c| c != code);
                }
            }
            assert!(down.is_empty(), "{method:?}");
        }
    }
}
