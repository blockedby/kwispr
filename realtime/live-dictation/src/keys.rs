//! `Ctrl+Shift+F19` to the integer Qt uses for a key with modifiers.

use std::str::FromStr;

const SHIFT: i32 = 0x0200_0000;
const CTRL: i32 = 0x0400_0000;
const ALT: i32 = 0x0800_0000;
const META: i32 = 0x1000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    /// Qt key code with modifier bits.
    pub code: i32,
}

/// Punctuation by name, for keys that are awkward to write in a `+` list.
const NAMED: &[(&str, i32)] = &[
    ("space", 0x20),
    ("pause", 0x0100_0008),
    ("scrolllock", 0x0100_0026),
    ("insert", 0x0100_0006),
    ("home", 0x0100_0010),
    ("end", 0x0100_0011),
    ("pageup", 0x0100_0016),
    ("pagedown", 0x0100_0017),
    ("menu", 0x0100_0055),
    ("print", 0x0100_0009),
    ("plus", '+' as i32),
    ("minus", '-' as i32),
    ("equal", '=' as i32),
    ("comma", ',' as i32),
    ("period", '.' as i32),
    ("slash", '/' as i32),
    ("backslash", '\\' as i32),
    ("semicolon", ';' as i32),
    ("apostrophe", '\'' as i32),
    ("grave", '`' as i32),
    ("bracketleft", '[' as i32),
    ("bracketright", ']' as i32),
];

fn key_code(name: &str) -> Option<i32> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // Qt names printable ASCII keys by their upper-case code.
        return c.is_ascii_graphic().then(|| c.to_ascii_uppercase() as i32);
    }
    let lower = name.to_ascii_lowercase();
    if let Some(number) = lower.strip_prefix('f') {
        return number
            .parse::<i32>()
            .ok()
            .filter(|n| (1..=35).contains(n))
            .map(|n| 0x0100_0030 + n - 1);
    }
    NAMED.iter().find(|(n, _)| *n == lower).map(|&(_, c)| c)
}

impl FromStr for Hotkey {
    type Err = String;

    fn from_str(spec: &str) -> Result<Self, String> {
        let bad = || format!("unsupported hotkey {spec:?}");
        let mut parts: Vec<&str> = spec.split('+').map(str::trim).collect();
        let key = parts.pop().ok_or_else(bad)?;
        let mut code = key_code(key).ok_or_else(bad)?;
        for part in parts {
            let modifier = match part.to_ascii_lowercase().as_str() {
                "shift" => SHIFT,
                "ctrl" | "control" => CTRL,
                "alt" => ALT,
                "meta" | "super" | "win" => META,
                _ => return Err(bad()),
            };
            if code & modifier != 0 {
                return Err(bad());
            }
            code |= modifier;
        }
        if code == CTRL | '.' as i32 {
            return Err("Ctrl+. belongs to KDE Whisper".into());
        }
        Ok(Self { code })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(spec: &str) -> i32 {
        spec.parse::<Hotkey>().unwrap().code
    }

    #[test]
    fn function_keys_letters_digits_punctuation() {
        assert_eq!(code("F1"), 0x0100_0030);
        assert_eq!(code("F9"), 0x0100_0038);
        assert_eq!(code("f19"), 0x0100_0042);
        assert_eq!(code("Ctrl+Shift+F19"), CTRL | SHIFT | 0x0100_0042);
        assert_eq!(code("a"), 0x41);
        assert_eq!(code("Meta+Z"), META | 0x5A);
        assert_eq!(code("F"), 0x46);
        assert_eq!(code("Alt+7"), ALT | 0x37);
        assert_eq!(code("Meta+;"), META | 0x3B);
        assert_eq!(code("Meta+Plus"), META | 0x2B);
        assert_eq!(code("Meta+Space"), META | 0x20);
        assert_eq!(code("Pause"), 0x0100_0008);
        assert_eq!(code("ScrollLock"), 0x0100_0026);
    }

    #[test]
    fn rejected() {
        for spec in [
            "",
            "Ctrl",
            "Ctrl+",
            "F0",
            "F36",
            "Hyper+A",
            "Ctrl+Ctrl+A",
            "A+B",
            "Ctrl+.",
            "control+Period",
            "ф",
        ] {
            assert!(spec.parse::<Hotkey>().is_err(), "{spec}");
        }
        // Only exactly Ctrl+. is reserved.
        assert!("Ctrl+Shift+.".parse::<Hotkey>().is_ok());
    }
}
