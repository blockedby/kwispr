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

/// Shifted symbols of the US layout and the keys they are on.
const SHIFTED: &[(char, char)] = &[
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
    ('~', '`'),
];

/// A key press as the settings window sees it.
#[derive(Debug, Clone, Default)]
pub struct Press<'a> {
    /// GPUI's name of the key: "f9", "a", "pageup", "scroll_lock".
    pub key: &'a str,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

/// Why a pressed combination cannot become the hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Unsupported,
    /// A character key without Ctrl, Alt or Meta would be lost for typing.
    Typing,
    /// The app itself presses it to paste.
    Paste,
    KdeWhisper,
}

impl Refusal {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unsupported => "Эту клавишу назначить нельзя",
            Self::Typing => "Добавьте Ctrl, Alt или Meta: без них клавиша нужна для набора",
            Self::Paste => "Это сочетание вставляет текст",
            Self::KdeWhisper => "Ctrl+. занято программой KDE Whisper",
        }
    }
}

/// The way the captured combination is written into the config file.
pub fn spec_of(press: &Press) -> Result<String, Refusal> {
    let mut key = press.key.to_string();
    let mut chars = key.chars();
    if let (true, Some(c), None) = (press.shift, chars.next(), chars.next())
        && let Some(&(_, base)) = SHIFTED.iter().find(|(shifted, _)| *shifted == c)
    {
        key = base.into();
    }
    let single = key.chars().count() == 1;
    let name = match key.as_str() {
        "space" => "Space".into(),
        "pause" => "Pause".into(),
        "scroll_lock" => "ScrollLock".into(),
        "insert" => "Insert".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "menu" => "Menu".into(),
        "print" => "Print".into(),
        "+" => "Plus".into(),
        "-" => "Minus".into(),
        "=" => "Equal".into(),
        "," => "Comma".into(),
        "." => "Period".into(),
        "/" => "Slash".into(),
        "\\" => "Backslash".into(),
        ";" => "Semicolon".into(),
        "'" => "Apostrophe".into(),
        "`" => "Grave".into(),
        "[" => "BracketLeft".into(),
        "]" => "BracketRight".into(),
        _ if single => key.to_ascii_uppercase(),
        _ if key.starts_with('f') && key[1..].parse::<u8>().is_ok() => key.to_ascii_uppercase(),
        _ => return Err(Refusal::Unsupported),
    };
    let commanding = press.ctrl || press.alt || press.meta;
    // These are fine alone: nothing is typed with them.
    let standalone = matches!(
        name.as_str(),
        "Pause" | "ScrollLock" | "Menu" | "Print" | "Insert"
    ) || name.len() > 1 && name.starts_with('F');
    if !commanding && !standalone {
        return Err(Refusal::Typing);
    }
    let paste = match (press.ctrl, press.shift, press.alt, press.meta) {
        (true, _, false, false) => name == "V",
        (false, true, false, false) => name == "Insert",
        _ => false,
    };
    if paste {
        return Err(Refusal::Paste);
    }
    let mut spec = String::new();
    for (held, modifier) in [
        (press.ctrl, "Ctrl+"),
        (press.alt, "Alt+"),
        (press.shift, "Shift+"),
        (press.meta, "Meta+"),
    ] {
        if held {
            spec.push_str(modifier);
        }
    }
    spec.push_str(&name);
    match spec.parse::<Hotkey>() {
        Ok(_) => Ok(spec),
        Err(_) if press.ctrl && name == "Period" => Err(Refusal::KdeWhisper),
        Err(_) => Err(Refusal::Unsupported),
    }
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

    fn press(key: &str, modifiers: &str) -> Result<String, Refusal> {
        spec_of(&Press {
            key,
            ctrl: modifiers.contains('c'),
            shift: modifiers.contains('s'),
            alt: modifiers.contains('a'),
            meta: modifiers.contains('m'),
        })
    }

    #[test]
    fn captured_keys_become_specs_that_parse_back() {
        for (key, modifiers, spec) in [
            ("f9", "", "F9"),
            ("f19", "cs", "Ctrl+Shift+F19"),
            ("a", "m", "Meta+A"),
            ("!", "cs", "Ctrl+Shift+1"),
            ("+", "m", "Meta+Plus"),
            ("+", "ms", "Shift+Meta+Equal"),
            (">", "as", "Alt+Shift+Period"),
            ("space", "m", "Meta+Space"),
            ("scroll_lock", "", "ScrollLock"),
            ("pause", "", "Pause"),
            ("pageup", "a", "Alt+PageUp"),
            (".", "cs", "Ctrl+Shift+Period"),
        ] {
            assert_eq!(press(key, modifiers).as_deref(), Ok(spec), "{key}");
            assert!(spec.parse::<Hotkey>().is_ok(), "{spec}");
        }
        assert_eq!(code(&press("!", "cs").unwrap()), code("Ctrl+Shift+1"));
    }

    #[test]
    fn some_presses_are_refused() {
        for (key, modifiers, why) in [
            ("a", "", Refusal::Typing),
            ("a", "s", Refusal::Typing),
            ("space", "", Refusal::Typing),
            ("home", "", Refusal::Typing),
            ("insert", "s", Refusal::Paste),
            ("v", "c", Refusal::Paste),
            ("v", "cs", Refusal::Paste),
            (".", "c", Refusal::KdeWhisper),
            ("xf86audioplay", "", Refusal::Unsupported),
            ("xf86launch9", "", Refusal::Unsupported),
            ("escape", "c", Refusal::Unsupported),
            ("tab", "c", Refusal::Unsupported),
            ("f36", "", Refusal::Unsupported),
        ] {
            assert_eq!(press(key, modifiers), Err(why), "{key}");
        }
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
