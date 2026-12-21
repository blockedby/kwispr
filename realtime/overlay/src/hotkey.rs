//! Global hotkey with press and release, over two routes:
//! KGlobalAccel directly (KDE only, silent registration) and the
//! xdg-desktop-portal GlobalShortcuts portal (asks the user on first bind).

use std::error::Error;

use ashpd::{
    AppID,
    desktop::global_shortcuts::{GlobalShortcuts, NewShortcut},
};
use futures::{StreamExt as _, stream};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedObjectPath,
};

use crate::{Event, Sender, say};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Component in kglobalshortcutsrc for the direct route.
const KGA_COMPONENT: &str = "kwispr-overlay-spike";
/// Portal app id; needs a desktop file of the same name.
pub const APP_ID: &str = "org.kwispr.OverlaySpike";

pub fn spawn(backend: String, binds: Vec<(String, String)>, sender: Sender) {
    std::thread::spawn(move || {
        let result = match backend.as_str() {
            "kglobalaccel" => kglobalaccel(&binds, &sender),
            "portal" => futures::executor::block_on(portal(&binds, &sender)),
            other => Err(format!("unknown hotkey backend {other}").into()),
        };
        if let Err(error) = result {
            say!("{backend} hotkey failed: {error}");
        }
    });
}

/// `Ctrl+Shift+F19` to the integer Qt uses for a key with modifiers.
fn qt_key(spec: &str) -> Result<i32> {
    let mut code = 0;
    for part in spec.split('+') {
        code |= match part {
            "Shift" => 0x0200_0000,
            "Ctrl" => 0x0400_0000,
            "Alt" => 0x0800_0000,
            "Meta" => 0x1000_0000,
            // A modifier used as the key itself.
            "ShiftKey" => 0x0100_0020,
            "CtrlKey" => 0x0100_0021,
            f if f.starts_with('F') => {
                let n: i32 = f[1..].parse()?;
                0x0100_0030 + n - 1
            }
            other => return Err(format!("unsupported key {other}").into()),
        };
    }
    Ok(code)
}

fn accel(connection: &Connection) -> zbus::Result<Proxy<'static>> {
    Proxy::new(
        connection,
        "org.kde.kglobalaccel",
        "/kglobalaccel",
        "org.kde.KGlobalAccel",
    )
}

fn kglobalaccel(binds: &[(String, String)], sender: &Sender) -> Result<()> {
    let connection = Connection::session()?;
    let accel = accel(&connection)?;
    let mut actions = Vec::new();
    for (id, spec) in binds {
        let action = [
            KGA_COMPONENT,
            id.as_str(),
            "Kwispr overlay spike",
            id.as_str(),
        ];
        accel.call_method("doRegister", &(&action[..],))?;
        // A QKeySequence is four ints. Flags: SetPresent | NoAutoloading.
        let keys = vec![(vec![qt_key(spec)?, 0, 0, 0],)];
        let set: Vec<(Vec<i32>,)> = accel.call("setShortcutKeys", &(&action[..], keys, 6u32))?;
        say!("kglobalaccel: {id} asked {spec}, got {set:?}");
        actions.push(id.clone());
    }
    let path: OwnedObjectPath = accel.call("getComponent", &(KGA_COMPONENT,))?;
    let component = Proxy::new(
        &connection,
        "org.kde.kglobalaccel",
        path,
        "org.kde.kglobalaccel.Component",
    )?;
    let signals = component.receive_all_signals()?;
    say!("kglobalaccel: listening");
    let mut repeats = 0u32;
    for message in signals {
        let header = message.header();
        let member = header.member().map(|m| m.as_str().to_owned());
        let Ok((_, id, stamp)) = message.body().deserialize::<(String, String, i64)>() else {
            continue;
        };
        let pressed = match member.as_deref() {
            Some("globalShortcutPressed") => true,
            Some("globalShortcutReleased") => false,
            // Autorepeat of a held key: a free "still held" heartbeat.
            Some("globalShortcutRepeated") => {
                repeats += 1;
                continue;
            }
            _ => continue,
        };
        say!(
            "kglobalaccel: {} {id} ts={stamp} (repeats so far: {repeats})",
            member.unwrap_or_default()
        );
        let _ = sender.unbounded_send(Event::Hotkey { id, pressed });
    }
    Ok(())
}

async fn portal(binds: &[(String, String)], sender: &Sender) -> Result<()> {
    ashpd::register_host_app(AppID::try_from(APP_ID)?).await?;
    let proxy = GlobalShortcuts::new().await?;
    say!("portal: GlobalShortcuts version {}", proxy.version());
    let session = proxy.create_session(Default::default()).await?;
    // Subscribe before binding so that nothing is lost.
    let pressed = proxy
        .receive_activated()
        .await?
        .map(|e| (e.shortcut_id().to_owned(), true, e.timestamp()));
    let released = proxy
        .receive_deactivated()
        .await?
        .map(|e| (e.shortcut_id().to_owned(), false, e.timestamp()));

    let shortcuts: Vec<_> = binds
        .iter()
        .map(|(id, spec)| {
            // XDG shortcut syntax: CTRL+SHIFT+F19.
            let trigger = spec.to_uppercase().replace("META", "LOGO");
            let trigger = match trigger.rsplit_once('+') {
                Some((mods, key)) => format!("{mods}+{key}"),
                None => trigger,
            };
            NewShortcut::new(id, format!("Kwispr overlay spike: {id}"))
                .preferred_trigger(Some(trigger.as_str()))
        })
        .collect();
    say!("portal: binding (a dialog appears if these shortcuts are new)");
    let bound = proxy
        .bind_shortcuts(&session, &shortcuts, None, Default::default())
        .await?
        .response()?;
    for shortcut in bound.shortcuts() {
        say!(
            "portal: bound {} to {:?}",
            shortcut.id(),
            shortcut.trigger_description()
        );
    }
    let mut events = stream::select(pressed, released);
    while let Some((id, pressed, stamp)) = events.next().await {
        let signal = if pressed { "Activated" } else { "Deactivated" };
        say!("portal: {signal} {id} ts={}", stamp.as_millis());
        let _ = sender.unbounded_send(Event::Hotkey { id, pressed });
    }
    Ok(())
}

/// Removes the shortcuts a test run left in KGlobalAccel (both routes store them there).
pub fn unregister(backend: &str, ids: &[String]) -> Result<()> {
    let component = match backend {
        "kglobalaccel" => KGA_COMPONENT,
        "portal" => APP_ID,
        other => return Err(format!("unknown hotkey backend {other}").into()),
    };
    let connection = Connection::session()?;
    let accel = accel(&connection)?;
    for id in ids {
        let removed: bool = accel.call("unregister", &(component, id.as_str()))?;
        say!("unregister {component}/{id}: {removed}");
    }
    Ok(())
}
