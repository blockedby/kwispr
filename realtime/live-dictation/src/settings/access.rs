//! The page of access for other programs: the local URL and MCP for AI agents.

use super::code::{address, claude_command, client_config, codex_command, program, secret};
use super::controls::Segment;
use super::*;

use crate::{
    clients::{self, Client, Status},
    http,
};
use gpui::Focusable as _;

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
    /// The tab chosen by the user; `None` shows the first installed client.
    tab: Option<usize>,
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

/// What stands in the place of our entry.
fn other(command: Option<&str>, arguments: Option<&str>) -> String {
    match (command, arguments) {
        (_, Some("")) => "Ошибка в настройке kwispr: в конце команды нет «mcp»".into(),
        (_, Some(wrong)) => {
            format!("Ошибка в настройке kwispr: «{wrong}» вместо «mcp» в конце команды")
        }
        (Some(command), None) => format!("kwispr уже настроен на другое: {command}"),
        (None, None) => "kwispr уже настроен на другое".into(),
    }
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
        self.clients.tab = None;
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
            Some(id)
                if ["mcp-", "client-", "access-mcp"]
                    .iter()
                    .any(|p| id.starts_with(p)) =>
            {
                1 + lan
            }
            Some(_) => 0,
            None => return,
        };
        self.access_scroll.scroll_to_item(card);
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
        let address = self.code_block(
            "url-copy",
            "Скопировать адрес",
            address(http::url(port)),
            colors,
            cx,
        );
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
        let answers = match &self.state.answers {
            _ if self.state.config.remote.enabled => "Отвечает API.".into(),
            Some(model) => format!("Отвечает модель {model}."),
            None => "Модель не установлена.".into(),
        };
        let about = free.is_none().then(|| {
            div().flex_1().min_w_0().child(note(
                colors.muted,
                format!("{answers} Сменив порт, укажите новый адрес в своих программах."),
            ))
        });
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
            .children(free)
            .children(about);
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
            .children(self.sent_away(colors))
    }

    /// Requests from other programs leave the computer while the API is chosen.
    fn sent_away(&self, colors: Palette) -> Option<gpui::Div> {
        let remote = &self.state.config.remote;
        remote.enabled.then(|| {
            let host = crate::remote::target(&remote.url)
                .map_or_else(|_| remote.url.clone(), |target| target.host);
            note(
                colors.accent_text,
                format!("Выбрано распознавание через API: записи отправляются на {host}."),
            )
        })
    }

    /// What another device needs: an address and the key.
    fn network_section(&mut self, colors: Palette, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.state.config.api_lan {
            return None;
        }
        let port = self.state.config.api_port;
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
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(16.))
                            .line_height(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("С другого устройства"),
                    )
                    // Taller than the title, so it reaches into the card's padding.
                    .child(renew.my(px(-7.))),
            );
        let addresses = self.state.lan_addresses.clone();
        if addresses.is_empty() {
            card = card.child(note(
                colors.accent_text,
                "Сеть не найдена: подключите компьютер к домашней сети.",
            ));
        }
        for (index, ip) in addresses.into_iter().enumerate() {
            card = card.child(self.code_block(
                format!("lan-address-{index}"),
                "Скопировать адрес",
                address(format!("http://{ip}:{port}/v1")),
                colors,
                cx,
            ));
        }
        let key = self.state.config.api_key.clone();
        let key = self.code_block("lan-copy-key", "Скопировать ключ", secret(key), colors, cx);
        Some(
            card.child(key)
                .child(note(
                    colors.text,
                    "Ключ впишите как API key. Любой в этой сети, у кого он есть, может присылать \
                     записи. Соединение не шифруется.",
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
        let tab = self.tab();
        let tabs = self.tabs(tab, colors, cx);
        let shown = self.tween("mcp-fade", 1.);
        let content = self.tab_content(tab, colors, cx).opacity(0.2 + 0.8 * shown);
        section
            .child(div().child(
                "Нейронка получает текст из аудио и видео на этом компьютере. Микрофон ей недоступен.",
            ))
            .children(self.sent_away(colors))
            .child(tabs)
            .child(content)
    }

    fn entry(&self, client: Client) -> Option<&clients::Entry> {
        (self.clients.entries.iter().flatten()).find(|e| e.client == client)
    }

    /// The clients in their order, then the tab of other programs.
    fn tab(&self) -> usize {
        self.clients.tab.unwrap_or_else(|| {
            Client::ALL
                .iter()
                .position(|c| {
                    self.entry(*c)
                        .is_some_and(|e| e.status != Ok(Status::Missing))
                })
                .unwrap_or(0)
        })
    }

    /// The segmented choice; a dot marks a connected client.
    fn tabs(&mut self, tab: usize, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let connected = |client| {
            self.entry(client)
                .is_some_and(|e| e.status == Ok(Status::Connected))
        };
        let segments = vec![
            (
                Client::ClaudeCode.name(),
                132.,
                connected(Client::ClaudeCode),
            ),
            (Client::Codex.name(), 100., connected(Client::Codex)),
            ("Другая программа", 156., false),
        ];
        let bar = self.segmented("mcp-tab", tab, segments, colors, cx, |this, index, _| {
            if this.tab() != index {
                // The new content comes in from faint.
                this.tweens.insert(
                    "mcp-fade".into(),
                    Tween {
                        from: 0.,
                        to: 1.,
                        at: Instant::now(),
                    },
                );
            }
            this.clients.tab = Some(index);
            this.clients.confirm = None;
        });
        div().flex().child(bar)
    }

    fn tab_content(&mut self, tab: usize, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let column = div().flex().flex_col().gap(px(8.));
        let program = program();
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let Some(&client) = Client::ALL.get(tab) else {
            let block = self.code_block(
                "mcp-copy-json",
                "Скопировать настройку",
                client_config(&program),
                colors,
                cx,
            );
            return column
                .child(note(
                    colors.muted,
                    "Добавьте в настройки MCP своей программы",
                ))
                .child(block);
        };
        let code = match client {
            Client::ClaudeCode => claude_command(&program, home.as_deref()),
            Client::Codex => codex_command(&program, home.as_deref()),
        };
        let block = self.code_block(
            format!("mcp-copy-{tab}"),
            "Скопировать команду",
            code,
            colors,
            cx,
        );
        let entry = self.entry(client).cloned();
        let column = match entry {
            // Not asked yet: hold the place of the button.
            None => column.child(
                div()
                    .h(px(38.))
                    .flex()
                    .items_center()
                    .text_color(colors.muted)
                    .child("Проверяю…"),
            ),
            Some(entry) if entry.status == Ok(Status::Missing) => {
                return column
                    .child(note(
                        colors.muted,
                        format!("{} здесь не найден. Вставьте в терминале", client.name()),
                    ))
                    .child(block);
            }
            Some(entry) => {
                let connected = entry.status == Ok(Status::Connected);
                let row = self.client_row(&entry, colors, cx);
                let off = (!self.state.config.mcp).then(|| self.mcp_off(connected, colors, cx));
                column.children(off).child(row)
            }
        };
        column
            .child(note(colors.muted, "или вставьте в терминале").pt(px(4.)))
            .child(block)
    }

    /// A connected server answers nothing while the switch is off.
    fn mcp_off(&mut self, connected: bool, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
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
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(note(
                color,
                "MCP выключен: подключённая нейронка не получит ответа.",
            )))
            .child(on)
    }

    /// The state of an installed client and what can be done about it.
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
            (Ok(Status::Other { command, arguments }), _) => {
                (other(command.as_deref(), arguments.as_deref()), true)
            }
            (Ok(_), _) => ("Не подключён".to_string(), false),
            (Err(error), _) => (error.to_string(), true),
        };
        let dot = if bad {
            colors.accent_text
        } else if entry.status == Ok(Status::Connected) && busy.is_none() {
            colors.coral
        } else {
            faded(colors.muted, 0.45)
        };
        let mut row = div()
            .min_h(px(38.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_shrink_0().size(px(8.)).rounded(px(4.)).bg(dot))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .when(bad, |d| d.text_color(colors.accent_text))
                            .child(state),
                    )
                    .children(
                        (self.clients.added
                            && busy.is_none()
                            && entry.status == Ok(Status::Connected))
                        .then(|| {
                            note(
                                colors.muted,
                                "Уже открытые сессии увидят сервер после перезапуска.",
                            )
                        }),
                    )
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
                if label == "Подключить" {
                    Look::Primary
                } else {
                    Look::Plain
                },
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

    pub(super) fn access_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.back_button(colors, cx);
        let header = page_header(back, "Доступ для программ");
        // In the order Tab goes through them.
        let url = self.url_section(colors, cx);
        let network = self.network_section(colors, cx);
        let mcp = self.mcp_section(colors, cx);
        let blocks = [Some(url), network, Some(mcp)];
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
}
