//! Names shared by everything that has to be unique per running app.
//! `KWISPR_LIVE_INSTANCE=name` gives a second copy its own lock, socket,
//! hotkey component, application id and autostart entry, so that a test copy
//! can run next to the installed one.

use std::sync::LazyLock;

static SUFFIX: LazyLock<String> = LazyLock::new(|| {
    std::env::var("KWISPR_LIVE_INSTANCE")
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
});

fn suffixed(base: &str, separator: char) -> String {
    if SUFFIX.is_empty() {
        base.into()
    } else {
        format!("{base}{separator}{}", *SUFFIX)
    }
}

/// Lock, socket, hotkey component and tray id.
pub fn name() -> String {
    suffixed("kwispr-live", '-')
}

/// Wayland app id; also the base name of the desktop files.
pub fn app_id() -> String {
    suffixed("org.kwispr.Live", '.')
}

pub fn title() -> String {
    suffixed("Kwispr Live", ' ')
}
