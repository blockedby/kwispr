//! Versions: the control at the top of the window and the page where an update is
//! agreed to, watched and followed by a restart.

use super::*;
use crate::update::Stage;
use models::Look;

impl Settings {
    /// The version, and next to it whatever there is to say about a newer one.
    pub(super) fn version_control(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let update = &self.state.update;
        let version = if update.covered {
            format!("Версия {}", crate::VERSION)
        } else {
            format!("Версия {} · эта копия обновляется отдельно", crate::VERSION)
        };
        let label = match (&update.stage, &update.offer) {
            (Stage::Running { .. }, _) => Some("Идёт обновление…".into()),
            (Stage::Failed { .. }, _) => Some("Обновить не получилось".into()),
            (Stage::Installed { version }, _) => {
                Some(format!("Установлена {version} · Перезапустить"))
            }
            (Stage::Idle, Some(offer)) => {
                Some(format!("Доступна версия {} · Обновить", offer.version))
            }
            (Stage::Idle, None) => None,
        };
        let open = label.map(|label| {
            self.pressable("update-open", colors, cx, |this, window, cx| {
                this.show_page(Some(Sub::Update), window, cx)
            })
            .h(px(28.))
            .px(px(10.))
            .rounded(px(14.))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .bg(colors.raised)
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.accent_text)
            .hover(move |style| style.text_color(colors.text))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(label)
        });
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .text_color(colors.muted)
                    .child(version),
            )
            .children(open)
    }

    pub(super) fn update_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.back_button(colors, cx);
        let header = page_header(back, "Обновление");
        let update = self.state.update.clone();
        let busy = self.state.busy;
        let text = |color: gpui::Rgba, words: String| div().text_color(color).child(words);
        let mut lines = Vec::new();
        let mut details = Vec::new();
        let mut actions = Vec::new();
        match (&update.stage, &update.offer) {
            (Stage::Running { version, words, .. }, _) => {
                lines.push(text(colors.text, format!("Обновляю до версии {version}")));
                lines.push(text(colors.accent_text, (*words).into()));
                lines.push(text(
                    colors.muted,
                    "Окно можно закрыть: обновление продолжится, а диктовать можно как обычно."
                        .into(),
                ));
                if let Stage::Running { log, .. } = &update.stage {
                    details.clone_from(log);
                }
            }
            (Stage::Installed { version }, _) => {
                lines.push(text(colors.text, format!("Версия {version} установлена.")));
                lines.push(text(
                    colors.muted,
                    if busy {
                        "Сначала закончите диктовку, потом перезапустите.".into()
                    } else if self.state.files.iter().any(|file| file.active()) {
                        "Идёт расшифровка файлов: перезапустить можно, когда она закончится.".into()
                    } else {
                        "Чтобы работать в ней, перезапустите Kwispr Live.".into()
                    },
                ));
                actions.push(("restart", "Перезапустить", Look::Primary));
            }
            (
                Stage::Failed {
                    reason,
                    details: said,
                },
                offer,
            ) => {
                lines.push(text(colors.text, (*reason).into()));
                details.clone_from(said);
                if offer.is_some() {
                    actions.push(("install", "Повторить", Look::Primary));
                }
            }
            (Stage::Idle, Some(offer)) => {
                lines.push(text(
                    colors.text,
                    format!(
                        "Вышла версия {}. Сейчас работает {}.",
                        offer.version,
                        crate::VERSION
                    ),
                ));
                let how = if update.source {
                    "Исходный код скачается с GitHub, проверится по контрольной сумме и соберётся \
                     на этом компьютере. Это долго, обычно 10–30 минут; диктовать в это время \
                     можно. Система может спросить пароль."
                } else {
                    "Пакет скачается с GitHub, проверится по контрольной сумме и установится. \
                     Система спросит пароль."
                };
                lines.push(text(colors.muted, how.into()));
                if busy {
                    lines.push(text(colors.muted, "Сначала закончите диктовку.".into()));
                }
                actions.push(("install", "Обновить", Look::Primary));
                actions.push(("later", "Не сейчас", Look::Quiet));
            }
            (Stage::Idle, None) => lines.push(text(
                colors.text,
                format!("Новее версии {} ничего нет.", crate::VERSION),
            )),
        }
        let buttons: Vec<_> = actions
            .into_iter()
            .map(|(id, label, look)| {
                self.button(
                    format!("update-{id}"),
                    label,
                    look,
                    colors,
                    cx,
                    move |this, window, cx| match id {
                        "install" => this.send(Event::InstallUpdate),
                        "restart" => this.send(Event::Restart),
                        _ => this.show_page(None, window, cx),
                    },
                )
            })
            .collect();
        let details = (!details.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .rounded(px(10.))
                .bg(colors.raised)
                .p(px(10.))
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(colors.muted)
                .children(details.into_iter().map(|line| div().child(line)))
        });
        let card = div()
            .mx(px(SIDE))
            .rounded(px(14.))
            .bg(colors.surface)
            .p(px(CARD_PADDING))
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(lines)
            .children(details)
            .when(!buttons.is_empty(), |card| {
                card.child(div().flex().gap(px(8.)).children(buttons))
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(card)
    }
}
