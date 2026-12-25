//! The page of audio and video files: the queue, and the text of one of its files.

use std::{path::PathBuf, process::Command};

use std::ops::Range;

use gpui::{
    ClipboardItem, ExternalPaths, Focusable as _, KeyDownEvent, PathPromptOptions, Rgba,
    ScrollHandle, rgb,
};

use super::controls::{card, line, pair, row};
use super::*;
use crate::app::ModelAction;
use crate::{
    files::{
        Item, State as FileState,
        text::{self, Format, Paragraph},
    },
    models::{
        Status,
        catalog::{DIARIZER, VOICES},
    },
};

/// The widths of the two dropdowns of the card.
const MODEL_WIDTH: f32 = 210.;
const PEOPLE_WIDTH: f32 = 120.;
const MENU_WIDTH: f32 = 180.;

/// What the page keeps between frames.
#[derive(Default)]
pub(super) struct FilesView {
    pub(super) scroll: ScrollHandle,
    text_scroll: ScrollHandle,
    /// The file whose text is shown.
    pub(super) reading: Option<u64>,
    stamps: bool,
    /// The paragraphs of the file being read, and what they were made from.
    cache: Option<(Item, Rc<Vec<Paragraph>>)>,
    /// What the last button did, and whether it failed.
    said: Option<(String, bool)>,
    /// The passage whose speaker is being changed.
    edit: Option<Edit>,
}

struct Edit {
    phrases: Range<usize>,
    speaker: u32,
    name: Entity<Field>,
    /// «Узнавать в следующих файлах».
    remember: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAction {
    Add(Vec<PathBuf>),
    Track(u64, usize),
    Cancel(u64),
    Retry(u64),
    Remove(u64),
    /// What a speaker is called, and whether to remember their voice.
    Rename(u64, u32, String, bool),
    /// Accepts or dismisses the name suggested by a voice.
    Suggestion(u64, u32, bool),
    /// Forgets one remembered voice, or all.
    Forget(Option<String>),
    /// Some phrases were said by another speaker.
    Move(u64, Range<usize>, u32),
}

/// A quiet colour for each of the eight speakers, readable on either sheet.
fn speaker_color(speaker: u32, dark: bool) -> Rgba {
    const DARK: [u32; 8] = [
        0x8ab4f8, 0x7fd1b9, 0xe3b877, 0xd7a1e0, 0x9fd27f, 0xf0a3a3, 0x7fd0e6, 0xbfb0f5,
    ];
    const LIGHT: [u32; 8] = [
        0x1f5fbf, 0x0f7560, 0x8a5a00, 0x8c3a9c, 0x3f6f14, 0xa83c3c, 0x0b6a86, 0x5b46b0,
    ];
    let index = speaker.saturating_sub(1) as usize % 8;
    rgb(if dark { DARK[index] } else { LIGHT[index] })
}

fn muted(colors: Palette, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(colors.muted)
        .child(text.into())
}

/// A card of the main page that leads to a page.
fn tile(
    width: f32,
    title: &'static str,
    line: gpui::Div,
    button: impl IntoElement,
    colors: Palette,
) -> gpui::Div {
    div()
        .w(px(width))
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
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(line),
        )
        .child(button)
}

fn block(colors: Palette) -> gpui::Div {
    div()
        .mx(px(SIDE))
        .mb(px(8.))
        .px(px(CARD_PADDING))
        .py(px(12.))
        .rounded(px(14.))
        .bg(colors.surface)
        .flex()
        .flex_col()
        .gap(px(8.))
}

fn card_head(item: &Item, colors: Palette) -> gpui::Div {
    let track = (item.tracks.len() > 1 && item.state != FileState::Choosing)
        .then(|| format!("дорожка {}", item.track + 1));
    let length = item.duration_ms.map(text::clock).unwrap_or_default();
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(item.name.clone()),
        )
        .children(track.map(|t| muted(colors, t)))
        .child(muted(colors, length))
}

fn about(seconds: u64) -> String {
    match seconds {
        0..60 => format!("ещё {} с", seconds.max(1)),
        60..3600 => format!("ещё {} мин", seconds.div_ceil(60)),
        _ => format!("ещё {} ч {} мин", seconds / 3600, seconds / 60 % 60),
    }
}

