//! The layer-shell panel in the bottom right corner. The settings window
//! draws the same panel on its stage.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use gpui::{
    App, AppContext as _, Bounds, Div, HighlightStyle, IntoElement, ParentElement as _, Render,
    Rgba, Size, Styled as _, StyledText, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, layer_shell::*, point, px,
};

use crate::{
    instance,
    theme::{self, FONT},
};

const WIDTH: f32 = 560.;
const LINE: f32 = 26.;
const MAX_LINES: f32 = 6.;
const PADDING: f32 = 16.;
const MARGIN: f32 = 24.;

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Status {
    /// Nothing is drawn; used to warm the renderer up.
    Blank,
    #[default]
    Listening,
    Finishing,
    /// The live text stays up while the second pass improves it.
    Refining,
    Error(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub status: Status,
    pub text: String,
    /// Bytes of `text` that will not change any more; the rest is drawn dimmer.
    pub confirmed: usize,
    /// The model recognizes after the release: only a small panel, no place for text.
    pub compact: bool,
    /// The recording goes to an API: a small sign says so.
    pub api: bool,
}

impl View {
    /// `confirmed` is the cleaned confirmed text, `text` the cleaned whole.
    pub fn text(confirmed: &str, text: String, status: Status) -> Self {
        // Cleaning can revise punctuation at the seam, so take the common start.
        let confirmed = confirmed
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        // A word is bright or dim as a whole: a term may have changed only its end.
        let confirmed = if text[confirmed..].starts_with(char::is_alphanumeric) {
            text[..confirmed]
                .trim_end_matches(char::is_alphanumeric)
                .len()
        } else {
            confirmed
        };
        Self {
            status,
            text,
            confirmed,
            compact: false,
            api: false,
        }
    }

    pub fn error(message: String) -> Self {
        Self {
            status: Status::Error(message),
            ..Default::default()
        }
    }
}

/// Loudness of the last five frames, oldest first.
pub type Levels = [f32; 5];
/// How often the bars follow the microphone.
const FRAME: Duration = Duration::from_millis(50);

/// The panel: its surface and type. The overlay is dark on every system.
pub fn panel(size: f32, line: f32) -> Div {
    let colors = theme::palette(true);
    div()
        .p(px(PADDING))
        .rounded(px(18.))
        .bg(colors.surface)
        .font_family(FONT)
        .text_color(colors.text)
        .text_size(px(size))
        .line_height(px(line))
        .flex()
        .items_end()
        .gap(px(12.))
}

/// The icon's mark, alive: sound-wave bars before a text cursor.
pub fn mark(levels: Levels, bars: Rgba, cursor: Rgba, line: f32) -> Div {
    // The outer bars move less, as in the icon.
    let shape = [0.55, 0.85, 1., 0.8, 0.5];
    let height = |i: usize| 4. + (line - 8.) * (levels[i] * shape[i]).clamp(0., 1.);
    let serif = move || div().w(px(9.)).h(px(2.)).rounded(px(1.)).bg(cursor);
    div()
        .flex_shrink_0()
        .h(px(line))
        .flex()
        .items_center()
        .gap(px(2.))
        .children(
            (0..levels.len()).map(|i| div().w(px(3.)).h(px(height(i))).rounded(px(1.5)).bg(bars)),
        )
        .child(
            div()
                .ml(px(3.))
                .h(px(20.))
                .flex()
                .flex_col()
                .items_center()
                .justify_between()
                .child(serif())
                .child(div().w(px(2.5)).h(px(16.)).bg(cursor))
                .child(serif()),
        )
}

/// The panel of a model that gives its text only after the release.
pub fn compact(levels: Levels, bars: Rgba, label: &'static str) -> Div {
    let colors = theme::palette(true);
    panel(18., LINE)
        .items_center()
        .child(mark(levels, bars, colors.text, LINE))
        .child(div().pr(px(4.)).child(label))
}

fn api_sign() -> Div {
    let colors = theme::palette(true);
    div()
        .flex_shrink_0()
        .px(px(7.))
        .h(px(20.))
        .rounded(px(10.))
        .flex()
        .items_center()
        .bg(colors.raised)
        .text_color(colors.muted)
        .text_size(px(11.))
        .child("API")
}

struct Overlay {
    view: Rc<RefCell<View>>,
    levels: Levels,
    _meter: Task<()>,
}

impl Overlay {
    fn new(view: Rc<RefCell<View>>, level: Arc<AtomicU32>, cx: &mut gpui::Context<Self>) -> Self {
        let meter = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let level = f32::from_bits(level.swap(0, Ordering::Relaxed));
                let updated = this.update(cx, |this, cx| {
                    if this.view.borrow().status == Status::Listening {
                        let last = this.levels[4];
                        this.levels.rotate_left(1);
                        // Rises at once, falls gently.
                        this.levels[4] = level.max(last * 0.65);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Self {
            view,
            levels: [0.; 5],
            _meter: meter,
        }
    }
}

impl Render for Overlay {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let view = self.view.borrow().clone();
        if view.status == Status::Blank {
            return div();
        }
        let colors = theme::palette(true);
        if view.compact && !matches!(view.status, Status::Error(_)) {
            let listening = view.status == Status::Listening;
            let (bars, levels, label) = if listening {
                (colors.coral, self.levels, "Слушаю")
            } else {
                (colors.muted, [0.15; 5], "Распознаю")
            };
            return div()
                .size_full()
                .flex()
                .flex_col()
                .justify_end()
                .items_end()
                .child(compact(levels, bars, label).children(view.api.then(api_sign)));
        }
        let refining = view.status == Status::Refining;
        let api = view.api && !matches!(view.status, Status::Error(_));
        let (bars, levels, text, color, dim_from) = match view.status {
            Status::Error(message) => (colors.coral, [0.; 5], message, colors.accent_text, None),
            status => {
                let (bars, levels, placeholder) = if status == Status::Listening {
                    (colors.coral, self.levels, "Слушаю…")
                } else {
                    (colors.muted, [0.15; 5], "Распознаю…")
                };
                if view.text.is_empty() {
                    (bars, levels, placeholder.to_string(), colors.muted, None)
                } else {
                    (bars, levels, view.text, colors.text, Some(view.confirmed))
                }
            }
        };
        let dimmed = dim_from
            .filter(|&from| from < text.len())
            .map(|from| {
                let style = HighlightStyle {
                    // Opaque on purpose: a translucent highlight is blended over white.
                    color: Some(colors.muted.into()),
                    ..Default::default()
                };
                (from..text.len(), style)
            })
            .into_iter()
            .collect::<Vec<_>>();

        // The surface has a fixed maximum size and is transparent and click-through;
        // the panel sits at its bottom edge and so grows upward.
        div().size_full().flex().flex_col().justify_end().child(
            panel(18., LINE)
                .w_full()
                .text_color(color)
                .child(mark(levels, bars, colors.text, LINE))
                .child(
                    // Bottom-justified clip box: overflow leaves through the top,
                    // so the newest lines stay visible.
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_h(px(LINE * MAX_LINES))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .child(
                            div()
                                .flex_shrink_0()
                                .child(StyledText::new(text).with_highlights(dimmed)),
                        )
                        // A line of its own, so that the text above does not wrap anew.
                        .children(refining.then(|| {
                            div()
                                .flex_shrink_0()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(colors.muted)
                                .child("уточняю…")
                        })),
                )
                .children(api.then(api_sign)),
        )
    }
}

/// Window creation is asynchronous, so what is wanted and what exists are kept apart.
#[derive(Default)]
struct Slot {
    wanted: bool,
    opening: bool,
    window: Option<WindowHandle<Overlay>>,
}

#[derive(Default)]
pub struct Controller {
    slot: Rc<RefCell<Slot>>,
    view: Rc<RefCell<View>>,
    /// Loudness since the overlay last looked, as `f32` bits; the microphone
    /// thread writes it.
    pub level: Arc<AtomicU32>,
}

fn close(window: WindowHandle<Overlay>, cx: &mut App) {
    let _ = window.update(cx, |_, window, _| window.remove_window());
    log::info!("overlay hidden");
}

impl Controller {
    pub fn show(&self, view: View, cx: &mut App) {
        *self.view.borrow_mut() = view;
        {
            let mut slot = self.slot.borrow_mut();
            slot.wanted = true;
            if let Some(window) = slot.window {
                let _ = window.update(cx, |_, _, cx| cx.notify());
                return;
            }
            if std::mem::replace(&mut slot.opening, true) {
                return;
            }
        }
        let options = WindowOptions {
            titlebar: None,
            focus: false,
            is_movable: false,
            // The overlay is never "active", so GPUI would cap it at 30 fps by default.
            inactive_frame_interval: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: Size::new(px(WIDTH), px(LINE * MAX_LINES + PADDING * 2.)),
            })),
            app_id: Some(instance::app_id()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: instance::name(),
                layer: Layer::Overlay,
                anchor: Anchor::BOTTOM | Anchor::RIGHT,
                margin: Some((px(0.), px(MARGIN), px(MARGIN), px(0.))),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let view = self.view.clone();
        let level = self.level.clone();
        let opened = cx.open_window(options, move |window, cx| {
            // An empty input region makes every click fall through.
            window.set_input_region(Some(&[]));
            window.on_next_frame(|_, _| log::info!("overlay visible"));
            cx.new(|cx| Overlay::new(view, level, cx))
        });
        let slot = self.slot.clone();
        cx.spawn(async move |cx| {
            let opened = opened.await;
            let mut slot = slot.borrow_mut();
            slot.opening = false;
            match opened {
                Ok(window) => {
                    if slot.wanted {
                        slot.window = Some(window);
                        cx.update(|cx| {
                            let _ = window.update(cx, |_, _, cx| cx.notify());
                        });
                    } else {
                        cx.update(|cx| close(window, cx));
                    }
                }
                Err(error) => log::error!("cannot open the overlay: {error:#}"),
            }
        })
        .detach();
    }

    /// The first window initializes the GPU, which takes a few hundred
    /// milliseconds. Doing that on an invisible one keeps the first press quick.
    pub fn warm_up(&self, cx: &mut App) {
        let blank = View {
            status: Status::Blank,
            ..Default::default()
        };
        self.show(blank, cx);
    }

    /// Drops the warm-up window unless something real has replaced it.
    pub fn end_warm_up(&self, cx: &mut App) {
        if self.view.borrow().status == Status::Blank {
            self.hide(cx);
        }
    }

    pub fn hide(&self, cx: &mut App) {
        let mut slot = self.slot.borrow_mut();
        slot.wanted = false;
        if let Some(window) = slot.window.take() {
            close(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmed_part_is_the_common_start() {
        let view = View::text("Да, нет", "Да, нет. Ещё".into(), Status::Listening);
        assert_eq!(&view.text[..view.confirmed], "Да, нет");
        let revised = View::text("Да.", "Да, и ещё".into(), Status::Listening);
        assert_eq!(&revised.text[..revised.confirmed], "Да");
    }

    #[test]
    fn a_term_across_the_boundary_is_dim_as_a_whole() {
        let split = |confirmed: &str, text: &str| {
            let view = View::text(confirmed, text.into(), Status::Listening);
            view.text[..view.confirmed].to_owned()
        };
        // "пул" is confirmed, "пул реквест" becomes "pull request".
        assert_eq!(split("Открой пул", "Открой pull request"), "Открой ");
        assert_eq!(split("на pull request", "на pull requests"), "на pull ");
        assert_eq!(split("на GitHub", "на GitHub и"), "на GitHub");
        assert_eq!(split("слово", "слово"), "слово");
    }
}
