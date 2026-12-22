//! The page of access for other programs: the local URL and MCP for AI agents.

use std::path::{Path, PathBuf};

use super::*;
use crate::http;
use gpui::{ClipboardItem, Focusable as _};

/// The port a user may type.
fn parse_port(text: &str) -> Result<u16, &'static str> {
    const RANGE: &str = "Введите число от 1024 до 65535.";
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RANGE);
    }
    match text.parse::<u16>() {
        Ok(port) if port >= 1024 => Ok(port),
        _ => Err(RANGE),
    }
}

/// The running program, as other programs have to start it.
fn program() -> PathBuf {
    let path = std::env::current_exe().unwrap_or_else(|_| "kwispr-live".into());
    // An update renames a new file into place, and the old one is then "(deleted)".
    match path.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(path) => path.into(),
        None => path,
    }
}

/// One word for a shell.
fn quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.into()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

fn claude_command(program: &Path) -> String {
    let program = quoted(&program.to_string_lossy());
    format!("claude mcp add --scope user kwispr -- {program} mcp")
}

fn client_config(program: &Path) -> String {
    let config = serde_json::json!({
        "mcpServers": {"kwispr": {"command": program.to_string_lossy(), "args": ["mcp"]}},
    });
    serde_json::to_string_pretty(&config).expect("plain values serialize")
}

fn note(color: gpui::Rgba, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(color)
        .child(text.into())
}

impl Settings {
    pub(super) fn port_focused(&self, window: &Window, cx: &App) -> bool {
        self.port.focus_handle(cx).is_focused(window)
    }

    /// What the page starts with each time it is opened.
    pub(super) fn reset_access(&mut self, cx: &mut Context<Self>) {
        let port = self.state.config.api_port.to_string();
        self.port.update(cx, |field, cx| field.set_text(&port, cx));
        self.port_problem = None;
        self.copied = None;
    }

    pub(super) fn apply_port(&mut self, cx: &mut Context<Self>) {
        match parse_port(self.port.read(cx).text()) {
            Ok(port) => {
                self.port_problem = None;
                self.send(Event::Change(Change::ApiPort(port)));
            }
            Err(problem) => self.port_problem = Some(problem),
        }
        cx.notify();
    }

    /// Brings the focused part of the page into view.
    pub(super) fn scroll_access(&self, focused: Option<&SharedString>, window: &Window, cx: &App) {
        let mcp = focused.is_some_and(|id| id.starts_with("mcp-") || *id == "access-mcp");
        if mcp {
            self.access_scroll.scroll_to_item(1);
        } else if focused.is_some() || self.port_focused(window, cx) {
            self.access_scroll.scroll_to_item(0);
        }
    }

