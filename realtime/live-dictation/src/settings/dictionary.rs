//! The page of the user's own words: the list, the editor of one entry and a line to try
//! a phrase on.

use super::*;
use crate::words::{self, OwnWord};
use gpui::Focusable as _;

/// The word being added or changed.
pub(super) struct Editor {
    /// `None` for a new one.
    index: Option<usize>,
    problem: Option<words::Problem>,
}

fn label(colors: Palette, text: &'static str) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colors.muted)
        .child(text)
}

fn hint(colors: Palette, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(colors.muted)
        .child(text.into())
}

/// A block of the page, inset like the rows of the models page.
fn block() -> gpui::Div {
    div()
        .mx(px(SIDE))
        .mb(px(8.))
        .px(px(14.))
        .py(px(12.))
        .rounded(px(14.))
        .flex()
        .flex_col()
        .gap(px(6.))
}

impl Settings {
    fn field_focused(&self, window: &Window, cx: &App) -> Option<&Entity<Field>> {
        [&self.written, &self.heard, &self.probe]
            .into_iter()
            .find(|f| f.focus_handle(cx).is_focused(window))
    }

    /// What was dictated with the words page open goes where the caret is.
    pub(super) fn take_dictated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.dictated.take() else {
            return;
        };
        if let Some(field) = self.field_focused(window, cx).cloned() {
            field.update(cx, |field, cx| field.insert(&text, window, cx));
        }
    }

    pub(super) fn edit_word(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let word = index
            .and_then(|i| self.state.config.words.get(i))
            .cloned()
            .unwrap_or_default();
        self.written
            .update(cx, |f, cx| f.set_text(&word.written, cx));
        self.heard
            .update(cx, |f, cx| f.set_text(&word.heard.join(", "), cx));
        self.editor = Some(Editor {
            index,
            problem: None,
        });
        self.removing = None;
        // The block of the editor: a new one is first, an old one replaces its row.
        self.words_scroll
            .scroll_to_item(1 + index.unwrap_or_default());
        window.focus(&self.written.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn editing_field(&self, window: &Window, cx: &App) -> bool {
        self.editor.is_some()
            && (self.written.focus_handle(cx).is_focused(window)
                || self.heard.focus_handle(cx).is_focused(window))
    }

    /// The text of a field changed, so what was said about it no longer holds.
    pub(super) fn retype(&mut self) {
        if let Some(editor) = &mut self.editor {
            editor.problem = None;
        }
    }

    fn focus_button(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.handle(&id.into(), cx);
        window.focus(&handle, cx);
    }

    pub(super) fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.take() {
            let id = editor
                .index
                .map_or_else(|| "word-add".into(), |i| format!("word-edit-{i}"));
            self.focus_button(id, window, cx);
            cx.notify();
        }
    }

    pub(super) fn save_word(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let index = editor.index;
        let mut list = self.state.config.words.clone();
        let checked = words::check(
            &list,
            index,
            self.written.read(cx).text(),
            self.heard.read(cx).text(),
        );
        match checked {
            Err(problem) => {
                let field = match problem {
                    words::Problem::BadForm(_) | words::Problem::Taken { .. } => &self.heard,
                    _ => &self.written,
                };
                window.focus(&field.focus_handle(cx), cx);
                if let Some(editor) = &mut self.editor {
                    editor.problem = Some(problem);
                }
                // The message is below the fields.
                self.words_scroll
                    .scroll_to_item(1 + index.unwrap_or_default());
            }
            Ok(word) => {
                let at = match index {
                    Some(i) if i < list.len() => {
                        list[i] = word;
                        i
                    }
                    _ => {
                        list.insert(0, word);
                        0
                    }
                };
                self.editor = None;
                self.send(Event::Change(Change::Words(list)));
                self.focus_button(format!("word-edit-{at}"), window, cx);
                self.words_scroll.scroll_to_item(1 + at);
            }
        }
        cx.notify();
    }

    pub(super) fn stop_removing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.removing.take() {
            self.focus_button(format!("word-remove-{index}"), window, cx);
            cx.notify();
        }
    }

    /// Brings the focused part of the page into view.
    pub(super) fn scroll_words(&self, focused: Option<&SharedString>, window: &Window, cx: &App) {
        let child = if self.probe.focus_handle(cx).is_focused(window) {
            0
        } else if self.editing_field(window, cx) {
            1 + self
                .editor
                .as_ref()
                .and_then(|e| e.index)
                .unwrap_or_default()
        } else {
            let Some(index) = focused
                .filter(|id| id.starts_with("word-"))
                .and_then(|id| id.rsplit('-').next()?.parse::<usize>().ok())
            else {
                return;
            };
            // A new word's editor stands above the rows.
            1 + index + usize::from(self.editor.as_ref().is_some_and(|e| e.index.is_none()))
        };
        self.words_scroll.scroll_to_item(child);
    }

    fn check_block(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let typed = self.probe.read(cx).text().to_owned();
        let result = if typed.trim().is_empty() {
            hint(
                colors,
                "Напишите фразу так, как она распознаётся, и увидите, что будет вставлено.",
            )
        } else {
            let out = self.vocabulary.apply(&typed);
            div()
                .flex()
                .gap(px(8.))
                .text_size(px(15.))
                .child(div().text_color(colors.accent_text).child("→"))
                .child(div().flex_1().min_w_0().child(out))
        };
        block()
            .bg(colors.surface)
            .child(label(colors, "ПРОВЕРИТЬ"))
            .child(self.probe.clone())
            .child(div().min_h(px(20.)).child(result))
    }

    fn editor_block(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let Some(editor) = &self.editor else {
            return div();
        };
        let title = if editor.index.is_some() {
            "ИЗМЕНИТЬ СЛОВО"
        } else {
            "НОВОЕ СЛОВО"
        };
        let problem = editor.problem.as_ref().map(words::Problem::message);
        // Said before saving, so that a word that would do nothing is not a surprise.
        let typed = OwnWord {
            written: self.written.read(cx).text().trim().to_owned(),
            heard: Vec::new(),
        };
        let silent = self.heard.read(cx).text().trim().is_empty()
            && !typed.written.is_empty()
            && typed.unguessable();
        let advice = if silent {
            hint(
                colors,
                "По такому написанию произношение не угадать: впишите, как слышится.",
            )
            .text_color(colors.accent_text)
        } else {
            hint(
                colors,
                "Несколько вариантов через запятую. Можно не заполнять: \
                 для латиницы произношение угадывается.",
            )
        };
        let cancel = self.button(
            "word-cancel".into(),
            "Отмена",
            Look::Quiet,
            colors,
            cx,
            |this, window, cx| this.close_editor(window, cx),
        );
        let save = self.button(
            "word-save".into(),
            "Сохранить",
            Look::Primary,
            colors,
            cx,
            |this, window, cx| this.save_word(window, cx),
        );
        block()
            .bg(colors.surface)
            .child(label(colors, title))
            .child(div().child("Как писать"))
            .child(self.written.clone())
            .child(div().pt(px(4.)).child("Как слышится"))
            .child(self.heard.clone())
            .child(advice)
            .child(
                div()
                    .pt(px(2.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(colors.accent_text)
                            .children(problem),
                    )
                    .child(cancel)
                    .child(save),
            )
    }

    fn word_row(
        &mut self,
        index: usize,
        word: &OwnWord,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let removing = self.removing == Some(index);
        let (line, bad) = if removing {
            ("Удалить это слово?".to_string(), true)
        } else if !word.heard.is_empty() {
            (format!("Слышится: {}", word.heard.join(", ")), false)
        } else if word.unguessable() {
            (
                "Произношение не угадать: добавьте, как слышится".to_string(),
                true,
            )
        } else {
            ("Произношение угадывается по написанию".to_string(), false)
        };
        let (first, second) = if removing {
            let keep = self.button(
                format!("word-keep-{index}"),
                "Оставить",
                Look::Plain,
                colors,
                cx,
                |this, window, cx| this.stop_removing(window, cx),
            );
            let confirm = self.button(
                format!("word-confirm-{index}"),
                "Удалить",
                Look::Primary,
                colors,
                cx,
                move |this, window, cx| {
                    let mut list = this.state.config.words.clone();
                    if index < list.len() {
                        list.remove(index);
                    }
                    this.removing = None;
                    this.send(Event::Change(Change::Words(list)));
                    let id = if this.state.config.words.len() > 1 {
                        "word-add"
                    } else {
                        "back"
                    };
                    this.focus_button(id.into(), window, cx);
                },
            );
            (keep, confirm)
        } else {
            let edit = self.button(
                format!("word-edit-{index}"),
                "Изменить",
                Look::Plain,
                colors,
                cx,
                move |this, window, cx| this.edit_word(Some(index), window, cx),
            );
            let remove = self.button(
                format!("word-remove-{index}"),
                "Удалить",
                Look::Quiet,
                colors,
                cx,
                move |this, window, cx| {
                    this.editor = None;
                    this.removing = Some(index);
                    this.focus_button(format!("word-keep-{index}"), window, cx);
                },
            );
            (edit, remove)
        };
        block()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .py(px(8.))
            .mb(px(2.))
            .when(removing, |d| d.bg(colors.surface))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(16.))
                            .line_height(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(word.written.clone()),
                    )
                    .child(hint(colors, line).when(bad, |d| d.text_color(colors.accent_text))),
            )
            .child(first)
            .child(second)
    }

    pub(super) fn words_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let list = self.state.config.words.clone();
        let empty = list.is_empty() && self.editor.is_none();
        let back = self.back_button(colors, cx);
        let add = (!empty).then(|| {
            self.button(
                "word-add".into(),
                "Добавить слово",
                Look::Plain,
                colors,
                cx,
                |this, window, cx| this.edit_word(None, window, cx),
            )
        });
        let header = page_header(back, "Свои слова").children(add);

        // In the order Tab goes through them.
        let mut blocks: Vec<AnyElement> = vec![self.check_block(colors, cx).into_any_element()];
        let editing = self.editor.as_ref().map(|e| e.index);
        if editing == Some(None) {
            blocks.push(self.editor_block(colors, cx).into_any_element());
        }
        for (index, word) in list.iter().enumerate() {
            let child = if editing == Some(Some(index)) {
                self.editor_block(colors, cx)
            } else {
                self.word_row(index, word, colors, cx)
            };
            blocks.push(child.into_any_element());
        }
        if empty {
            let first = self.button(
                "word-add".into(),
                "Добавить слово",
                Look::Primary,
                colors,
                cx,
                |this, window, cx| this.edit_word(None, window, cx),
            );
            blocks.push(
                div()
                    .px(px(SIDE + 14.))
                    .pt(px(36.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .text_center()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Своих слов пока нет"),
                    )
                    .child(div().max_w(px(490.)).text_color(colors.muted).child(
                        "Добавьте имя или термин, который пишется \
                         не так, как вам нужно.",
                    ))
                    .child(div().pt(px(8.)).child(first))
                    .into_any_element(),
            );
        } else {
            blocks.push(
                div()
                    .px(px(SIDE + 14.))
                    .py(px(10.))
                    .child(hint(
                        colors,
                        "Свои слова действуют, даже когда английские термины выключены.",
                    ))
                    .into_any_element(),
            );
        }

        let scroll = div()
            .id("words")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.words_scroll)
            .flex()
            .flex_col()
            .children(blocks.into_iter().map(|b| div().flex_shrink_0().child(b)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(faded_end(scroll, colors))
    }
}