/// The line under a file's name, and whether it reports a failure.
fn status(item: &Item) -> (String, bool) {
    let read = || match item.percent() {
        Some(percent) => format!("{percent} %"),
        None => text::clock(item.done_ms),
    };
    match &item.state {
        FileState::Reading => ("Смотрю, что в файле…".into(), false),
        FileState::Choosing => (
            "Несколько звуковых дорожек. Какую расшифровать?".into(),
            false,
        ),
        FileState::Waiting => ("В очереди".into(), false),
        FileState::Running if item.splitting || item.unsplit.is_some() => {
            ("Разделяю по говорящим…".into(), false)
        }
        FileState::Running => {
            let mut line = format!("Расшифровываю · {}", read());
            if let Some(left) = item.remaining {
                line.push_str(&format!(" · {}", about(left.as_secs())));
            }
            (line, false)
        }
        FileState::Done => match (&item.warning, &item.folder) {
            (Some(warning), _) => (warning.clone(), true),
            (None, _) if item.unsplit.is_some() => (item.unsplit.clone().unwrap_or_default(), true),
            (None, Some(_)) => ("Готово, сохранено в Документы".into(), false),
            (None, None) => ("Готово, сохраняю…".into(), false),
        },
        FileState::Failed(message) if item.done_ms > 0 => {
            (format!("{message} Сделано {}.", read()), true)
        }
        FileState::Failed(message) => (message.clone(), true),
        FileState::Cancelled if item.done_ms > 0 => (format!("Отменено на {}", read()), false),
        FileState::Cancelled => ("Отменено".into(), false),
    }
}

/// Where the main page's row and the tray learn what the queue is doing.
pub fn summary(items: &[Item]) -> Option<String> {
    let running = items.iter().find(|i| i.state == FileState::Running);
    let waiting = items
        .iter()
        .filter(|i| matches!(i.state, FileState::Waiting | FileState::Reading))
        .count();
    let mut line = match running {
        Some(item) => match item.percent() {
            Some(percent) => format!("Расшифровываю файл: {percent} %"),
            None => "Расшифровываю файл".into(),
        },
        None if waiting > 0 => return Some(format!("Файлов в очереди: {waiting}")),
        None => return None,
    };
    if waiting > 0 {
        line.push_str(&format!(" · ещё {waiting}"));
    }
    Some(line)
}

