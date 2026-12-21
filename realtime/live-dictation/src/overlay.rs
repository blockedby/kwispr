//! The layer-shell panel in the bottom right corner.

use std::{cell::RefCell, rc::Rc};

use gpui::{
    App, AppContext as _, Bounds, HighlightStyle, IntoElement, ParentElement as _, Render, Size,
    Styled as _, StyledText, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, layer_shell::*, point, px, rgba,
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
    Error(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub status: Status,
    pub text: String,
    /// Bytes of `text` that will not change any more; the rest is drawn dimmer.
    pub confirmed: usize,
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
            .sum();
        Self {
            status,
            text,
            confirmed,
        }
    }

    pub fn error(message: String) -> Self {
        Self {
            status: Status::Error(message),
            ..Default::default()
        }
    }
}

struct Overlay {
    view: Rc<RefCell<View>>,
}

impl Render for Overlay {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let view = self.view.borrow().clone();
        if view.status == Status::Blank {
            return div();
        }
        let (dot, text, color, dim_from) = match view.status {
            Status::Error(message) => (0xff6b6bff, message, 0xffb4b4ff, None),
            status => {
                let (dot, placeholder) = if status == Status::Listening {
                    (0xff5555ff, "Слушаю…")
                } else {
                    (0xe0a040ff, "Распознаю…")
                };
                if view.text.is_empty() {
                    (dot, placeholder.to_string(), 0x7d828fff, None)
                } else {
                    (dot, view.text, 0xffffffff, Some(view.confirmed))
                }
            }
        };
        let dimmed = dim_from
            .filter(|&from| from < text.len())
            .map(|from| {
                let style = HighlightStyle {
                    // Opaque on purpose: a translucent highlight is blended over white.
                    color: Some(rgba(0x7d828fff).into()),
                    ..Default::default()
                };
                (from..text.len(), style)
            })
            .into_iter()
            .collect::<Vec<_>>();

        // The surface has a fixed maximum size and is transparent and click-through;
        // the panel sits at its bottom edge and so grows upward.
        div().size_full().flex().flex_col().justify_end().child(
            div()
                .w_full()
                .p(px(PADDING))
                .rounded(px(18.))
                .bg(rgba(0x17191fff))
                // GPUI's default ".SystemUIFont" does not resolve on Linux.
                .font_family("Noto Sans")
                .text_color(rgba(color))
                .text_size(px(18.))
                .line_height(px(LINE))
                .flex()
                .items_end()
                .gap(px(12.))
                .child(
                    div()
                        .flex_shrink_0()
                        .mb(px((LINE - 10.) / 2.))
                        .size(px(10.))
                        .rounded(px(5.))
                        .bg(rgba(dot)),
                )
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
                        ),
                ),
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
            app_id: Some("org.kwispr.Live".into()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "kwispr-live".into(),
                layer: Layer::Overlay,
                anchor: Anchor::BOTTOM | Anchor::RIGHT,
                margin: Some((px(0.), px(MARGIN), px(MARGIN), px(0.))),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let view = self.view.clone();
        let opened = cx.open_window(options, move |window, cx| {
            // An empty input region makes every click fall through.
            window.set_input_region(Some(&[]));
            window.on_next_frame(|_, _| log::info!("overlay visible"));
            cx.new(|_| Overlay { view })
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
}
