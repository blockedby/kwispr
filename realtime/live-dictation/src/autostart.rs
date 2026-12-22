//! The XDG autostart entry, written and removed only by the settings switch.

use std::path::{Path, PathBuf};

use crate::{config, instance};

fn path() -> PathBuf {
    config::config_home()
        .join("autostart")
        .join(format!("{}.desktop", instance::app_id()))
}

/// Quoting of one `Exec` argument by the desktop entry specification.
fn quote(argument: &str) -> String {
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    // The value is a string as well, where a backslash is escaped once more.
    quoted.replace('\\', "\\\\").replace('%', "%%")
}

fn entry(program: &str, config: Option<&Path>) -> String {
    let mut exec = quote(program);
    if let Some(config) = config {
        exec.push_str(" --config ");
        exec.push_str(&quote(&config.to_string_lossy()));
    }
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment=Диктовка голосом\n\
         Icon=kwispr-live\nExec={exec} --background\nTerminal=false\nNoDisplay=true\n",
        instance::title()
    )
}

/// Whether an entry that the session would run exists.
fn active(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .is_ok_and(|text| !text.lines().any(|line| line.trim() == "Hidden=true"))
}

fn write(path: &Path, text: Option<String>) -> std::io::Result<()> {
    match text {
        Some(text) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, text)
        }
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

pub fn enabled() -> bool {
    active(&path())
}

/// `config` is passed on only when it is not the default file.
pub fn set(on: bool, config: &Path) -> Result<(), String> {
    let text = if on {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        // A binary replaced while running is reported with this suffix.
        let program = program.to_string_lossy().replace(" (deleted)", "");
        let config = (config != config::Config::default_path()).then_some(config);
        Some(entry(&program, config))
    } else {
        None
    };
    write(&path(), text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_is_written_recognized_and_removed() {
        let dir = std::env::temp_dir().join(format!("kwispr-autostart-{}", std::process::id()));
        let path = dir.join("autostart/x.desktop");
        assert!(!active(&path));
        let text = entry("/home/a b/kwispr-live", None);
        assert!(text.contains("\nExec=\"/home/a b/kwispr-live\" --background\n"));
        write(&path, Some(text.clone())).unwrap();
        assert!(active(&path));
        write(&path, Some(format!("{text}Hidden=true\n"))).unwrap();
        assert!(!active(&path));
        write(&path, None).unwrap();
        write(&path, None).unwrap();
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn arguments_are_quoted() {
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote("100%"), "\"100%%\"");
        assert_eq!(quote("a$b"), "\"a\\\\$b\"");
        let text = entry("/bin/k", Some(Path::new("/tmp/t.toml")));
        assert!(text.contains("Exec=\"/bin/k\" --config \"/tmp/t.toml\" --background"));
    }
}