impl Settings {
    fn file(&mut self, action: FileAction) {
        self.files.said = None;
        self.send(Event::File(action));
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Расшифровать".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update(cx, |this, cx| {
                match chosen {
                    Ok(Ok(Some(paths))) => this.file(FileAction::Add(paths)),
                    Ok(Ok(None)) => {}
                    _ => {
                        this.files.said = Some((
                            "Не открылся системный диалог. Перетащите файлы в окно.".into(),
                            true,
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_as(&mut self, id: u64, format: Format, cx: &mut Context<Self>) {
        let Some(item) = self.state.files.iter().find(|i| i.id == id).cloned() else {
            return;
        };
        let content = text::render(
            format,
            &item.name,
            &item.phrases,
            &item.names,
            &self.vocabulary,
            self.files.stamps,
        );
        let stem = std::path::Path::new(&item.name)
            .file_stem()
            .map_or_else(|| item.name.clone(), |s| s.to_string_lossy().into());
        let folder = item
            .folder
            .or_else(|| item.path.parent().map(PathBuf::from))
            .unwrap_or_default();
        let name = format!("{stem}.{}", format.extension());
        let chosen = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn(async move |this, cx| {
            let said = match chosen.await {
                Ok(Ok(Some(path))) => Some(match text::write_new(&path, &content) {
                    Ok(path) => (format!("Сохранено: {}", path.display()), false),
                    Err(error) => (text::save_message(&error), true),
                }),
                Ok(Ok(None)) => None,
                _ => Some(("Не открылся системный диалог сохранения.".into(), true)),
            };
            let _ = this.update(cx, |this, cx| {
                this.files.said = said;
                cx.notify();
            });
        })
        .detach();
    }

    fn read_file(&mut self, id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let left = self.files.reading;
        self.files.reading = id;
        self.files.said = None;
        self.files.edit = None;
        self.files.cache = None;
        self.files.text_scroll.set_offset(point(px(0.), px(0.)));
        let focus: SharedString = match (id, left) {
            (Some(_), _) => "back".into(),
            (None, Some(left)) => format!("file-read-{left}").into(),
            (None, None) => "back".into(),
        };
        let handle = self.handle(&focus, cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Escape on the text of a file goes back to the list.
    pub(super) fn stop_reading(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.page && self.sub == Sub::Files && self.files.edit.take().is_some() {
            cx.notify();
            return true;
        }
        let reading = self.page && self.sub == Sub::Files && self.files.reading.is_some();
        if reading {
            self.read_file(None, window, cx);
        }
        reading
    }

    /// The control of the main page that leads here; it tells how far the queue is.
    pub(super) fn files_button(
        &mut self,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let running = (self.state.files.iter()).find(|i| i.state == FileState::Running);
        let waiting = (self.state.files.iter()).any(Item::active);
        let label = if running.is_some() || waiting {
            "Очередь  ›"
        } else {
            "Открыть  ›"
        };
        self.button(
            "files-open".into(),
            label,
            Look::Plain,
            colors,
            cx,
            |this, window, cx| this.show_page(Some(Sub::Files), window, cx),
        )
    }

    /// What else the program has, on the main page: the ways to the files, with how far the
    /// queue is and a place to drop files on, and to what was recognized before.
    pub(super) fn tiles(
        &mut self,
        column: f32,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let queue = summary(&self.state.files);
        let running = queue.is_some();
        let line = queue.unwrap_or_else(|| "Перетащите записи или ролики".into());
        let button = self.files_button(colors, cx);
        let files = tile(
            column,
            "Аудио и видео в текст",
            muted(colors, line).when(running, |d| d.text_color(colors.accent_text)),
            button,
            colors,
        )
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            this.show_page(Some(Sub::Files), window, cx);
            this.file(FileAction::Add(paths.paths().to_vec()));
        }))
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(faded(colors.coral, 0.12)));
        let open = self.button(
            "history-open".into(),
            "Открыть  ›",
            Look::Plain,
            colors,
            cx,
            |this, window, cx| this.show_page(Some(Sub::History), window, cx),
        );
        let line = self.history_line();
        let history = tile(column, "История", muted(colors, line), open, colors);
        div()
            .px(px(SIDE))
            .pb(px(GAP))
            .flex()
            .gap(px(GAP))
            .child(files)
            .child(history)
            .into_any_element()
    }

    pub(super) fn files_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let reading = self
            .files
            .reading
            .and_then(|id| self.state.files.iter().find(|i| i.id == id))
            .cloned();
        let page = match reading {
            Some(item) => self.text_page(item, colors, cx),
            None => {
                self.files.reading = None;
                self.queue_page(colors, cx)
            }
        };
        // Files can be dropped anywhere on the page.
        page.on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            this.read_file(None, window, cx);
            this.file(FileAction::Add(paths.paths().to_vec()));
        }))
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(faded(colors.coral, 0.12)))
    }

    /// What to do with the next file, on the grid of the main view.
    fn choices_card(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let on = self.state.config.file_speakers;
        let switch = self.switch("file-speakers", on, colors, cx, |on| {
            Event::Change(Change::FileSpeakers(on))
        });
        let model = div()
            .w(px(MODEL_WIDTH))
            .child(self.model_choice(colors, cx));
        let mut card = card(colors, "КАК РАСШИФРОВАТЬ").child(pair(
            line("Модель", model),
            line("Разделять по говорящим", switch),
        ));
        if !on {
            return card;
        }
        let diarizer = (self.state.diarizer.clone()).filter(|r| r.status != Status::Installed);
        if let Some(missing) = diarizer {
            let why = "Нужна маленькая модель. Без неё текст будет без говорящих.";
            let offer = self.helper_download(DIARIZER, why, missing, colors, cx);
            return card.child(row().h_auto().min_h(px(ROW)).child(offer));
        }
        let people = div()
            .w(px(PEOPLE_WIDTH))
            .child(self.people_choice(colors, cx));
        let count = self.state.voices.len();
        let voices = self
            .pressable("voices-open", colors, cx, |this, window, cx| {
                this.show_page(Some(Sub::Voices), window, cx)
            })
            .h(px(BUTTON_HEIGHT))
            .px(px(12.))
            .rounded(px(18.))
            .bg(colors.raised)
            .hover(move |style| style.text_color(colors.accent_text))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(if count == 0 {
                "Пока нет".to_string()
            } else {
                count.to_string()
            })
            .child(div().text_color(colors.muted).child("›"));
        card = card.child(pair(
            line("Сколько человек", people),
            line("Запомненные голоса", voices),
        ));
        let missing = self.state.voice_model.clone();
        if let Some(missing) = missing.filter(|r| r.status != Status::Installed) {
            let why = "Чтобы запоминать и узнавать голоса, нужна ещё одна модель.";
            let offer = self.helper_download(VOICES, why, missing, colors, cx);
            card = card.child(row().h_auto().min_h(px(ROW)).child(offer));
        }
        card
    }

    fn model_choice(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let chosen = self.state.config.file_model.clone();
        let installed = (self.state.models.iter()).filter(|r| r.status == Status::Installed);
        let default = match &self.state.files_default {
            Some(name) => format!("По умолчанию: {name}"),
            None => "По умолчанию".into(),
        };
        let selected = installed.clone().find(|m| m.id == chosen);
        let current = selected.map_or_else(|| "По умолчанию".into(), |m| m.name.clone());
        let mut choices = vec![(
            default,
            selected.is_none(),
            Change::FileModel(String::new()),
        )];
        choices.extend(installed.map(|m| {
            (
                m.name.clone(),
                m.id == chosen,
                Change::FileModel(m.id.clone()),
            )
        }));
        self.dropdown(Menu::FileModel, 300., choices, current, colors, cx)
    }

    fn people_choice(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let chosen = self.state.config.file_people;
        let name = |count: u32| match count {
            0 => "Авто".to_owned(),
            n => format!("Не больше {n}"),
        };
        let choices = [0, 2, 3, 4, 5, 6, 7, 8]
            .map(|n| (name(n), n == chosen, Change::FilePeople(n)))
            .to_vec();
        self.dropdown(
            Menu::FilePeople,
            // The list is wider than its button, whose value is short.
            MENU_WIDTH,
            choices,
            name(chosen),
            colors,
            cx,
        )
    }

    /// The remembered voices, each to be forgotten.
    pub(super) fn voices_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.back_button(colors, cx);
        let header = page_header(back, "Голоса");
        let names = self.state.voices.clone();
        let mut list = card(colors, "ЗАПОМНЕННЫЕ");
        if names.is_empty() {
            list = list.child(row().child(muted(
                colors,
                "Пока никого. Назовите говорящего в тексте и отметьте «Узнавать в следующих файлах».",
            )));
        }
        for (index, name) in names.iter().enumerate() {
            let forget = name.clone();
            let button = self.button(
                format!("voice-{index}"),
                "Забыть",
                Look::Quiet,
                colors,
                cx,
                move |this, _, _| this.file(FileAction::Forget(Some(forget.clone()))),
            );
            list = list.child(
                row()
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .child(button.mr(px(-QUIET_INSET))),
            );
        }
        if names.len() > 1 {
            let all = self.button(
                "voices-forget".into(),
                "Забыть все",
                Look::Plain,
                colors,
                cx,
                |this, _, _| this.file(FileAction::Forget(None)),
            );
            list = list.child(row().justify_end().child(all));
        }
        let note = muted(
            colors,
            "Хранятся только на этом компьютере: имя и числовой отпечаток голоса, без записи.",
        );
        let body = div()
            .px(px(SIDE))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(list)
            .child(note.px(px(CARD_PADDING)));
        let scroll = div()
            .id("voices-list")
            .size_full()
            .overflow_y_scroll()
            .child(body);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(faded_end(scroll, colors))
    }

    fn helper_download(
        &mut self,
        id: &'static str,
        why: &str,
        row: crate::models::Row,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (line, bad) = match row.status {
            Status::Absent => (why.to_owned(), false),
            _ => models::meta(&row),
        };
        let mut buttons = div().flex().flex_shrink_0().gap(px(4.));
        let again = match row.status {
            Status::Absent => Some(format!(
                "Скачать {}",
                crate::models::download::bytes_text(row.size)
            )),
            Status::Paused { .. } => Some("Продолжить".to_owned()),
            Status::Failed { .. } => Some("Повторить".to_owned()),
            _ => None,
        };
        if let Some(label) = again {
            buttons = buttons.child(self.button(
                format!("{id}-download"),
                label,
                Look::Primary,
                colors,
                cx,
                move |this, _, _| this.send(Event::Model(ModelAction::Download(id.into()))),
            ));
        }
        if row.status.busy() || matches!(row.status, Status::Paused { .. }) {
            buttons = buttons.child(self.button(
                format!("{id}-cancel"),
                "Отменить",
                Look::Quiet,
                colors,
                cx,
                move |this, _, _| this.send(Event::Model(ModelAction::Cancel(id.into()))),
            ));
        }
        let mut area = div().w_full().flex().flex_col().gap(px(6.)).child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    muted(colors, line)
                        .flex_1()
                        .min_w_0()
                        .when(bad, |d| d.text_color(colors.accent_text)),
                )
                .child(buttons),
        );
        if let Some(share) = models::share(&row) {
            area = area.child(
                div().h(px(4.)).rounded(px(2.)).bg(colors.raised).child(
                    div()
                        .h_full()
                        .rounded(px(2.))
                        .bg(colors.coral)
                        .w(gpui::relative(share)),
                ),
            );
        }
        area
    }

    fn queue_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.back_button(colors, cx);
        let header = page_header(back, "Расшифровка файлов");
        let add = self.button(
            "files-add".into(),
            "Выбрать файлы",
            Look::Primary,
            colors,
            cx,
            |this, _, cx| this.pick_files(cx),
        );
        let empty = self.state.files.is_empty();
        let card = self.choices_card(colors, cx);
        let title = div()
            .text_size(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .child("Перетащите сюда аудио или видео");
        let hint = muted(
            colors,
            "Голосовые сообщения, записи звонков, ролики. Готовый текст открывается из transcript.json.",
        );
        let drop = div()
            .mx(px(SIDE))
            .mb(px(GAP))
            // Its border takes one pixel of the padding.
            .px(px(CARD_PADDING - 1.))
            .rounded(px(14.))
            .border_1()
            .border_dashed()
            .border_color(faded(colors.muted, 0.45))
            .flex()
            .items_center();
        // Large while it is all there is; a row once there are files.
        let drop = if empty {
            drop.py(px(56.))
                .flex_col()
                .gap(px(10.))
                .child(title)
                .child(hint)
                .child(add)
        } else {
            drop.py(px(12.))
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(title)
                        .child(hint),
                )
                .child(add)
        };
        let said = self.files.said.clone().map(|(text, bad)| {
            muted(colors, text)
                .mx(px(SIDE + CARD_PADDING))
                .mb(px(8.))
                .when(bad, |d| d.text_color(colors.accent_text))
        });
        let mut list: Vec<AnyElement> = vec![
            drop.into_any_element(),
            card.mx(px(SIDE)).mb(px(GAP)).into_any_element(),
        ];
        list.extend(said.map(IntoElement::into_any_element));
        // The newest first: that is the one just added.
        for item in self.state.files.clone().into_iter().rev() {
            list.push(self.file_card(&item, colors, cx).into_any_element());
        }
        let scroll = div()
            .id("files")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.files.scroll)
            .flex()
            .flex_col()
            .children(list.into_iter().map(|row| div().flex_shrink_0().child(row)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(faded_end(scroll, colors))
    }

    fn file_card(&mut self, item: &Item, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let id = item.id;
        let (line, bad) = status(item);
        let mut card = block(colors).child(card_head(item, colors));
        let share = item
            .duration_ms
            .map(|whole| (item.done_ms as f32 / whole.max(1) as f32).min(1.));
        if item.state == FileState::Running || item.done_ms > 0 && item.state != FileState::Done {
            let fill = if item.state == FileState::Running {
                colors.coral
            } else {
                colors.muted
            };
            card = card.child(
                div().h(px(4.)).rounded(px(2.)).bg(colors.raised).child(
                    div()
                        .h_full()
                        .rounded(px(2.))
                        .bg(fill)
                        .w(gpui::relative(share.unwrap_or(0.))),
                ),
            );
        }
        let mut choices = div().flex().flex_wrap().gap(px(6.));
        if item.state == FileState::Choosing {
            for (index, title) in item.tracks.iter().enumerate() {
                let label = if title.is_empty() {
                    format!("Дорожка {}", index + 1)
                } else {
                    format!("Дорожка {}: {title}", index + 1)
                };
                choices = choices.child(self.button(
                    format!("file-track-{id}-{index}"),
                    label,
                    Look::Plain,
                    colors,
                    cx,
                    move |this, _, _| this.file(FileAction::Track(id, index)),
                ));
            }
        }
        let mut buttons = div()
            .flex()
            .flex_shrink_0()
            .gap(px(4.))
            // The last one is text only.
            .mr(px(-QUIET_INSET));
        if !item.phrases.is_empty() {
            let (label, look) = if item.state == FileState::Done {
                ("Открыть текст", Look::Plain)
            } else {
                ("Читать", Look::Quiet)
            };
            buttons = buttons.child(self.button(
                format!("file-read-{id}"),
                label,
                look,
                colors,
                cx,
                move |this, window, cx| this.read_file(Some(id), window, cx),
            ));
        }
        let unsaved = item.state == FileState::Done
            && item.folder.is_none()
            && item.warning.is_some()
            && !item.phrases.is_empty();
        let resplit = item.state == FileState::Done
            && item.unsplit.is_some()
            && self.state.config.file_speakers
            && (self.state.diarizer.as_ref()).is_some_and(|r| r.status == Status::Installed);
        if unsaved || resplit || matches!(item.state, FileState::Failed(_) | FileState::Cancelled) {
            let label = if unsaved {
                "Сохранить ещё раз"
            } else if resplit {
                "Разделить по говорящим"
            } else {
                "Повторить"
            };
            buttons = buttons.child(self.button(
                format!("file-retry-{id}"),
                label,
                Look::Plain,
                colors,
                cx,
                move |this, _, _| this.file(FileAction::Retry(id)),
            ));
        }
        let cancels = item.active() || item.state == FileState::Choosing;
        buttons = buttons.child(self.button(
            format!("file-drop-{id}"),
            if cancels {
                "Отменить"
            } else {
                "Убрать"
            },
            Look::Quiet,
            colors,
            cx,
            move |this, _, _| {
                this.file(if cancels {
                    FileAction::Cancel(id)
                } else {
                    FileAction::Remove(id)
                })
            },
        ));
        if item.state == FileState::Choosing {
            // Cancel stands at the end of the choices' own heading.
            return block(colors)
                .child(card_head(item, colors))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(muted(colors, line.clone()).text_color(colors.text).flex_1())
                        .child(buttons),
                )
                .child(choices);
        }
        let status = muted(colors, line).when(bad, |d| d.text_color(colors.accent_text));
        card.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().flex_1().min_w_0().child(status))
                .child(buttons),
        )
    }

    fn edit_speaker(
        &mut self,
        id: u64,
        phrases: Range<usize>,
        speaker: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A second click on the same name closes it.
        let open = self.files.edit.take();
        if open.is_some_and(|e| e.phrases == phrases) {
            return;
        }
        let typed = (self.state.files.iter())
            .find(|i| i.id == id)
            .and_then(|i| i.names.get(speaker.saturating_sub(1) as usize).cloned())
            .unwrap_or_default();
        let name = cx.new(|cx| Field::new("Имя", cx).long(40));
        name.update(cx, |field, cx| field.set_text(&typed, cx));
        cx.observe(&name, |_, _, cx| cx.notify()).detach();
        window.focus(&name.focus_handle(cx), cx);
        self.files.edit = Some(Edit {
            phrases,
            speaker,
            name,
            remember: false,
        });
    }

    fn save_name(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(edit) = self.files.edit.take() {
            let name = edit.name.read(cx).text().to_owned();
            self.file(FileAction::Rename(id, edit.speaker, name, edit.remember));
        }
    }

    /// Under a clicked name: what the speaker is called, and who else may have said this.
    fn speaker_editor(
        &mut self,
        item: &Item,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let id = item.id;
        let Some((field, speaker, phrases)) =
            (self.files.edit.as_ref()).map(|e| (e.name.clone(), e.speaker, e.phrases.clone()))
        else {
            return div();
        };
        let done = self.button(
            "speaker-done".into(),
            "Готово",
            Look::Primary,
            colors,
            cx,
            move |this, _, cx| this.save_name(id, cx),
        );
        let asked = self.files.edit.as_ref().is_some_and(|e| e.remember);
        let remember = item.can_remember(speaker).then(|| {
            let mark = div()
                .size(px(16.))
                .flex_shrink_0()
                .rounded(px(5.))
                .border_1()
                .border_color(if asked { colors.coral } else { colors.muted })
                .flex()
                .items_center()
                .justify_center()
                .when(asked, |d| {
                    d.bg(colors.coral).child(
                        div()
                            .text_size(px(11.))
                            .text_color(colors.on_coral)
                            .child("✓"),
                    )
                });
            self.pressable("speaker-remember", colors, cx, |this, _, _| {
                if let Some(edit) = &mut this.files.edit {
                    edit.remember = !edit.remember;
                }
            })
            .self_start()
            .h(px(BUTTON_HEIGHT))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .child(mark)
            .child("Узнавать в следующих файлах")
        });
        // The next free number: somebody the engine did not tell apart.
        let new = (item.phrases.iter())
            .filter_map(|p| p.speaker)
            .max()
            .unwrap_or(0)
            + 1;
        let mut others: Vec<u32> = (item.phrases.iter())
            .filter_map(|p| p.speaker)
            .filter(|&s| s != speaker)
            .collect();
        others.sort_unstable();
        others.dedup();
        let mut moves = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(muted(colors, "Это сказал другой:"));
        for other in others {
            let phrases = phrases.clone();
            moves = moves.child(
                self.button(
                    format!("speaker-move-{other}"),
                    text::label(&item.names, other),
                    Look::Plain,
                    colors,
                    cx,
                    move |this, _, _| {
                        this.files.edit = None;
                        this.file(FileAction::Move(id, phrases.clone(), other));
                    },
                )
                .text_color(speaker_color(other, colors.dark)),
            );
        }
        let again = phrases.clone();
        moves = moves.child(self.button(
            "speaker-move-new".into(),
            "Новый человек",
            Look::Plain,
            colors,
            cx,
            move |this, _, _| {
                this.files.edit = None;
                this.file(FileAction::Move(id, again.clone(), new));
            },
        ));
        div()
            .my(px(4.))
            .p(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(faded(colors.muted, 0.3))
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" && !event.is_held {
                    this.save_name(id, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(field))
                    .child(done),
            )
            .children(remember)
            .child(moves)
    }

    fn text_page(&mut self, item: Item, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let id = item.id;
        let back = self
            .pressable("back", colors, cx, |this, window, cx| {
                this.read_file(None, window, cx)
            })
            .size(px(36.))
            .flex_shrink_0()
            .rounded(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .hover(move |style| style.bg(colors.raised))
            .child(models::arrow(colors.text));
        let header = div()
            .flex_shrink_0()
            .px(px(SIDE - 2.))
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(back)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(20.))
                    .line_height(px(26.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(item.name.clone()),
            );
        let paragraphs = match &self.files.cache {
            Some((made_from, paragraphs)) if *made_from == item => paragraphs.clone(),
            _ => {
                let made = Rc::new(text::paragraphs(&item.phrases, &self.vocabulary));
                self.files.cache = Some((item.clone(), made.clone()));
                made
            }
        };
        let stamps = self.files.stamps;
        let toggle = self
            .pressable("file-stamps", colors, cx, |this, _, _| {
                this.files.stamps = !this.files.stamps
            })
            .h(px(BUTTON_HEIGHT))
            .px(px(12.))
            .rounded(px(18.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(div().size(px(8.)).rounded(px(4.)).bg(if stamps {
                colors.coral
            } else {
                faded(colors.muted, 0.4)
            }))
            .child("Время");
        let copy = self.button(
            "file-copy".into(),
            "Копировать",
            Look::Primary,
            colors,
            cx,
            move |this, _, cx| {
                if let Some(item) = this.state.files.iter().find(|i| i.id == id) {
                    let text = text::plain(
                        &item.phrases,
                        &item.names,
                        &this.vocabulary,
                        this.files.stamps,
                    );
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    this.files.said = Some(("Скопировано".into(), false));
                }
            },
        );
        let mut tools = div()
            .flex_shrink_0()
            .mx(px(SIDE))
            .mb(px(8.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(copy)
            .child(toggle)
            .child(div().flex_1())
            .child(muted(colors, "Сохранить как"));
        for (label, format) in [
            ("TXT", Format::Txt),
            ("Markdown", Format::Markdown),
            ("SRT", Format::Srt),
        ] {
            tools = tools.child(self.button(
                format!("file-save-{}", format.extension()),
                label,
                Look::Plain,
                colors,
                cx,
                move |this, _, cx| this.save_as(id, format, cx),
            ));
        }
        if let Some(folder) = item.folder.clone() {
            tools = tools.child(self.button(
                "file-folder".into(),
                "Открыть папку",
                Look::Quiet,
                colors,
                cx,
                move |this, _, _| {
                    match Command::new("xdg-open").arg(&folder).spawn() {
                        // Waited for, so that it does not stay behind as a zombie.
                        Ok(mut child) => {
                            std::thread::spawn(move || child.wait());
                        }
                        Err(_) => {
                            this.files.said = Some((format!("Папка: {}", folder.display()), false));
                        }
                    }
                },
            ));
        }
        let note = self.files.said.clone().or_else(|| {
            (item.state != FileState::Done || item.unsplit.is_some()).then(|| status(&item))
        });
        let note = note.map(|(text, bad)| {
            muted(colors, text)
                .flex_shrink_0()
                .mx(px(SIDE + CARD_PADDING))
                .mb(px(8.))
                .when(bad, |d| d.text_color(colors.accent_text))
        });
        let mut rows: Vec<gpui::Div> = Vec::with_capacity(paragraphs.len());
        let mut marked = Vec::new();
        for p in paragraphs.iter() {
            let mark = p
                .speaker
                .filter(|s| !marked.contains(s))
                .and_then(|speaker| {
                    marked.push(speaker);
                    let suggested = item.suggested.iter().find(|(s, _)| *s == speaker);
                    if let Some((_, name)) = suggested {
                        let mut answers = div().flex().gap(px(2.));
                        for (id_part, label, accept) in [("yes", "Да", true), ("no", "Нет", false)]
                        {
                            let answer = self.button(
                                format!("speaker-{id_part}-{speaker}"),
                                label,
                                Look::Quiet,
                                colors,
                                cx,
                                move |this, _, _| {
                                    this.file(FileAction::Suggestion(id, speaker, accept))
                                },
                            );
                            // As high as the name, so that the paragraphs keep their distance.
                            answers = answers.child(answer.h(px(22.)));
                        }
                        Some((muted(colors, format!("Похоже, это {name}")), Some(answers)))
                    } else {
                        (item.remembered.contains(&speaker))
                            .then(|| (muted(colors, "голос запомнен"), None))
                    }
                });
            let said = p.speaker.map(|speaker| {
                let phrases = p.phrases.clone();
                let color = speaker_color(speaker, colors.dark);
                self.pressable(
                    format!("speaker-{}", p.phrases.start),
                    colors,
                    cx,
                    move |this, window, cx| {
                        this.edit_speaker(id, phrases.clone(), speaker, window, cx)
                    },
                )
                .rounded(px(6.))
                .px(px(4.))
                .ml(px(-6.))
                .text_size(px(12.))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .hover(move |style| style.bg(colors.raised))
                .child(text::label(&item.names, speaker))
            });
            let editing = (self.files.edit.as_ref()).is_some_and(|e| {
                e.phrases.start == p.phrases.start && Some(e.speaker) == p.speaker
            });
            let editor = editing.then(|| self.speaker_editor(&item, colors, cx));
            rows.push(
                div()
                    .flex_shrink_0()
                    .flex()
                    .gap(px(12.))
                    .when(stamps, |row| {
                        row.child(
                            muted(colors, text::clock(p.start_ms))
                                .w(px(52.))
                                .flex_shrink_0()
                                .pt(px(3.)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(said.map(|said| {
                                let row = div().flex().items_center().gap(px(8.)).child(said);
                                match mark {
                                    Some((note, answers)) => row.child(note).children(answers),
                                    None => row,
                                }
                            }))
                            .children(editor)
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .line_height(px(24.))
                                    .child(p.text.clone()),
                            ),
                    ),
            );
        }
        let scroll = div()
            .id("file-text")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.files.text_scroll)
            .px(px(CARD_PADDING + 2.))
            .py(px(14.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(rows);
        let sheet = div()
            .flex_1()
            .min_h_0()
            .mx(px(SIDE))
            .mb(px(SIDE))
            .rounded(px(14.))
            .bg(colors.surface)
            .child(scroll);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(tools)
            .children(note)
            .child(sheet)
    }
}
