//! The groups under the stage and the controls they are made of. Everything
//! that can be clicked is a tab stop, and Space or Enter click it.

use super::*;
use gpui::{
    ElementId, MouseDownEvent, MouseMoveEvent, MouseUpEvent, anchored, canvas, deferred, fill,
};

/// A focus ring that shows only for the keyboard and costs no layout.
const RING: f32 = 2.;

impl Menu {
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Paste => "paste",
            Self::Compute => "compute",
            Self::FileModel => "file-model",
            Self::FilePeople => "file-people",
        }
    }
}

const PASTE: [(PasteMethod, &str); 4] = [
    (PasteMethod::ShiftInsert, "Shift+Insert"),
    (PasteMethod::CtrlV, "Ctrl+V"),
    (PasteMethod::CtrlShiftV, "Ctrl+Shift+V · терминал"),
    (PasteMethod::None, "Только в буфер обмена"),
];

/// One choice of a segmented pill.
pub(super) struct Segment {
    pub label: &'static str,
    pub width: f32,
    pub change: Change,
    pub selected: bool,
}

/// What a slider sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Slide {
    /// How long recording goes on after the release, in milliseconds.
    Tail,
    /// How much quieter other sounds are while recording, in percent.
    Quiet,
}

impl Slide {
    fn id(self) -> &'static str {
        match self {
            Self::Tail => "tail",
            Self::Quiet => "quiet",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Tail => "Хвост записи",
            Self::Quiet => "Приглушать звук",
        }
    }

    fn step(self) -> u64 {
        match self {
            Self::Tail => 50,
            Self::Quiet => 5,
        }
    }

    fn max(self) -> u64 {
        match self {
            Self::Tail => 1000,
            Self::Quiet => 100,
        }
    }

    fn saved(self, config: &Config) -> u64 {
        match self {
            Self::Tail => config.stop_delay_ms,
            Self::Quiet => config.quiet_percent.into(),
        }
    }

    fn change(self, value: u64) -> Change {
        match self {
            Self::Tail => Change::StopDelay(value),
            Self::Quiet => Change::Quiet(value as u32),
        }
    }

    fn shown(self, value: u64) -> String {
        match self {
            Self::Tail => format!("{:.2} с", value as f32 / 1000.).replace('.', ","),
            Self::Quiet if value == 0 => "Нет".into(),
            Self::Quiet => format!("{value} %"),
        }
    }
}

pub(super) fn card(colors: Palette, title: &'static str) -> gpui::Div {
    div()
        .rounded(px(14.))
        .bg(colors.surface)
        .p(px(CARD_PADDING))
        .flex()
        .flex_col()
        .child(
            div()
                .mb(px(TITLE_GAP))
                .text_size(px(12.))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.muted)
                .child(title),
        )
}

/// One row of a card.
pub(super) fn row() -> gpui::Div {
    div()
        .h(px(ROW))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
}

/// A one-line label with a control at the right end.
pub(super) fn line(label: &'static str, control: impl IntoElement) -> gpui::Div {
    row()
        .child(div().whitespace_nowrap().child(label))
        .child(control)
}

/// Two cells of a full-width card. Their edges are those of what stands in the two
/// columns of cards.
pub(super) fn pair(left: gpui::Div, right: gpui::Div) -> gpui::Div {
    div()
        .flex()
        .gap(px(CARD_PADDING * 2. + GAP))
        .child(left.flex_1().min_w_0())
        .child(right.flex_1().min_w_0())
}

fn small(color: gpui::Rgba, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(color)
        .child(text.into())
}

