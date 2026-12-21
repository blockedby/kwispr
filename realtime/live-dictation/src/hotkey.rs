//! A global hotkey with press and release through KGlobalAccel (KDE only,
//! silent registration).

use std::time::Instant;

use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedObjectPath,
};

use crate::{
    app::{Event, Sender},
    keys::Hotkey,
    state::Input,
};

const COMPONENT: &str = "kwispr-live";
const ACTION: &str = "dictate";

fn accel(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        connection,
        "org.kde.kglobalaccel",
        "/kglobalaccel",
        "org.kde.KGlobalAccel",
    )
}

/// Registers the key and reports events until the process ends.
pub fn spawn(spec: String, key: Hotkey, origin: Instant, sender: Sender) {
    std::thread::spawn(move || {
        if let Err(error) = listen(&spec, key, origin, &sender) {
            log::error!("hotkey {spec}: {error}");
            let _ = sender.unbounded_send(Event::Hotkey(Err(format!(
                "Горячая клавиша {spec} недоступна"
            ))));
        }
    });
}

fn listen(
    spec: &str,
    key: Hotkey,
    origin: Instant,
    sender: &Sender,
) -> Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::session()?;
    let accel = accel(&connection)?;
    let action = [COMPONENT, ACTION, "Kwispr Live", "Диктовка"];
    // A QKeySequence is four ints.
    let sequence = (vec![key.code, 0, 0, 0],);
    // A killed instance leaves its registration, which would count as taken.
    let _: bool = accel.call("unregister", &(COMPONENT, ACTION))?;
    // Plasma 6 grants a key to a second component without a word, so ask first.
    let free: bool = accel.call("globalShortcutAvailable", &(&sequence, COMPONENT))?;
    let taken = format!("Клавиша {spec} занята другой программой");
    if !free {
        log::error!("hotkey {spec} belongs to another component; not registered");
        let _ = sender.unbounded_send(Event::Hotkey(Err(taken)));
        return Ok(());
    }
    accel.call_method("doRegister", &(&action[..],))?;
    // Flags: SetPresent | NoAutoloading.
    let set: Vec<(Vec<i32>,)> =
        accel.call("setShortcutKeys", &(&action[..], vec![sequence], 6u32))?;
    if !set.iter().any(|(keys,)| keys.contains(&key.code)) {
        log::error!("hotkey {spec} refused: KGlobalAccel answered {set:?}");
        let _ = sender.unbounded_send(Event::Hotkey(Err(taken)));
        return Ok(());
    }
    let path: OwnedObjectPath = accel.call("getComponent", &(COMPONENT,))?;
    let component = Proxy::new(
        &connection,
        "org.kde.kglobalaccel",
        path,
        "org.kde.kglobalaccel.Component",
    )?;
    let signals = component.receive_all_signals()?;
    log::info!("hotkey {spec} registered");
    let _ = sender.unbounded_send(Event::Hotkey(Ok(())));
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
    Err("KGlobalAccel stopped sending".into())
}

/// Leaves nothing behind in kglobalshortcutsrc: the config file holds the key.
pub fn unregister() {
    let result = Connection::session().and_then(|connection| {
        accel(&connection)?.call::<_, _, bool>("unregister", &(COMPONENT, ACTION))
    });
    if let Err(error) = result {
        log::warn!("could not unregister the hotkey: {error}");
    }
}
