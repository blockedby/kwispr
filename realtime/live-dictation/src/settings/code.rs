//! A block of text to paste somewhere: dark in both themes, like the stage. A click anywhere
//! on it copies what it shows; a prompt is not part of that.

use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use super::*;
use gpui::{ClipboardItem, HighlightStyle, Role, StyledText};

/// How long «Скопировано» stays.
const COPIED: Duration = Duration::from_secs(2);

/// What a piece of the text is, for its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ink {
    /// The command, or a key of the JSON.
    Name,
    /// Flags and punctuation.
    Quiet,
}

pub(super) struct Code {
    pub text: String,
    spans: Vec<(Range<usize>, Ink)>,
    prompt: bool,
}

/// The running program, as other programs have to start it.
pub(super) fn program() -> PathBuf {
    let path = std::env::current_exe().unwrap_or_else(|_| "kwispr-live".into());
    // An update renames a new file into place, and the old one is then "(deleted)".
    match path.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(path) => path.into(),
        None => path,
    }
}

fn plain(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
}

/// One word for a shell.
fn quoted(text: &str) -> String {
    if plain(text) {
        text.into()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The program in a command: from `~` when a shell expands that to the same file.
fn word(program: &Path, home: Option<&Path>) -> String {
    home.filter(|home| home.parent().is_some())
        .and_then(|home| program.strip_prefix(home).ok())
        .and_then(Path::to_str)
        .filter(|rest| plain(rest))
        .map_or_else(
            || quoted(&program.to_string_lossy()),
            |rest| format!("~/{rest}"),
        )
}

/// A command whose own words end before ` -- `.
fn command(text: String) -> Code {
    let own = text.find(" -- ").map_or(text.len(), |at| at + 3);
    let mut spans = Vec::new();
    let mut at = 0;
    for (index, part) in text[..own].split(' ').enumerate() {
        if index == 0 {
            spans.push((0..part.len(), Ink::Name));
        } else if part.starts_with('-') {
            spans.push((at..at + part.len(), Ink::Quiet));
        }
        at += part.len() + 1;
    }
    Code {
        text,
        spans,
        prompt: true,
    }
}

pub(super) fn claude_command(program: &Path, home: Option<&Path>) -> Code {
    let program = word(program, home);
    command(format!(
        "claude mcp add --scope user kwispr -- {program} mcp"
    ))
}

pub(super) fn codex_command(program: &Path, home: Option<&Path>) -> Code {
    let program = word(program, home);
    command(format!("codex mcp add kwispr -- {program} mcp"))
}

/// The configuration of other clients; a program reads it, so the path is whole.
pub(super) fn client_config(program: &Path) -> Code {
    let path = serde_json::Value::from(program.to_string_lossy()).to_string();
    let text = format!(
        "{{\n  \"mcpServers\": {{\n    \"kwispr\": {{\n      \"command\": {path},\n      \
         \"args\": [\"mcp\"]\n    }}\n  }}\n}}"
    );
    let mut spans = Vec::new();
    let mut chars = text.char_indices();
    while let Some((start, c)) = chars.next() {
        if c == '"' {
            let mut end = text.len();
            while let Some((at, c)) = chars.next() {
                match c {
                    '\\' => {
                        chars.next();
                    }
                    '"' => {
                        end = at + 1;
                        break;
                    }
                    _ => {}
                }
            }
            if text[end..].starts_with(':') {
                spans.push((start..end, Ink::Name));
            }
        } else if "{}[]:,".contains(c) {
            spans.push((start..start + 1, Ink::Quiet));
        }
    }
    Code {
        text,
        spans,
        prompt: false,
    }
}

/// An address of the URL.
pub(super) fn address(url: String) -> Code {
    let scheme = url.find("//").map_or(0, |at| at + 2);
    Code {
        spans: vec![(0..scheme, Ink::Quiet)],
        text: url,
        prompt: false,
    }
}

pub(super) fn secret(key: String) -> Code {
    Code {
        text: key,
        spans: Vec::new(),
        prompt: false,
    }
}

/// A fixed-width family of this system; the interface font if there is none.
fn mono(cx: &App) -> SharedString {
    static FAMILY: OnceLock<SharedString> = OnceLock::new();
    FAMILY
        .get_or_init(|| {
            let installed = cx.text_system().all_font_names();
            [
                "JetBrains Mono",
                "Noto Sans Mono",
                "DejaVu Sans Mono",
                "Liberation Mono",
                "Adwaita Mono",
                "Hack",
            ]
            .into_iter()
            .map(String::from)
            .chain(installed.iter().filter(|n| n.ends_with(" Mono")).cloned())
            .find(|name| installed.contains(name))
            .map_or(FONT.into(), SharedString::from)
        })
        .clone()
}

impl Settings {
    /// The block, which is one button. `id` names it, `label` says what it copies.
    pub(super) fn code_block(
        &mut self,
        id: impl Into<SharedString>,
        label: &'static str,
        code: Code,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let id: SharedString = id.into();
        // Its own colours: those of the dark theme, on a surface set into the card.
        let ink = theme::palette(true);
        let (ground, lit) = if colors.dark {
            (rgb(0x090a0d), rgb(0x0f1115))
        } else {
            (ink.surface, ink.raised)
        };
        let done = self.copied.as_ref() == Some(&id);
        let text = code.text.clone();
        let copied = id.clone();
        // A short line has room for the hint beside it, and so has the last line of the
        // configuration, which is a lone brace. Under a command it gets its own.
        let lines = code.text.contains('\n');
        let single = !code.prompt && !lines;
        let highlights = code.spans.into_iter().map(|(range, kind)| {
            let color = match kind {
                Ink::Name => ink.accent_text,
                Ink::Quiet => ink.muted,
            };
            let style = HighlightStyle {
                color: Some(color.into()),
                ..Default::default()
            };
            (range, style)
        });
        let body = StyledText::new(code.text).with_highlights(highlights);
        let hint = div()
            .flex_shrink_0()
            .flex()
            .justify_end()
            .font_family(FONT)
            .text_size(px(11.))
            .line_height(px(14.))
            .text_color(if done { ink.accent_text } else { ink.muted })
            .child(if done {
                "Скопировано ✓"
            } else {
                "Нажмите, чтобы скопировать"
            });
        let text_row = div()
            .flex_1()
            .min_w_0()
            .flex()
            .gap(px(8.))
            .when(code.prompt, |row| {
                row.child(div().flex_shrink_0().text_color(ink.muted).child("$"))
            })
            .child(div().flex_1().min_w_0().child(body));
        self.pressable(id, colors, cx, move |this, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            this.copied = Some(copied.clone());
            let copied = copied.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COPIED).await;
                let _ = this.update(cx, |this, cx| {
                    if this.copied.as_ref() == Some(&copied) {
                        this.copied = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        })
        .role(Role::Button)
        .aria_label(if done {
            "Скопировано"
        } else {
            label
        })
        .px(px(12.))
        .py(px(8.))
        .rounded(px(10.))
        .bg(ground)
        .border_color(ink.raised)
        .hover(move |style| style.bg(lit))
        // The ring of this theme would be lost on the dark ground.
        .focus_visible(move |style| style.border_color(ink.accent_text))
        .relative()
        .flex()
        .map(|block| {
            if single {
                block.items_center().gap(px(12.))
            } else {
                block.flex_col().gap(px(4.))
            }
        })
        .font_family(mono(cx))
        .text_size(px(12.))
        .line_height(px(20.))
        .text_color(ink.text)
        .child(text_row)
        .child(if lines {
            hint.absolute().right(px(12.)).bottom(px(8.))
        } else {
            hint
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = "/home/me/.local/share/kwispr-live/bin/kwispr-live";

    #[test]
    fn a_command_starts_from_home_only_when_a_shell_expands_it() {
        let home = Some(Path::new("/home/me"));
        assert_eq!(
            claude_command(Path::new(PROGRAM), home).text,
            "claude mcp add --scope user kwispr -- \
             ~/.local/share/kwispr-live/bin/kwispr-live mcp"
        );
        assert_eq!(
            codex_command(Path::new("/usr/bin/kwispr-live"), home).text,
            "codex mcp add kwispr -- /usr/bin/kwispr-live mcp"
        );
        // Inside quotes `~` would stay as it is.
        assert_eq!(
            word(Path::new("/home/me/a b/it's"), home),
            r"'/home/me/a b/it'\''s'"
        );
        assert_eq!(word(Path::new("/home/meow/k"), home), "/home/meow/k");
        for home in [None, Some(Path::new("/"))] {
            assert_eq!(word(Path::new(PROGRAM), home), PROGRAM);
        }
    }

    #[test]
    fn the_configuration_names_the_whole_path() {
        for path in [PROGRAM, "/a \"b\": c\\d/kwispr-live"] {
            let code = client_config(Path::new(path));
            let config: serde_json::Value = serde_json::from_str(&code.text).unwrap();
            assert_eq!(config["mcpServers"]["kwispr"]["command"], path);
            assert!(code.text.contains("\"args\": [\"mcp\"]"));
            let keys: Vec<_> = (code.spans.iter())
                .filter(|(_, ink)| *ink == Ink::Name)
                .map(|(range, _)| &code.text[range.clone()])
                .collect();
            assert_eq!(
                keys,
                ["\"mcpServers\"", "\"kwispr\"", "\"command\"", "\"args\""]
            );
        }
    }
}
