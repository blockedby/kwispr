//! The layer-shell window and the fake recognition feed.

use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    App, AppContext as _, Bounds, Context, HighlightStyle, IntoElement, ParentElement as _, Pixels,
    Render, Size, Styled as _, StyledText, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, layer_shell::*, point, px, rgba,
};

use crate::{now, say};

const WIDTH: f32 = 560.;
const LINE: f32 = 26.;
const MAX_LINES: f32 = 6.;
const PADDING: f32 = 16.;
const MARGIN: f32 = 24.;
/// Words at the end that a real recognizer could still rewrite.
const UNCONFIRMED: usize = 3;
const TICK: Duration = Duration::from_millis(160);

const PHRASE: &str = "Это проверка наложения для диктовки: слова появляются по одному, \
как от потокового распознавателя речи. Последние несколько слов ещё не подтверждены и поэтому \
нарисованы бледнее остальных. Панель растёт вверх вместе с текстом, переносит строки по ширине, \
а когда упирается в предел высоты, показывает только самые свежие строки. Съешь ещё этих мягких \
французских булок, да выпей чаю. Ёжик, щука, эхо, объявление и подъезд — проверяем редкие буквы. \
Конец тестовой фразы.";

/// Timings in milliseconds, kept across show/hide.
#[derive(Default)]
pub struct Stats {
    updates: usize,
    renders: usize,
    update_to_render: Vec<f64>,
    render_to_frame: Vec<f64>,
}

fn summary(values: &[f64]) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
    if sorted.is_empty() {
        "no samples".into()
    } else {
        format!(
            "n={} p50={:.1} p95={:.1} max={:.1} ms",
            sorted.len(),
            at(0.5),
            at(0.95),
            at(1.0)
        )
    }
}

fn close(window: WindowHandle<Overlay>, cx: &mut App) {
    let _ = window.update(cx, |_, window, _| window.remove_window());
    say!("hidden");
}

struct Overlay {
    words: Vec<&'static str>,
    shown: usize,
    updated_at: Option<f64>,
    stats: Rc<RefCell<Stats>>,
    logged_panel: Rc<RefCell<Option<Bounds<Pixels>>>>,
    feed: Option<Task<()>>,
}