    /// A button that puts `text` in the clipboard and says that it has.
    fn copier(
        &mut self,
        id: &'static str,
        label: &'static str,
        text: String,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let label = if self.copied == Some(id) {
            "Скопировано ✓"
        } else {
            label
        };
        self.button(
            id.into(),
            label,
            Look::Plain,
            colors,
            cx,
            move |this, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.copied = Some(id);
            },
        )
    }

    /// A section: its title, a line about its state and its switch.
    #[allow(clippy::too_many_arguments)]
    fn section(
        &mut self,
        id: &'static str,
        title: &'static str,
        status: (String, bool),
        on: bool,
        colors: Palette,
        cx: &mut Context<Self>,
        event: fn(bool) -> Event,
    ) -> gpui::Div {
        let (status, bad) = status;
        let dot = if bad {
            colors.accent_text
        } else if on {
            colors.coral
        } else {
            faded(colors.muted, 0.45)
        };
        let switch = self.switch(id, on, colors, cx, event);
        div()
            .mx(px(SIDE))
            .mb(px(GAP))
            .p(px(CARD_PADDING))
            .rounded(px(14.))
            .bg(colors.surface)
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(div().size(px(8.)).rounded(px(4.)).bg(dot))
                                    .child(note(
                                        if bad {
                                            colors.accent_text
                                        } else {
                                            colors.muted
                                        },
                                        status,
                                    )),
                            ),
                    )
                    .child(switch),
            )
    }

    /// A value in a box with its copy button beside it.
    fn value_row(
        &self,
        text: String,
        copy: gpui::Stateful<gpui::Div>,
        colors: Palette,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(38.))
                    .px(px(12.))
                    .rounded(px(10.))
                    .border(px(1.))
                    .border_color(colors.raised)
                    .flex()
                    .items_center()
                    .child(div().truncate().child(text)),
            )
            .child(copy)
    }

    fn url_section(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let on = self.state.config.api;
        let port = self.state.config.api_port;
        let status = match &self.state.api_error {
            _ if !on => ("Выключен".to_string(), false),
            Some(error) => (error.clone(), true),
            None => ("Работает на этом компьютере".to_string(), false),
        };
        let instead = self.state.port_instead.filter(|_| on);
        let section = self.section(
            "access-url",
            "Локальный URL",
            status,
            on,
            colors,
            cx,
            |on| Event::Change(Change::Api(on)),
        );
        let url = http::url(port);
        let copy = self.copier("url-copy", "Копировать", url.clone(), colors, cx);
        let address = self.value_row(url, copy, colors);
        let apply = self.button(
            "port-apply".into(),
            "Применить",
            Look::Plain,
            colors,
            cx,
            |this, _, cx| this.apply_port(cx),
        );
        let typed = self.port.read(cx).text().to_owned();
        let refused = self
            .state
            .port_refused
            .clone()
            .filter(|r| r.port.to_string() == typed);
        // What is wrong with the port, and a free one to take instead.
        let (problem, free) = match (self.port_problem, refused) {
            (Some(problem), _) => (Some(problem.to_string()), None),
            (None, Some(refused)) => (
                Some(format!("{} Прежний адрес остаётся.", refused.why)),
                refused.free,
            ),
            (None, None) => (None, instead),
        };
        let free = free.map(|free| {
            self.button(
                "port-free".into(),
                format!("Взять {free}"),
                Look::Plain,
                colors,
                cx,
                move |this, _, cx| {
                    this.port
                        .update(cx, |field, cx| field.set_text(&free.to_string(), cx));
                    this.apply_port(cx);
                },
            )
        });
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().w(px(44.)).child("Порт"))
            .child(div().w(px(96.)).child(self.port.clone()))
            .child(apply)
            .children(free);
        let answers = match &self.state.answers {
            Some(model) => format!("Сейчас на запросы отвечает модель {model}."),
            None => "Модель не установлена: скачайте её на странице «Модели».".into(),
        };
        section
            .child(address)
            .child(row)
            .children(problem.map(|text| note(colors.accent_text, text)))
            .child(note(
                colors.muted,
                "Если сменить порт, в уже настроенных программах укажите новый адрес.",
            ))
            .child(note(colors.muted, answers))
    }

    fn mcp_section(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let on = self.state.config.mcp;
        let status = match &self.state.mcp_error {
            _ if !on => ("Выключен".to_string(), false),
            Some(error) => (error.clone(), true),
            None => ("Включён: нейронки могут обращаться".to_string(), false),
        };
        let section = self.section(
            "access-mcp",
            "MCP для нейронок",
            status,
            on,
            colors,
            cx,
            |on| Event::Change(Change::Mcp(on)),
        );
        let program = program();
        let claude = self.copier(
            "mcp-claude",
            "Команда для Claude Code",
            claude_command(&program),
            colors,
            cx,
        );
        let json = self.copier(
            "mcp-json",
            "JSON для других программ",
            client_config(&program),
            colors,
            cx,
        );
        section
            .child(div().child(
                "Нейронка получает текст из аудио- или видеофайла на этом компьютере, \
                 без доступа к микрофону.",
            ))
            .child(div().flex().gap(px(8.)).child(claude).child(json))
            .child(note(
                colors.muted,
                format!("Программа: {}", program.display()),
            ))
    }

    /// The list of clients with «Подключить» buttons goes here, under the MCP section.
    fn clients_section(&mut self, _: Palette, _: &mut Context<Self>) -> Option<gpui::Div> {
        None
    }

    pub(super) fn access_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.back_button(colors, cx);
        let header = page_header(back, "Доступ для программ");
        // In the order Tab goes through them.
        let url = self.url_section(colors, cx);
        let mcp = self.mcp_section(colors, cx);
        let clients = self.clients_section(colors, cx);
        let blocks = [Some(url), Some(mcp), clients];
        let scroll = div()
            .id("access")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.access_scroll)
            .flex()
            .flex_col()
            .children(
                blocks
                    .into_iter()
                    .flatten()
                    .map(|b| div().flex_shrink_0().child(b)),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(faded_end(scroll, colors))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_port_is_checked() {
        for (text, port) in [("1024", 1024), ("19660", 19660), ("65535", 65535)] {
            assert_eq!(parse_port(text), Ok(port));
        }
        for bad in [
            "", "0", "80", "1023", "65536", "99999", "+2000", "20 00", "a",
        ] {
            assert!(parse_port(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_copied_commands_name_the_program() {
        let program = Path::new("/usr/bin/kwispr-live");
        assert_eq!(
            claude_command(program),
            "claude mcp add --scope user kwispr -- /usr/bin/kwispr-live mcp"
        );
        assert_eq!(quoted("/home/a b/it's"), r"'/home/a b/it'\''s'");
        let config: serde_json::Value = serde_json::from_str(&client_config(program)).unwrap();
        assert_eq!(
            config["mcpServers"]["kwispr"]["command"],
            "/usr/bin/kwispr-live"
        );
    }
}
