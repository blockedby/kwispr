//! «Через API»: its row on the models page and its own page. Fields save as they are typed.

use super::controls::Segment;
use super::*;

use crate::remote::{self, Kind, Remote};

const CHAT_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
const CHAT_MODEL: &str = "google/gemini-2.5-flash";

pub(super) struct Fields {
    url: Entity<Field>,
    model: Entity<Field>,
    key: Entity<Field>,
    language: Entity<Field>,
    prompt: Entity<Field>,
    vocabulary: Entity<Field>,
}

impl Fields {
    pub(super) fn new(subscriptions: &mut Vec<Subscription>, cx: &mut Context<Settings>) -> Self {
        let fields = Self {
            url: cx.new(|cx| Field::new("https://…", cx).long(1000)),
            model: cx.new(|cx| Field::new("whisper-1", cx)),
            key: cx.new(|cx| Field::new("Без ключа", cx).long(1000).secret()),
            language: cx.new(|cx| Field::new("Сам определит; например, ru", cx)),
            prompt: cx.new(|cx| Field::new("Необязательно", cx).long(4096)),
            vocabulary: cx.new(|cx| Field::new("Через запятую: Kwispr, Codex", cx).long(4096)),
        };
        for field in [
            &fields.url,
            &fields.model,
            &fields.key,
            &fields.language,
            &fields.prompt,
            &fields.vocabulary,
        ] {
            subscriptions.push(cx.observe(field, |this, _, cx| this.save_api(cx)));
        }
        fields
    }
}

fn host(remote: &Remote) -> String {
    remote::target(&remote.url).map_or_else(|_| remote.url.clone(), |t| t.host)
}

fn caption(color: gpui::Rgba, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(color)
        .child(text.into())
}

fn card(colors: Palette) -> gpui::Div {
    div()
        .flex_shrink_0()
        .mx(px(SIDE))
        .mb(px(GAP))
        .p(px(CARD_PADDING))
        .rounded(px(14.))
        .bg(colors.surface)
        .flex()
        .flex_col()
        .gap(px(10.))
}

fn labelled(label: &'static str, control: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().w(px(96.)).flex_shrink_0().child(label))
        .child(div().flex_1().min_w_0().child(control))
}

impl Settings {
    pub(super) fn fill_api(&mut self, cx: &mut Context<Self>) {
        let remote = self.state.config.remote.clone();
        let prompt = match remote.kind {
            Kind::OpenaiTranscriptions => &remote.whisper_prompt,
            Kind::OpenrouterChat => &remote.chat_prompt,
        };
        for (field, text) in [
            (&self.api.url, &remote.url),
            (&self.api.model, &remote.model),
            (&self.api.key, &remote.api_key),
            (&self.api.language, &remote.language),
            (&self.api.prompt, prompt),
            (&self.api.vocabulary, &remote.vocabulary),
        ] {
            field.update(cx, |field, cx| {
                if field.text() != text.as_str() {
                    field.set_text(text, cx);
                }
            });
        }
    }

    fn save_api(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if !self.page || self.sub != Sub::Api {
            return;
        }
        let read = |field: &Entity<Field>| field.read(cx).text().trim().to_owned();
        let mut remote = self.state.config.remote.clone();
        remote.url = read(&self.api.url);
        remote.model = read(&self.api.model);
        remote.api_key = read(&self.api.key);
        remote.language = read(&self.api.language);
        remote.vocabulary = read(&self.api.vocabulary);
        match remote.kind {
            Kind::OpenaiTranscriptions => remote.whisper_prompt = read(&self.api.prompt),
            Kind::OpenrouterChat => remote.chat_prompt = read(&self.api.prompt),
        }
        if remote != self.state.config.remote {
            self.send(Event::SetRemote(remote));
        }
    }

    /// The other kind, with its usual address if the present one was never changed.
    fn other_kind(&self, kind: Kind) -> Remote {
        let mut remote = self.state.config.remote.clone();
        let usual = |kind| match kind {
            Kind::OpenaiTranscriptions => (remote::DEFAULT_URL, "whisper-1"),
            Kind::OpenrouterChat => (CHAT_URL, CHAT_MODEL),
        };
        if remote.kind != kind {
            let (url, model) = usual(remote.kind);
            if remote.url == url && remote.model == model {
                let (url, model) = usual(kind);
                (remote.url, remote.model) = (url.into(), model.into());
            }
            remote.kind = kind;
        }
        remote
    }