impl Overlay {
    fn new(feeding: bool, stats: Rc<RefCell<Stats>>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            words: PHRASE.split_whitespace().collect(),
            shown: 1,
            updated_at: None,
            stats,
            logged_panel: Default::default(),
            feed: None,
        };
        this.set_feeding(feeding, cx);
        this
    }

    fn set_feeding(&mut self, on: bool, cx: &mut Context<Self>) {
        self.feed = on.then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let alive = this.update(cx, |this, cx| {
                        this.shown = this.shown % this.words.len() + 1;
                        this.updated_at = Some(now());
                        this.stats.borrow_mut().updates += 1;
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
        });
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rendered_at = now();
        {
            let mut stats = self.stats.borrow_mut();
            stats.renders += 1;
            if let Some(updated_at) = self.updated_at.take() {
                stats
                    .update_to_render
                    .push((rendered_at - updated_at) * 1000.);
                let stats = self.stats.clone();
                window.on_next_frame(move |_, _| {
                    stats
                        .borrow_mut()
                        .render_to_frame
                        .push((now() - rendered_at) * 1000.);
                });
            }
        }

        let words = &self.words[..self.shown];
        let text = words.join(" ");
        let confirmed = words.len().saturating_sub(UNCONFIRMED);
        let tail_start = match confirmed {
            0 => 0,
            n => words[..n].join(" ").len() + 1,
        };
        let tail = HighlightStyle {
            // Opaque on purpose: a translucent highlight is blended over the white base.
            color: Some(rgba(0x7d828fff).into()),
            ..Default::default()
        };
        let range = tail_start..text.len();

        let logged = self.logged_panel.clone();
        // The surface has a fixed maximum size and is transparent and click-through;
        // the panel sits at its bottom edge and so grows upward.
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .on_children_prepainted(move |children, window, _| {
                let panel = children.first().copied();
                let mut logged = logged.borrow_mut();
                if let Some(panel) = panel
                    && *logged != Some(panel)
                {
                    *logged = Some(panel);
                    say!(
                        "panel x={} y={} w={} h={} scale={}",
                        f32::from(panel.origin.x),
                        f32::from(panel.origin.y),
                        f32::from(panel.size.width),
                        f32::from(panel.size.height),
                        window.scale_factor()
                    );
                }
            })
            .child(
                div()
                    .w_full()
                    .p(px(PADDING))
                    .rounded(px(18.))
                    .bg(rgba(0x17191fff))
                    // GPUI's default ".SystemUIFont" does not resolve on Linux.
                    .font_family("Noto Sans")
                    .text_color(rgba(0xffffffff))
                    .text_size(px(18.))
                    .line_height(px(LINE))
                    .child(
                        // Bottom-justified clip box: overflow leaves through the top,
                        // so the newest lines stay visible.
                        div()
                            .max_h(px(LINE * MAX_LINES))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .justify_end()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .child(StyledText::new(text).with_highlights([(range, tail)])),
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

pub struct Controller {
    slot: Rc<RefCell<Slot>>,
    feeding: bool,
    throttle: bool,
    stats: Rc<RefCell<Stats>>,
}

impl Controller {
    pub fn new(feeding: bool, throttle: bool) -> Self {
        Self {
            slot: Default::default(),
            feeding,
            throttle,
            stats: Default::default(),
        }
    }

    pub fn show(&mut self, cx: &mut App) {
        {
            let mut slot = self.slot.borrow_mut();
            slot.wanted = true;
            if slot.opening || slot.window.is_some() {
                return;
            }
            slot.opening = true;
        }
        let requested = now();
        let size = Size::new(px(WIDTH), px(LINE * MAX_LINES + PADDING * 2.));
        let options = WindowOptions {
            titlebar: None,
            focus: false,
            is_movable: false,
            // The overlay is never "active", so GPUI would cap it at 30 fps by default.
            inactive_frame_interval: self.throttle.then_some(Duration::from_micros(33_333)),
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size,
            })),
            app_id: Some("org.kwispr.OverlaySpike".into()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "kwispr-overlay".into(),
                layer: Layer::Overlay,
                anchor: Anchor::BOTTOM | Anchor::RIGHT,
                margin: Some((px(0.), px(MARGIN), px(MARGIN), px(0.))),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let (feeding, stats) = (self.feeding, self.stats.clone());
        let opened = cx.open_window(options, move |window, cx| {
            // An empty input region makes every click fall through.
            window.set_input_region(Some(&[]));
            match window.gpu_specs() {
                Some(gpu) => say!(
                    "gpu: {} | driver: {} {} | software: {}",
                    gpu.device_name,
                    gpu.driver_name,
                    gpu.driver_info,
                    gpu.is_software_emulated
                ),
                None => say!("gpu: unknown"),
            }
            cx.new(|cx| Overlay::new(feeding, stats, cx))
        });
        let slot = self.slot.clone();
        cx.spawn(async move |cx| {
            let opened = opened.await;
            let mut slot = slot.borrow_mut();
            slot.opening = false;
            match opened {
                Ok(window) => {
                    say!("shown in {:.0} ms", (now() - requested) * 1000.);
                    if slot.wanted {
                        slot.window = Some(window);
                    } else {
                        cx.update(|cx| close(window, cx));
                    }
                }
                Err(error) => say!("cannot open the overlay: {error:#}"),
            }
        })
        .detach();
    }

    pub fn hide(&mut self, cx: &mut App) {
        let mut slot = self.slot.borrow_mut();
        slot.wanted = false;
        if let Some(window) = slot.window.take() {
            close(window, cx);
        }
    }

    pub fn toggle(&mut self, cx: &mut App) {
        let wanted = self.slot.borrow().wanted;
        if wanted { self.hide(cx) } else { self.show(cx) }
    }

    pub fn set_feeding(&mut self, on: bool, cx: &mut App) {
        self.feeding = on;
        let window = self.slot.borrow().window;
        if let Some(window) = window {
            let _ = window.update(cx, |overlay, _, cx| overlay.set_feeding(on, cx));
        }
        say!("feeding: {on}");
    }

    pub fn stats(&self) {
        let stats = self.stats.borrow();
        say!(
            "stats: updates={} renders={}; update->render {}; render->next frame {}",
            stats.updates,
            stats.renders,
            summary(&stats.update_to_render),
            summary(&stats.render_to_frame)
        );
    }
}
