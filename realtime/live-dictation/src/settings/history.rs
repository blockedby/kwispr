//! The page of what was recognized before: a click on a text copies it.

use gpui::{ClipboardItem, Role};

use super::*;
use crate::history::{Entry, day, now, time};

/// So many texts are shown at first, and so many more at each request.
const PAGE: usize = 100;
/// A long text is shown up to here; the copy is whole.
const LINES: usize = 3;
const CHARS: usize = 400;
const COPIED: Duration = Duration::from_secs(2);
/// Wide enough for a time of day.
const TIME_WIDTH: f32 = 44.;
const CROSS: f32 = 28.;

/// What the page keeps between frames.
#[derive(Default)]
pub(super) struct HistoryView {
    scroll: ScrollHandle,
    /// The removal of everything waits for a yes.
    pub(super) clearing: bool,
    /// How many times more texts were asked for.
    more: usize,
    /// Child of the list by the id of its entry, to bring a focused row into view.
    rows: Vec<(u64, usize)>,
}

fn muted(colors: Palette, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(colors.muted)
        .child(text.into())
}

/// The beginning of a text on one line, as much as is ever shown.
fn beginning(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if out.len() > CHARS * 2 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().take(CHARS));
    }
    out
}

/// `сегодня в 14:05`.
fn moment(at: u64, now: u64) -> String {
    format!("{} в {}", day(at, now).to_lowercase(), time(at))
}

impl Settings {
    /// What the main page says about the history.
    pub(super) fn history_line(&self) -> String {
        match self.state.history.last() {
            Some(entry) => format!("Последняя — {}", moment(entry.at, now())),
            None if self.state.config.history => "Пока пусто".into(),
            None => "Выключена".into(),
        }
    }

