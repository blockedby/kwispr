//! The page of access for other programs: the local URL and MCP for AI agents.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use super::controls::Segment;
use super::*;

use crate::{
    clients::{self, Client, Status},
    http,
};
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

fn codex_command(program: &Path) -> String {
    let program = quoted(&program.to_string_lossy());
    format!("codex mcp add kwispr -- {program} mcp")
}

/// A fixed-width family of this system; the interface font if there is none.
fn mono(cx: &App) -> SharedString {
    static FAMILY: OnceLock<SharedString> = OnceLock::new();
    FAMILY
        .get_or_init(|| {
            let installed = cx.text_system().all_font_names();
            [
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

/// The AI clients of this computer, as the page knows them.
#[derive(Default)]
pub(super) struct Clients {
    /// `None` until they have been asked.
    entries: Option<Vec<clients::Entry>>,
    /// Calls under way, and whether each one connects.
    busy: Vec<(Client, bool)>,
    failed: Vec<(Client, clients::Error)>,
    /// The client whose foreign entry waits for a yes.
    pub(super) confirm: Option<Client>,
    /// One was connected since the page was opened.
    added: bool,
    /// Grows with every question, so that a late answer is dropped.
    asked: u64,
}

impl Clients {
    fn busy(&self, client: Client) -> Option<bool> {
        (self.busy.iter())
            .find(|(c, _)| *c == client)
            .map(|(_, connecting)| *connecting)
    }
}

fn client_button(kind: &str, client: Client) -> String {
    let index = Client::ALL.iter().position(|c| *c == client).unwrap_or(0);
    format!("client-{kind}-{index}")
}

impl Settings {
    /// Asks every client for its state. Not on a timer: the question starts our server.
    fn ask_clients(&mut self, cx: &mut Context<Self>) {
        self.clients.asked += 1;
        let asked = self.clients.asked;
        let answer = clients::list(program());
        cx.spawn(async move |this, cx| {
            let Ok(entries) = answer.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.clients.asked == asked {
                    this.clients.entries = Some(entries);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Connects or disconnects; `replace` only after the user's yes.
    fn change_client(
        &mut self,
        client: Client,
        connecting: bool,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        if self.clients.busy(client).is_some() {
            return;
        }
        self.clients.busy.push((client, connecting));
        self.clients.failed.retain(|(c, _)| *c != client);
        let answer = if connecting {
            clients::connect(client, program(), replace)
        } else {
            clients::disconnect(client, program())
        };
        cx.spawn(async move |this, cx| {
            let result = answer.await.unwrap_or(Err(clients::Error::Failed));
            let Ok(list) = this.update(cx, |this, _| {
                match result {
                    Ok(()) => this.clients.added |= connecting,
                    Err(error) => this.clients.failed.push((client, error)),
                }
                this.clients.asked += 1;
                clients::list(program())
            }) else {
                return;
            };
            // Busy until the new state is known.
            let entries = list.await;
            let _ = this.update(cx, |this, cx| {
                this.clients.busy.retain(|(c, _)| *c != client);
                if let Ok(entries) = entries {
                    this.clients.entries = Some(entries);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn keep_client(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(client) = self.clients.confirm.take() {
            let handle = self.handle(&client_button("act", client).into(), cx);
            window.focus(&handle, cx);
            cx.notify();
        }
    }

    pub(super) fn port_focused(&self, window: &Window, cx: &App) -> bool {
        self.port.focus_handle(cx).is_focused(window)
    }

    /// What the page starts with each time it is opened.
    pub(super) fn reset_access(&mut self, cx: &mut Context<Self>) {
        let port = self.state.config.api_port.to_string();
        self.port.update(cx, |field, cx| field.set_text(&port, cx));
        self.port_problem = None;
        self.copied = None;
        self.clients.confirm = None;
        self.clients.added = false;
        self.clients.failed.clear();
        self.ask_clients(cx);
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
        let lan = usize::from(self.state.config.api_lan);
        let card = match focused {
            _ if self.port_focused(window, cx) => 0,
            Some(id) if id.starts_with("lan-") => lan,
            Some(id) if id.starts_with("mcp-") || *id == "access-mcp" => 1 + lan,
            Some(id) if id.starts_with("client-") => 2 + lan,
            // Under the clients, when any are listed.
            Some(id) if id.starts_with("manual-") => {
                let listed = (self.clients.entries.iter().flatten())
                    .any(|e| e.status != Ok(Status::Missing));
                2 + lan + usize::from(listed)
            }
            Some(_) => 0,
            None => return,
        };
        self.access_scroll.scroll_to_item(card);
    }

    /// A button that puts `text` in the clipboard and says that it has.
    fn copier(
        &mut self,
        id: impl Into<SharedString>,
        label: &'static str,
        text: String,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let id: SharedString = id.into();
        let label = if self.copied.as_ref() == Some(&id) {
            "Скопировано ✓"
        } else {
            label
        };
        self.button(
            id.to_string(),
            label,
            Look::Plain,
            colors,
            cx,
            move |this, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.copied = Some(id.clone());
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
            None if self.state.config.api_lan => (
                "Работает на этом компьютере и в локальной сети".to_string(),
                false,
            ),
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
        let remote = &self.state.config.remote;
        let answers = match &self.state.answers {
            Some(_) if remote.enabled => format!(
                "Сейчас запросы распознаются через API: записи уходят на {}.",
                crate::remote::target(&remote.url).map_or_else(|_| remote.url.clone(), |t| t.host)
            ),
            Some(model) => format!("Сейчас на запросы отвечает модель {model}."),
            None => "Модель не установлена: скачайте её на странице «Модели».".into(),
        };
        let lan = self.state.config.api_lan;
        let reach = [
            (false, "Только этот компьютер", 184.),
            (true, "Локальная сеть", 136.),
        ]
        .into_iter()
        .map(|(value, label, width)| Segment {
            label,
            width,
            change: Change::ApiLan(value),
            selected: value == lan,
        })
        .collect();
        let reach = div().flex().child(self.pill("reach", reach, colors, cx));
        section
            .child(reach)
            .child(address)
            .child(row)
            .children(problem.map(|text| note(colors.accent_text, text)))
            .child(note(
                colors.muted,
                "Если сменить порт, в уже настроенных программах укажите новый адрес.",
            ))
            .child(note(colors.muted, answers))
    }

    /// What another device needs: an address and the key.
    fn network_section(&mut self, colors: Palette, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.state.config.api_lan {
            return None;
        }
        let port = self.state.config.api_port;
        let mut card = div()
            .mx(px(SIDE))
            .mb(px(GAP))
            .p(px(CARD_PADDING))
            .rounded(px(14.))
            .bg(colors.surface)
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("С другого устройства"),
            );
        let addresses = self.state.lan_addresses.clone();
        if addresses.is_empty() {
            card = card.child(note(
                colors.accent_text,
                "Сеть не найдена: подключите компьютер к домашней сети.",
            ));
        }
        for (index, ip) in addresses.into_iter().enumerate() {
            let url = format!("http://{ip}:{port}/v1");
            let copy = self.copier(
                format!("lan-address-{index}"),
                "Копировать",
                url.clone(),
                colors,
                cx,
            );
            card = card.child(self.value_row(url, copy, colors));
        }
        let key = self.state.config.api_key.clone();
        let copy = self.copier("lan-copy-key", "Копировать", key.clone(), colors, cx);
        let renew = self.button(
            "lan-new-key".into(),
            "Новый ключ",
            Look::Quiet,
            colors,
            cx,
            |this, _, _| {
                this.copied = None;
                this.send(Event::NewApiKey);
            },
        );
        let key = self.value_row(key, copy, colors);
        let caption = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(note(
                colors.muted,
                "Ключ: в программах OpenAI впишите его как API key.",
            ))
            .child(renew);
        Some(
            card.child(caption)
                .child(key)
                .child(note(
                    colors.text,
                    "Любой в этой сети, у кого есть ключ, может присылать записи на распознавание. \
                 Соединение не шифруется.",
                ))
                .child(note(
                    colors.muted,
                    format!(
                        "Если не подключается, проверьте, не закрыт ли порт {port} брандмауэром."
                    ),
                )),
        )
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
        section.child(div().child(
            "Нейронка получает текст из аудио- или видеофайла на этом компьютере, \
             без доступа к микрофону.",
        ))
    }

    /// A text to paste somewhere, shown whole, with the button that copies exactly it.
    fn snippet(
        &mut self,
        id: &'static str,
        label: &'static str,
        text: String,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let family = mono(cx);
        // Wide enough for «Скопировано», so that the text beside it does not move.
        let copy = self
            .copier(id, "Копировать", text.clone(), colors, cx)
            .w(px(136.));
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(note(colors.muted, label))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        // Long lines wrap: nothing is cut off.
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(12.))
                            .py(px(9.))
                            .rounded(px(10.))
                            .bg(colors.base)
                            .border(px(1.))
                            .border_color(colors.raised)
                            .font_family(family)
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .child(text),
                    )
                    .child(copy),
            )
    }

    /// The same connection made by hand.
    fn manual_section(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let program = program();
        let claude = self.snippet(
            "manual-claude",
            "Claude Code. Вставьте в терминале:",
            claude_command(&program),
            colors,
            cx,
        );
        let codex = self.snippet(
            "manual-codex",
            "Codex. Вставьте в терминале:",
            codex_command(&program),
            colors,
            cx,
        );
        let json = self.snippet(
            "manual-json",
            "Другие программы. Добавьте это в настройки MCP своей программы:",
            client_config(&program),
            colors,
            cx,
        );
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
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Настроить вручную"),
            )
            .child(claude)
            .child(codex)
            .child(json)
    }

    /// One installed client: its name, what it has under our name and what can be done.
    fn client_row(
        &mut self,
        entry: &clients::Entry,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let client = entry.client;
        let busy = self.clients.busy(client);
        let failed = (self.clients.failed.iter())
            .find(|(c, _)| *c == client)
            .map(|(_, error)| *error);
        let confirming = self.clients.confirm == Some(client) && busy.is_none();
        let (state, bad) = match (&entry.status, busy) {
            (_, Some(true)) => ("Подключаю…".to_string(), false),
            (_, Some(false)) => ("Отключаю…".to_string(), false),
            (Ok(Status::Connected), _) => ("Подключён".to_string(), false),
            (Ok(Status::Other { command }), _) => {
                let what = match command {
                    Some(command) => format!(": {command}"),
                    None => String::new(),
                };
                (format!("kwispr уже настроен на другое{what}"), true)
            }
            (Ok(_), _) => ("Не подключён".to_string(), false),
            (Err(error), _) => (error.to_string(), true),
        };
        let mut row = div().flex().items_center().gap(px(8.)).child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().font_weight(FontWeight::MEDIUM).child(client.name()))
                .child(note(
                    if bad {
                        colors.accent_text
                    } else {
                        colors.muted
                    },
                    state,
                ))
                // A failed call, unless the state line already says the same.
                .children(
                    failed
                        .filter(|error| entry.status != Err(*error) && busy.is_none())
                        .map(|error| note(colors.accent_text, error.to_string())),
                ),
        );
        if !confirming {
            let label = match (&entry.status, busy) {
                (_, Some(_)) => "Подождите…",
                (Ok(Status::Connected), _) => "Отключить",
                (Ok(Status::Other { .. }), _) => "Заменить",
                (Ok(_), _) => "Подключить",
                (Err(_), _) => "Повторить",
            };
            let status = entry.status.clone();
            let button = self.button(
                client_button("act", client),
                label,
                Look::Plain,
                colors,
                cx,
                move |this, window, cx| match &status {
                    _ if this.clients.busy(client).is_some() => {}
                    Ok(Status::Connected) => this.change_client(client, false, false, cx),
                    Ok(Status::Other { .. }) => {
                        this.clients.confirm = Some(client);
                        let keep = client_button("keep", client).into();
                        let handle = this.handle(&keep, cx);
                        window.focus(&handle, cx);
                    }
                    Ok(_) => this.change_client(client, true, false, cx),
                    Err(_) => this.ask_clients(cx),
                },
            );
            return row.child(button);
        }
        let keep = self.button(
            client_button("keep", client),
            "Оставить",
            Look::Plain,
            colors,
            cx,
            |this, window, cx| this.keep_client(window, cx),
        );
        let replace = self.button(
            client_button("replace", client),
            "Да, заменить",
            Look::Primary,
            colors,
            cx,
            move |this, window, cx| {
                this.keep_client(window, cx);
                this.change_client(client, true, true, cx);
            },
        );
        row = row.child(keep).child(replace);
        div().flex().flex_col().gap(px(6.)).child(row).child(note(
            colors.text,
            format!(
                "Заменить настройку kwispr в {}? Прежняя пропадёт.",
                client.name()
            ),
        ))
    }

    /// The installed clients with their buttons; nothing when there is none.
    fn clients_section(&mut self, colors: Palette, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let installed: Vec<_> = (self.clients.entries.iter().flatten())
            .filter(|entry| entry.status != Ok(Status::Missing))
            .cloned()
            .collect();
        if installed.is_empty() {
            return None;
        }
        let connected = installed.iter().any(|e| e.status == Ok(Status::Connected));
        let mut card = div()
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
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Подключить нейронку"),
            );
        // A connected server answers nothing while the switch is off.
        if !self.state.config.mcp {
            let on = self.button(
                "client-mcp-on".into(),
                "Включить MCP",
                Look::Plain,
                colors,
                cx,
                |this, _, _| this.send(Event::Change(Change::Mcp(true))),
            );
            let color = if connected {
                colors.accent_text
            } else {
                colors.muted
            };
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(note(
                        color,
                        "MCP выключен: подключённая нейронка не получит ответа.",
                    )))
                    .child(on),
            );
        }
        for entry in &installed {
            card = card.child(self.client_row(entry, colors, cx));
        }
        if self.clients.added {
            card = card.child(note(
                colors.muted,
                "Уже открытые сессии увидят сервер после перезапуска.",
            ));
        }
        Some(card)
    }

    pub(super) fn access_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.back_button(colors, cx);
        let header = page_header(back, "Доступ для программ");
        // In the order Tab goes through them.
        let url = self.url_section(colors, cx);
        let network = self.network_section(colors, cx);
        let mcp = self.mcp_section(colors, cx);
        let clients = self.clients_section(colors, cx);
        let manual = self.manual_section(colors, cx);
        let blocks = [Some(url), network, Some(mcp), clients, Some(manual)];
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
        assert_eq!(
            codex_command(program),
            "codex mcp add kwispr -- /usr/bin/kwispr-live mcp"
        );
        assert_eq!(quoted("/home/a b/it's"), r"'/home/a b/it'\''s'");
        let config: serde_json::Value = serde_json::from_str(&client_config(program)).unwrap();
        assert_eq!(
            config["mcpServers"]["kwispr"]["command"],
            "/usr/bin/kwispr-live"
        );
    }
}