/// The ring of the microphone check: what is left of its five seconds.
fn ring(left: f32, track: gpui::Rgba, color: gpui::Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let center = bounds.center();
            let radius = f32::from(bounds.size.width) / 2. - 2.;
            let arc = |share: f32| {
                let steps = (share * 60.).ceil().max(1.) as usize;
                let mut path = gpui::PathBuilder::stroke(px(3.));
                for step in 0..=steps {
                    let angle = std::f32::consts::TAU * share * step as f32 / steps as f32;
                    let to = point(
                        center.x + px(radius * angle.sin()),
                        center.y - px(radius * angle.cos()),
                    );
                    if step == 0 {
                        path.move_to(to);
                    } else {
                        path.line_to(to);
                    }
                }
                path.build()
            };
            for (share, color) in [(1., track), (left.clamp(0., 1.), color)] {
                if let Ok(path) = arc(share) {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .size(px(32.))
}

impl Settings {
    /// A focusable, clickable box.
    pub(super) fn pressable(
        &mut self,
        id: impl Into<SharedString>,
        colors: Palette,
        cx: &mut Context<Self>,
        click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let id: SharedString = id.into();
        let handle = self.handle(&id, cx);
        div()
            .id(ElementId::Name(id))
            .track_focus(&handle)
            .border(px(RING))
            .border_color(gpui::transparent_black())
            .rounded(px(10.))
            .cursor_pointer()
            .focus_visible(move |style| style.border_color(colors.accent_text))
            .on_click(cx.listener(move |this, _, window, cx| {
                click(this, window, cx);
                cx.notify();
            }))
    }

    /// Choices side by side; the highlight slides to the selected one.
    pub(super) fn pill(
        &mut self,
        id: &'static str,
        segments: Vec<Segment>,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let selected = segments.iter().position(|s| s.selected);
        let labels = segments.iter().map(|s| (s.label, s.width, false)).collect();
        let changes: Vec<_> = segments.into_iter().map(|s| s.change).collect();
        self.segmented(
            id,
            selected.unwrap_or(usize::MAX),
            labels,
            colors,
            cx,
            move |this, index, _| this.send(Event::Change(changes[index].clone())),
        )
    }

    /// The pill itself: labels with their widths and whether each carries a dot.
    pub(super) fn segmented(
        &mut self,
        id: &'static str,
        selected: usize,
        segments: Vec<(&'static str, f32, bool)>,
        colors: Palette,
        cx: &mut Context<Self>,
        click: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> gpui::Div {
        let click = Rc::new(click);
        let at: f32 = segments.iter().take(selected).map(|s| s.1).sum();
        let (at, width) = segments.get(selected).map_or((0., 0.), |s| (at, s.1));
        let at = self.tween(format!("{id}-at"), at);
        let width = self.tween(format!("{id}-width"), width);
        let mut bar = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .rounded(px(13.))
            .bg(colors.raised)
            .p(px(3.))
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .bottom(px(3.))
                    .left(px(3. + at))
                    .w(px(width))
                    .rounded(px(10.))
                    .bg(colors.coral),
            );
        for (index, (label, width, dot)) in segments.into_iter().enumerate() {
            let chosen = index == selected;
            let click = click.clone();
            let button = self
                .pressable(format!("{id}-{index}"), colors, cx, move |this, _, cx| {
                    click(this, index, cx)
                })
                .relative()
                .w(px(width))
                .h(px(BUTTON_HEIGHT - 6.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .whitespace_nowrap()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if chosen { colors.on_coral } else { colors.text })
                // On the coral highlight the coral ring would vanish.
                .when(chosen, |b| {
                    b.focus_visible(move |style| style.border_color(colors.text))
                })
                .child(label)
                .when(dot, |b| {
                    let color = if chosen {
                        colors.on_coral
                    } else {
                        colors.coral
                    };
                    b.child(div().size(px(6.)).rounded(px(3.)).bg(color))
                });
            bar = bar.child(button);
        }
        bar
    }

    pub(super) fn switch(
        &mut self,
        id: &'static str,
        on: bool,
        colors: Palette,
        cx: &mut Context<Self>,
        event: fn(bool) -> Event,
    ) -> gpui::Stateful<gpui::Div> {
        let slide = self.tween(id, if on { 1. } else { 0. });
        let track = if on { colors.coral } else { colors.raised };
        self.pressable(id, colors, cx, move |this, _, _| this.send(event(!on)))
            // The ring hangs past the track, so that the track ends where buttons do.
            .mr(px(-2. * RING))
            .rounded(px(18.))
            .p(px(2.))
            .child(
                div()
                    .w(px(46.))
                    .h(px(26.))
                    .rounded(px(13.))
                    .bg(track)
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .left(px(3. + 20. * slide))
                            .size(px(20.))
                            .rounded(px(10.))
                            .bg(if on { colors.on_coral } else { colors.muted }),
                    ),
            )
    }

    /// The current value as a button; the choices float under it.
    pub(super) fn dropdown(
        &mut self,
        menu: Menu,
        width: f32,
        choices: Vec<(String, bool, Change)>,
        current: String,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let id = menu.id();
        let open = self.open == Some(menu);
        let selected = choices.iter().position(|c| c.1).unwrap_or(0);
        let head = self
            .pressable(id, colors, cx, move |this, window, cx| {
                this.open = (this.open != Some(menu)).then_some(menu);
                if menu == Menu::Device {
                    this.send(Event::RefreshDevices);
                }
                if menu == Menu::Compute {
                    this.send(Event::RefreshCompute);
                }
                if this.open.is_some() {
                    // The item exists from the next frame on; its handle now.
                    let item: SharedString = format!("{}-{selected}", menu.id()).into();
                    let handle = this.handle(&item, cx);
                    window.focus(&handle, cx);
                }
            })
            .w_full()
            .h(px(BUTTON_HEIGHT))
            .px(px(12.))
            .bg(colors.raised)
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().truncate().child(current))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(colors.muted)
                    .child(if open { "▲" } else { "▼" }),
            );
        let column = div().flex().flex_col().child(head);
        let shown = self.tween(format!("{id}-open"), if open { 1. } else { 0. });
        if !open {
            return column;
        }
        self.items.clear();
        let mut list = div()
            .occlude()
            .w(px(width))
            .mt(px(6. - 4. * (1. - shown)))
            .mb(px(6.))
            .p(px(4.))
            .rounded(px(12.))
            .bg(colors.raised)
            .opacity(shown)
            .shadow(vec![BoxShadow {
                color: faded(rgb(0x000000), 0.45).into(),
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }])
            .font_family(FONT)
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(colors.text)
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.open = None;
                cx.notify();
            }));
        for (index, (label, selected, change)) in choices.into_iter().enumerate() {
            let item_id: SharedString = format!("{id}-{index}").into();
            self.items.push(item_id.clone());
            let item = self
                .pressable(item_id, colors, cx, move |this, window, cx| {
                    this.send(Event::Change(change.clone()));
                    this.open = None;
                    this.focus_on(id, window, cx);
                })
                .rounded(px(8.))
                .px(px(8.))
                .py(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .hover(move |style| style.bg(colors.surface))
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(6.))
                        .rounded(px(3.))
                        .when(selected, |d| d.bg(colors.coral)),
                )
                .child(div().flex_1().min_w_0().truncate().child(label));
            list = list.child(item);
        }
        // Laid out in an empty box of its own, so that it opens beside the button: above
        // the one at the bottom of the window, below the others.
        let above = menu == Menu::Compute;
        let floating = anchored()
            .snap_to_window()
            .when(above, |a| a.anchor(gpui::Anchor::BottomLeft))
            .child(list);
        let slot = div().h(px(0.)).child(deferred(floating).with_priority(1));
        if above {
            div().flex().flex_col().child(slot).child(column)
        } else {
            column.child(slot)
        }
    }

    fn slider_value(&self, slide: Slide, x: Pixels) -> u64 {
        let track = self.sliders[slide as usize].get();
        let share = f32::from(x - track.origin.x) / f32::from(track.size.width).max(1.);
        let steps = (share.clamp(0., 1.) * (slide.max() / slide.step()) as f32).round();
        steps as u64 * slide.step()
    }

    pub(super) fn drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((slide, _)) = self.dragging
            && event.pressed_button == Some(MouseButton::Left)
        {
            self.dragging = Some((slide, self.slider_value(slide, event.position.x)));
            cx.notify();
        }
    }

    /// The value is saved once, when the thumb is let go.
    pub(super) fn drop_slider(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((slide, value)) = self.dragging.take() {
            self.send(Event::Change(slide.change(value)));
            cx.notify();
        }
    }

    /// A row with the label, the track and the value.
    pub(super) fn slider(
        &mut self,
        slide: Slide,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let saved = slide.saved(&self.state.config);
        let value = (self.dragging)
            .filter(|(dragged, _)| *dragged == slide)
            .map_or(saved, |(_, value)| value);
        let (step, max) = (slide.step(), slide.max());
        let share = (value as f32 / max as f32).min(1.);
        let bounds = self.sliders[slide as usize].clone();
        let painted = canvas(
            move |area, _, _| bounds.set(area),
            move |area, (), window, _| {
                let middle = area.center().y;
                let width = area.size.width;
                let bar = |to: Pixels| Bounds {
                    origin: point(area.origin.x, middle - px(3.)),
                    size: Size::new(to, px(6.)),
                };
                window.paint_quad(fill(bar(width), colors.raised).corner_radii(px(3.)));
                window.paint_quad(fill(bar(width * share), colors.coral).corner_radii(px(3.)));
                let thumb = Bounds {
                    origin: point(area.origin.x + width * share - px(9.), middle - px(9.)),
                    size: Size::new(px(18.), px(18.)),
                };
                window.paint_quad(fill(thumb, colors.text).corner_radii(px(9.)));
                if !colors.dark {
                    window.paint_quad(
                        gpui::outline(thumb, colors.coral, Default::default()).corner_radii(px(9.)),
                    );
                }
            },
        )
        .size_full();
        let handle = self.handle(&slide.id().into(), cx);
        let track = div()
            .id(slide.id())
            .track_focus(&handle)
            .border(px(RING))
            .border_color(gpui::transparent_black())
            .rounded(px(10.))
            .focus_visible(move |style| style.border_color(colors.accent_text))
            .cursor_pointer()
            .h(px(BUTTON_HEIGHT))
            .px(px(10.))
            .child(painted)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.dragging = Some((slide, this.slider_value(slide, event.position.x)));
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, _| {
                let next = match event.keystroke.key.as_str() {
                    "left" | "down" => saved.saturating_sub(step).min(max),
                    "right" | "up" => (saved + step).min(max.max(saved)),
                    "home" => 0,
                    "end" => max,
                    _ => return,
                };
                this.send(Event::Change(slide.change(next)));
            }));
        row()
            .child(div().whitespace_nowrap().child(slide.label()))
            .child(track.flex_1())
            .child(
                div()
                    .w(px(44.))
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_color(colors.muted)
                    .child(slide.shown(value)),
            )
    }

    fn microphone(&mut self, width: f32, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let state = &self.state;
        let saved = state.config.audio_device.clone();
        let devices = state.devices.as_ref().and_then(|d| d.as_ref().ok());
        let mut choices = vec![(
            "Как в системе".to_string(),
            saved.is_empty(),
            Change::Device(String::new()),
        )];
        for device in devices.into_iter().flatten() {
            choices.push((
                device.description.clone(),
                saved == device.name,
                Change::Device(device.name.clone()),
            ));
        }
        if !saved.is_empty() && !choices.iter().any(|c| c.1) {
            let absent = if devices.is_some() {
                format!("Не подключён: {saved}")
            } else {
                saved.clone()
            };
            choices.push((absent, true, Change::Device(saved.clone())));
        }
        let current = choices
            .iter()
            .find(|c| c.1)
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let broken = match &state.devices {
            Some(Err(error)) => Some(format!("Список микрофонов недоступен: {error}")),
            _ => None,
        };
        let error = state.meter_error.clone().or(broken);
        let running = state.level.is_some();
        let left = state.meter_left;
        let inner = width - CARD_PADDING * 2.;
        let list = self.dropdown(Menu::Device, inner, choices, current, colors, cx);

        let check = self
            .pressable("meter", colors, cx, move |this, _, _| {
                this.send(Event::Meter(!running))
            })
            .h(px(BUTTON_HEIGHT))
            .flex()
            .items_center()
            .justify_center();
        let check = if running {
            check.rounded(px(18.)).w(px(BUTTON_HEIGHT)).child(
                div()
                    .relative()
                    .size(px(32.))
                    .child(ring(left, colors.raised, colors.coral))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .child(format!("{}", (left * 5.).ceil().max(1.))),
                    ),
            )
        } else {
            check
                .rounded(px(18.))
                .px(px(12.))
                .bg(colors.raised)
                .text_size(px(13.))
                .child("Проверить")
        };
        let bar_color = if running {
            colors.coral
        } else {
            faded(colors.muted, 0.45)
        };
        let wave = div()
            .flex_1()
            .min_w_0()
            .h(px(36.))
            .flex()
            .items_center()
            .justify_between()
            .children(self.levels.iter().map(|&level| {
                div()
                    .w(px(3.))
                    .h(px(4. + 32. * level))
                    .rounded(px(1.5))
                    .bg(bar_color)
            }));
        // A complaint takes the place of the wave, so that no card changes its height; only
        // a very long one makes the row, and with it the pair of cards, taller.
        let beside = match error {
            Some(error) if !running => small(colors.accent_text, error)
                .flex_1()
                .min_w_0()
                .into_any_element(),
            _ => wave.into_any_element(),
        };
        card(colors, "МИКРОФОН")
            .child(row().child(div().flex_1().min_w_0().child(list)))
            .child(row().h_auto().min_h(px(ROW)).child(check).child(beside))
    }

    fn text_card(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let config = &self.state.config;
        let (fillers, profanity) = (config.fillers, config.profanity);
        let switch = self.switch("fillers", fillers, colors, cx, |on| {
            Event::Change(Change::Fillers(on))
        });
        let segments = [
            (Profanity::Off, "Оставлять", 92.),
            (Profanity::Remove, "Убирать", 80.),
            (Profanity::Mask, "***", 50.),
        ]
        .into_iter()
        .map(|(value, label, width)| Segment {
            label,
            width,
            change: Change::Profanity(value),
            selected: value == profanity,
        })
        .collect();
        let pill = self.pill("profanity", segments, colors, cx);
        let (terms, count) = (
            self.state.config.english_terms,
            self.state.config.words.len(),
        );
        let terms = self.switch("terms", terms, colors, cx, |on| {
            Event::Change(Change::EnglishTerms(on))
        });
        let words = self
            .pressable("words-open", colors, cx, |this, window, cx| {
                this.show_page(Some(Sub::Words), window, cx)
            })
            .h(px(36.))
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
                "Добавить".to_string()
            } else {
                count.to_string()
            })
            .child(div().text_color(colors.muted).child("›"));
        card(colors, "ТЕКСТ")
            .child(pair(
                line("Убирать слова-паразиты", switch),
                line("Английские термины латиницей", terms),
            ))
            .child(pair(line("Мат", pill), line("Свои слова", words)))
    }

    fn paste_card(&mut self, width: f32, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let paste = self.state.config.paste;
        let choices: Vec<_> = PASTE
            .iter()
            .map(|&(method, label)| (label.to_string(), method == paste, Change::Paste(method)))
            .collect();
        let current = choices
            .iter()
            .find(|c| c.1)
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let inner = width - CARD_PADDING * 2.;
        let list = self.dropdown(Menu::Paste, inner, choices, current, colors, cx);
        let tail = self.slider(Slide::Tail, colors, cx);
        card(colors, "ВСТАВКА")
            .child(row().child(div().flex_1().min_w_0().child(list)))
            .child(tail)
    }

    fn app_card(&mut self, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let on = self.state.autostart;
        let switch = self.switch("autostart", on, colors, cx, Event::Autostart);
        // What is open, at a glance.
        let config = &self.state.config;
        let busy = config.api && self.state.api_error.is_some()
            || config.mcp && self.state.mcp_error.is_some();
        let (state, on) = match (config.api, config.mcp) {
            _ if busy => ("Не работает", true),
            (true, true) if config.api_lan => ("Сеть и MCP", true),
            (true, true) => ("URL и MCP", true),
            (true, false) if config.api_lan => ("URL в сети", true),
            (true, false) => ("URL", true),
            (false, true) => ("MCP", true),
            (false, false) => ("Выключен", false),
        };
        let access = self
            .pressable("access-open", colors, cx, |this, window, cx| {
                this.show_page(Some(Sub::Access), window, cx)
            })
            .h(px(36.))
            .px(px(12.))
            .rounded(px(18.))
            .bg(colors.raised)
            .hover(move |style| style.text_color(colors.accent_text))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when(on, |d| {
                let dot = if busy {
                    colors.accent_text
                } else {
                    colors.coral
                };
                d.child(div().size(px(8.)).rounded(px(4.)).bg(dot))
            })
            .child(div().whitespace_nowrap().child(state))
            .child(div().text_color(colors.muted).child("›"));
        card(colors, "ПРИЛОЖЕНИЕ").child(pair(
            line("Запускать при входе", switch),
            line("Доступ для программ", access),
        ))
    }

    pub(super) fn groups(
        &mut self,
        column: f32,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Built in the order Tab goes through them.
        let microphone = self.microphone(column, colors, cx);
        let paste = self.paste_card(column, colors, cx);
        let text = self.text_card(colors, cx);
        let app = self.app_card(colors, cx);
        div()
            .px(px(SIDE))
            .flex()
            .flex_col()
            .gap(px(GAP))
            // Cards side by side are stretched to the taller of the two.
            .child(
                div()
                    .flex()
                    .gap(px(GAP))
                    .child(microphone.w(px(column)))
                    .child(paste.w(px(column))),
            )
            .child(text)
            .child(app)
            .into_any_element()
    }
}