    pub(super) fn keep_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.clearing = false;
        let handle = self.handle(&"history-clear".into(), cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(super) fn scroll_history(&self, focused: &str) {
        let id = focused
            .strip_prefix("history-")
            .and_then(|rest| rest.rsplit('-').next()?.parse::<u64>().ok());
        if let Some((_, child)) = self.history.rows.iter().find(|(row, _)| Some(*row) == id) {
            self.history.scroll.scroll_to_item(*child);
        }
    }

    fn history_row(&mut self, entry: &Entry, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let id = entry.id;
        let key: SharedString = format!("history-copy-{id}").into();
        let done = self.copied.as_ref() == Some(&key);
        let copied = key.clone();
        let text = self
            .pressable(key, colors, cx, move |this, _, cx| {
                let Some(entry) = this.state.history.iter().find(|e| e.id == id) else {
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(entry.text.clone()));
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
                "Скопировать текст"
            })
            .relative()
            .flex_1()
            .min_w_0()
            .px(px(CARD_PADDING - 2.))
            .py(px(8.))
            .flex()
            .gap(px(8.))
            .hover(move |style| style.bg(colors.surface))
            .child(
                muted(colors, time(entry.at))
                    .w(px(TIME_WIDTH))
                    .flex_shrink_0()
                    // On the line of the text, or of the name above it.
                    .when(entry.file.is_none(), |d| d.pt(px(3.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(
                        (entry.file.clone()).map(|name| muted(colors, name).truncate().pb(px(2.))),
                    )
                    .child(
                        div()
                            .line_height(px(22.))
                            .line_clamp(LINES)
                            .text_ellipsis()
                            .child(beginning(&entry.text)),
                    ),
            )
            .when(done, |row| {
                row.child(
                    div()
                        .absolute()
                        .right(px(6.))
                        .top(px(6.))
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(12.))
                        .bg(colors.raised)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(colors.accent_text)
                        .child("Скопировано ✓"),
                )
            });
        let cross = self
            .pressable(
                format!("history-forget-{id}"),
                colors,
                cx,
                move |this, _, _| this.send(Event::Forget(Some(id))),
            )
            .role(Role::Button)
            .aria_label("Удалить из истории")
            .size(px(CROSS))
            .flex_shrink_0()
            .mt(px(5.))
            .rounded(px(CROSS / 2.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(20.))
            .line_height(px(20.))
            .text_color(faded(colors.muted, 0.6))
            .hover(move |style| style.bg(colors.raised).text_color(colors.text))
            .child("×");
        div()
            .mx(px(SIDE))
            // The cross itself, not its box, ends where the switch above does.
            .pr(px(CARD_PADDING - 11.))
            .flex()
            .items_start()
            .gap(px(4.))
            .child(text)
            .child(cross)
    }

    pub(super) fn history_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let entries = self.state.history.clone();
        let on = self.state.config.history;
        let back = self.back_button(colors, cx);
        let mut header = page_header(back, "История");
        if self.history.clearing && !entries.is_empty() {
            let keep = self.button(
                "history-keep".into(),
                "Оставить",
                Look::Plain,
                colors,
                cx,
                |this, window, cx| this.keep_history(window, cx),
            );
            let confirm = self.button(
                "history-confirm".into(),
                "Удалить всё",
                Look::Primary,
                colors,
                cx,
                |this, window, cx| {
                    this.history.clearing = false;
                    this.send(Event::Forget(None));
                    let handle = this.handle(&"back".into(), cx);
                    window.focus(&handle, cx);
                },
            );
            header = header.child(keep).child(confirm);
        } else if !entries.is_empty() {
            header = header.child(self.button(
                "history-clear".into(),
                "Очистить",
                Look::Quiet,
                colors,
                cx,
                |this, window, cx| {
                    this.history.clearing = true;
                    let handle = this.handle(&"history-keep".into(), cx);
                    window.focus(&handle, cx);
                },
            ));
        }
        let inset = if self.history.clearing {
            0.
        } else {
            QUIET_INSET
        };
        let header = header.pr(px(SIDE + CARD_PADDING - inset));

        let switch = self.switch("history", on, colors, cx, |on| {
            Event::Change(Change::History(on))
        });
        let (hint, bad) = if self.state.history_failed {
            ("Не получилось записать историю на диск.", true)
        } else {
            (
                "Диктовки и ваши файлы за 30 дней. Только на этом компьютере.",
                false,
            )
        };
        let keeping = card_row(
            "Сохранять историю",
            muted(colors, hint).when(bad, |d| d.text_color(colors.accent_text)),
            switch,
            colors,
        );

        let mut list: Vec<AnyElement> = Vec::new();
        self.history.rows.clear();
        let now = now();
        let shown = PAGE * (self.history.more + 1);
        let mut last = String::new();
        for entry in entries.iter().rev().take(shown) {
            let day = day(entry.at, now);
            if day != last {
                let hint = last.is_empty().then(|| {
                    muted(colors, "Нажмите на текст, чтобы скопировать").pr(px(CARD_PADDING))
                });
                list.push(
                    div()
                        .pl(px(SIDE + CARD_PADDING))
                        .pr(px(SIDE))
                        .pt(px(14.))
                        .pb(px(4.))
                        .flex()
                        .justify_between()
                        .child(muted(colors, day.to_uppercase()).font_weight(FontWeight::SEMIBOLD))
                        .children(hint)
                        .into_any_element(),
                );
                last = day;
            }
            self.history.rows.push((entry.id, list.len()));
            list.push(self.history_row(entry, colors, cx).into_any_element());
        }
        if entries.len() > shown {
            let more = self.button(
                "history-more".into(),
                "Показать ещё",
                Look::Plain,
                colors,
                cx,
                |this, _, _| this.history.more += 1,
            );
            list.push(
                div()
                    .py(px(12.))
                    .flex()
                    .justify_center()
                    .child(more)
                    .into_any_element(),
            );
        }
        if entries.is_empty() {
            let (title, text) = if on {
                (
                    "Пока пусто",
                    "Здесь появится то, что вы надиктуете. Любой текст можно будет скопировать.",
                )
            } else {
                (
                    "История выключена",
                    "Новые тексты не сохраняются. Последний всё равно можно скопировать \
                     из меню в трее, пока программа запущена.",
                )
            };
            list.push(
                div()
                    .pt(px(48.))
                    .px(px(SIDE + CARD_PADDING))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .text_center()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().max_w(px(460.)).text_color(colors.muted).child(text))
                    .into_any_element(),
            );
        }
        let scroll = div()
            .id("history-list")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.history.scroll)
            .flex()
            .flex_col()
            .pb(px(18.))
            .children(list.into_iter().map(|row| div().flex_shrink_0().child(row)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_shrink_0().px(px(SIDE)).child(keeping))
            .child(faded_end(scroll, colors))
    }
}

/// A card of one row: a label with a line under it, and a control at the end.
pub(super) fn card_row(
    label: &'static str,
    line: gpui::Div,
    control: impl IntoElement,
    colors: Palette,
) -> gpui::Div {
    div()
        .rounded(px(14.))
        .bg(colors.surface)
        .px(px(CARD_PADDING))
        .py(px(10.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(label)
                .child(line),
        )
        .child(control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_is_shown_from_its_beginning_on_one_line() {
        assert_eq!(beginning("раз\n\nдва  три"), "раз два три");
        let long = beginning(&"слово ".repeat(100_000));
        assert!(long.chars().count() < CHARS * 2 && long.starts_with("слово слово"));
        assert_eq!(beginning(&"я".repeat(9000)).chars().count(), CHARS);
    }
}
