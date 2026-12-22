//! A global hotkey with press and release through KGlobalAccel (KDE only,
//! silent registration).

use std::{sync::mpsc, time::Instant};

use zbus::blocking::{Connection, Proxy};

use crate::{
    app::{Event, Sender},
    instance,
    keys::Hotkey,
    state::Input,
};

const ACTION: &str = "dictate";

pub enum Command {
    /// Use this key from now on; the old one stays if it cannot be had.
    Set(String),
    /// Give the key up while a new one is being captured, so that the press
    /// reaches the settings window and starts nothing.
    Suspend,
    Resume,
}

fn accel(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        connection,
        "org.kde.kglobalaccel",
        "/kglobalaccel",
        "org.kde.KGlobalAccel",
    )
}

/// Registers `spec` and reports presses until the process ends. Every `Set`
/// is answered with `Event::Hotkey`.
pub fn spawn(spec: String, origin: Instant, sender: Sender) -> mpsc::Sender<Command> {
    let (commands, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        if let Err(error) = serve(&spec, origin, &sender, receiver) {
            log::error!("hotkey: {error}");
            let _ = sender.unbounded_send(Event::Hotkey {
                result: Err(unavailable(&spec)),
                spec,
                registered: false,
            });
        }
    });
    commands
}

fn unavailable(spec: &str) -> String {
    format!("Горячая клавиша {spec} недоступна")
}

fn taken(spec: &str) -> String {
    format!("Клавиша {spec} занята другой программой")
}

struct Registration {
    accel: Proxy<'static>,
    component: String,
}

impl Registration {
    fn action(&self) -> [&str; 4] {
        [&self.component, ACTION, "Kwispr Live", "Диктовка"]
    }

    fn release(&self) -> zbus::Result<bool> {
        self.accel
            .call("unregister", &(self.component.as_str(), ACTION))
    }

    /// `Ok(false)` if the key belongs to someone else; nothing changes then
    /// for the check, and the action is left without a key after a refusal.
    fn grab(&self, spec: &str) -> Result<bool, Box<dyn std::error::Error>> {
        let key: Hotkey = spec.parse()?;
        // A QKeySequence is four ints.
        let sequence = (vec![key.code, 0, 0, 0],);
        // Plasma 6 grants a key to a second component without a word, so ask first.
        let free: bool = self.accel.call(
            "globalShortcutAvailable",
            &(&sequence, self.component.as_str()),
        )?;
        if !free {
            log::error!("hotkey {spec} belongs to another component; not registered");
            return Ok(false);
        }
        let action = self.action();
        self.accel.call_method("doRegister", &(&action[..],))?;
        // Flags: SetPresent | NoAutoloading.
        let set: Vec<(Vec<i32>,)> = self
            .accel
            .call("setShortcutKeys", &(&action[..], vec![sequence], 6u32))?;
        if !set.iter().any(|(keys,)| keys.contains(&key.code)) {
            log::error!("hotkey {spec} refused: KGlobalAccel answered {set:?}");
            return Ok(false);
        }
        log::info!("hotkey {spec} registered");
        Ok(true)
    }
}

/// The object KGlobalAccel makes for a component.
fn component_path(component: &str) -> String {
    let name: String = component
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("/component/{name}")
}

fn listen(
    connection: &Connection,
    component: &str,
    origin: Instant,
    sender: Sender,
) -> zbus::Result<()> {
    let signals = Proxy::new(
        connection,
        "org.kde.kglobalaccel",
        component_path(component),
        "org.kde.kglobalaccel.Component",
    )?
    .receive_all_signals()?;
    std::thread::spawn(move || {
        for message in signals {
            let header = message.header();
            // Autorepeat arrives as globalShortcutRepeated and is ignored.
            let input = match header.member().map(|m| m.as_str()) {
                Some("globalShortcutPressed") => Input::KeyDown {
                    at: origin.elapsed(),
                },
                Some("globalShortcutReleased") => Input::KeyUp {
                    at: origin.elapsed(),
                },
                _ => continue,
            };
            let _ = sender.unbounded_send(Event::Input(input));
        }
        log::error!("KGlobalAccel stopped sending");
    });
    Ok(())
}

fn serve(
    spec: &str,
    origin: Instant,
    sender: &Sender,
    commands: mpsc::Receiver<Command>,
) -> Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::session()?;
    let registration = Registration {
        accel: accel(&connection)?,
        component: instance::name(),
    };
    // Listening comes first, so no press can slip in between.
    listen(&connection, &registration.component, origin, sender.clone())?;
    // A killed instance leaves its registration, which would count as taken.
    registration.release()?;
    // The key that is in force while nothing is suspended.
    let mut current: Option<String> = None;
    let set = |registration: &Registration, current: &mut Option<String>, spec: String| {
        let result = match registration.grab(&spec) {
            Ok(true) => {
                *current = Some(spec.clone());
                Ok(())
            }
            other => {
                let message = match other {
                    Ok(_) => taken(&spec),
                    Err(error) => {
                        log::error!("hotkey {spec}: {error}");
                        unavailable(&spec)
                    }
                };
                // A refusal can leave the action without its key.
                if let Some(old) = current
                    && !matches!(registration.grab(old), Ok(true))
                {
                    *current = None;
                }
                Err(message)
            }
        };
        let _ = sender.unbounded_send(Event::Hotkey {
            spec,
            result,
            registered: current.is_some(),
        });
    };
    set(&registration, &mut current, spec.to_string());
    for command in commands {
        match command {
            Command::Set(spec) => set(&registration, &mut current, spec),
            Command::Suspend => {
                if let Err(error) = registration.release() {
                    log::warn!("could not release the hotkey: {error}");
                }
            }
            Command::Resume => {
                if let Some(spec) = current.clone() {
                    set(&registration, &mut current, spec);
                }
            }
        }
    }
    Ok(())
}

/// Leaves nothing behind in kglobalshortcutsrc: the config file holds the key.
pub fn unregister() {
    let result = Connection::session().and_then(|connection| {
        accel(&connection)?.call::<_, _, bool>("unregister", &(instance::name().as_str(), ACTION))
    });
    if let Err(error) = result {
        log::warn!("could not unregister the hotkey: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_object_names() {
        assert_eq!(
            component_path("kwispr-live-t1"),
            "/component/kwispr_live_t1"
        );
    }
}