    /// The line of the models page.
    pub(super) fn api_row(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let remote = self.state.config.remote.clone();
        let on = remote.enabled;
        let line = if on || remote.configured() {
            format!("Записи отправляются на {}", host(&remote))
        } else {
            "Не настроено".into()
        };
        let setup = self
            .button(
                "api-open".into(),
                "Настроить",
                Look::Quiet,
                colors,
                cx,
                |this, window, cx| this.show_page(Some(Sub::Api), window, cx),
            )
            .mr(px(-QUIET_INSET));
        let choose =
            (!on && remote.configured() && remote::target(&remote.url).is_ok()).then(|| {
                self.button(
                    "choose-api".into(),
                    "Выбрать",
                    Look::Plain,
                    colors,
                    cx,
                    |this, _, _| {
                        this.send(Event::Model(crate::app::ModelAction::Choose(
                            remote::ID.into(),
                        )))
                    },
                )
            });
        let active = on.then(|| {
            div()
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(7.))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.accent_text)
                .child(div().size(px(8.)).rounded(px(4.)).bg(colors.coral))
                .child("Включена")
        });
        div()
            .flex_shrink_0()
            .mx(px(SIDE))
            .my(px(4.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .when(on, |d| d.bg(colors.surface))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Через API"),
            )
            .child(
                div().text_color(colors.muted).child(
                    "Сервер OpenAI или OpenRouter распознаёт запись после отпускания клавиши.",
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(caption(colors.muted, line).flex_1().min_w_0())
                    .child(setup)
                    .children(choose)
                    .children(active),
            )
    }

    fn privacy_card(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let remote = self.state.config.remote.clone();
        let target = remote::target(&remote.url);
        let title = match (&target, remote.enabled) {
            (Ok(t), true) => format!("Записи диктовки отправляются на {}", t.host),
            (Ok(t), false) => format!("Если включить, записи будут отправляться на {}", t.host),
            (Err(_), _) => "Укажите адрес API".into(),
        };
        let mut detail = match &target {
            Err(error) => {
                let text = remote::Error::Address(*error).to_string();
                return card(colors)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(caption(colors.accent_text, text));
            }
            Ok(t) if t.this_computer => {
                "Это сервер на этом компьютере: записи не уходят в сеть.".to_owned()
            }
            Ok(_) if remote.enabled => {
                "Их слышит этот сервер. Другие программы через локальный адрес и MCP \
                 тоже распознают через него."
                    .into()
            }
            Ok(_) => "Пока выключено, всё распознаётся на этом компьютере.".into(),
        };
        if remote.enabled && self.state.pending {
            detail += " Изменения начнут действовать после диктовки.";
        }
        let on = remote.enabled;
        let toggle = self.button(
            "api-toggle".into(),
            if on {
                "Выключить"
            } else {
                "Включить"
            },
            if on { Look::Plain } else { Look::Primary },
            colors,
            cx,
            move |this, _, _| {
                let mut remote = this.state.config.remote.clone();
                remote.enabled = !on;
                this.send(Event::SetRemote(remote));
            },
        );
        card(colors)
            .when(on, |d| d.bg(faded(colors.coral, 0.16)))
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
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(caption(colors.muted, detail)),
                    )
                    .child(toggle),
            )
    }

    fn kwispr_card(&mut self, colors: Palette, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let local = self.state.kwispr?;
        let text = if local {
            "У Kwispr настроен локальный сервер на этом компьютере. Файл Kwispr не меняется."
        } else {
            "Адрес, модель и ключ можно взять оттуда. Файл Kwispr не меняется."
        };
        let take = self.button(
            "api-import".into(),
            "Взять настройки из Kwispr",
            Look::Plain,
            colors,
            cx,
            |this, _, _| this.send(Event::ImportKwispr),
        );
        Some(
            card(colors).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(caption(colors.muted, text).flex_1().min_w_0())
                    .child(take),
            ),
        )
    }

    /// What came over from Kwispr and has no field.
    fn extras(&mut self, colors: Palette, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let r = &self.state.config.remote;
        let chat = r.kind == Kind::OpenrouterChat;
        let mut found = Vec::new();
        if chat && r.max_tokens > 0 {
            found.push(format!("не больше {} токенов", r.max_tokens));
        }
        if chat && !r.reasoning_effort.is_empty() {
            found.push(format!("рассуждения: {}", r.reasoning_effort));
        }
        if chat && r.allow_empty {
            found.push("пустой ответ считается тишиной".into());
        }
        if !r.http_referer.is_empty() || !r.app_title.is_empty() {
            found.push("имя приложения в заголовках".into());
        }
        if !chat && r.local_stt {
            found.push("локальный сервер Kwispr".into());
        }
        if r.max_attempts < 3 {
            found.push(format!("попыток: {}", r.max_attempts));
        }
        if found.is_empty() {
            return None;
        }
        let clear = self.button(
            "api-extras".into(),
            "Убрать",
            Look::Quiet,
            colors,
            cx,
            |this, _, _| {
                let r = this.state.config.remote.clone();
                let usual = Remote::default();
                this.send(Event::SetRemote(Remote {
                    max_tokens: usual.max_tokens,
                    reasoning_effort: usual.reasoning_effort,
                    allow_empty: usual.allow_empty,
                    http_referer: usual.http_referer,
                    app_title: usual.app_title,
                    local_stt: usual.local_stt,
                    preserve_audio_tail: usual.preserve_audio_tail,
                    allowed_languages: usual.allowed_languages,
                    max_attempts: usual.max_attempts,
                    ..r
                }));
            },
        );
        let text = format!("Ещё из Kwispr: {}.", found.join(", "));
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(caption(colors.muted, text).flex_1().min_w_0())
                .child(clear),
        )
    }

    fn server_card(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let kind = self.state.config.remote.kind;
        let segments = [
            (Kind::OpenaiTranscriptions, "Как у OpenAI", 140.),
            (Kind::OpenrouterChat, "OpenRouter", 130.),
        ]
        .into_iter()
        .map(|(value, label, width)| Segment {
            label,
            width,
            change: Change::Remote(Box::new(self.other_kind(value))),
            selected: value == kind,
        })
        .collect();
        let kinds = div().flex().child(self.pill("kind", segments, colors, cx));
        let hidden = self.api.key.read(cx).hidden;
        let show = self.button(
            "api-show".into(),
            if hidden {
                "Показать"
            } else {
                "Скрыть"
            },
            Look::Quiet,
            colors,
            cx,
            |this, _, cx| {
                this.api.key.update(cx, |field, cx| {
                    field.hidden = !field.hidden;
                    cx.notify();
                });
            },
        );
        let key = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().flex_1().min_w_0().child(self.api.key.clone()))
            .child(show);
        let chat = kind == Kind::OpenrouterChat;
        let checking = matches!(self.state.check, Some(None));
        let check = self.button(
            "api-check".into(),
            "Проверить",
            Look::Plain,
            colors,
            cx,
            move |this, _, _| {
                if !checking {
                    this.send(Event::CheckRemote);
                }
            },
        );
        let (outcome, bad) = match &self.state.check {
            None => (
                "Отправит короткий сгенерированный сигнал, не микрофон.".to_owned(),
                false,
            ),
            Some(None) => ("Проверяю…".into(), false),
            Some(Some(Ok(()))) => ("Сервер ответил: всё работает.".into(), false),
            Some(Some(Err(error))) => (format!("Не получилось: {error}."), true),
        };
        card(colors)
            .child(kinds)
            .child(labelled("Адрес", self.api.url.clone()))
            .child(labelled("Модель", self.api.model.clone()))
            .child(labelled("Ключ", key))
            .children((!chat).then(|| labelled("Язык", self.api.language.clone())))
            .child(labelled(
                if chat {
                    "Инструкция"
                } else {
                    "Подсказка"
                },
                self.api.prompt.clone(),
            ))
            .child(labelled("Словарь", self.api.vocabulary.clone()))
            .children(self.extras(colors, cx))
            .child(
                div().flex().items_center().gap(px(12.)).child(check).child(
                    caption(
                        if bad {
                            colors.accent_text
                        } else {
                            colors.muted
                        },
                        outcome,
                    )
                    .flex_1()
                    .min_w_0(),
                ),
            )
    }

    fn fallback_card(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let on = self.state.config.remote.fallback;
        let local =
            (self.state.models.iter()).any(|m| m.status == crate::models::Status::Installed);
        let (detail, bad) = if !on {
            (
                "Сейчас при ошибке ничего не вставляется. Запись остаётся в памяти: \
                 повторить можно из трея.",
                false,
            )
        } else if local {
            (
                "Вставится текст локальной модели. Запись тоже можно повторить из трея.",
                false,
            )
        } else {
            (
                "Локальной модели нет: скачайте GigaAM-v4 на странице «Модели».",
                true,
            )
        };
        let switch = self.switch("api-fallback", on, colors, cx, Event::Fallback);
        card(colors).child(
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
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Если API не отвечает, распознать на компьютере"),
                        )
                        .child(caption(
                            if bad {
                                colors.accent_text
                            } else {
                                colors.muted
                            },
                            detail,
                        )),
                )
                .child(switch),
        )
    }

    pub(super) fn api_page(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.back_button(colors, cx);
        let header = page_header(back, "Через API");
        let scroll = div()
            .id("api")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(self.privacy_card(colors, cx))
            .children(self.kwispr_card(colors, cx))
            .child(self.server_card(colors, cx))
            .child(self.fallback_card(colors, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(faded_end(scroll, colors))
    }
}
