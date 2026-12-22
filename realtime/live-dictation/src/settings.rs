//! The settings window. A stage on top shows the dictation, groups of settings
//! sit below it. It shows `State`, which the app pushes into it, and reports
//! every choice back as an event; it keeps no settings of its own.

mod controls;
mod stage;

use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, BoxShadow, Context, CursorStyle, Decorations,
    FocusHandle, FontFeatures, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    KeyUpEvent, MouseButton, ParentElement as _, Pixels, Render, ResizeEdge, ScrollHandle,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription,
    TitlebarOptions, Window, WindowAppearance, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, div, point, prelude::FluentBuilder as _, px, rgb,
};

use crate::{
    app::{Event, Sender},
    config::{Config, DeviceKind, Mode, PasteMethod, Profanity},
    devices::Device,
    instance,
    keys::{Press, spec_of},
    options::Change,
    theme::{self, FONT, Palette, faded},
};

const TITLE: &str = "Настройки диктовки";
/// The visible panel.
const WIDTH: f32 = 720.;
const HEIGHT: f32 = 640.;
const MIN_WIDTH: f32 = 700.;
const MIN_HEIGHT: f32 = 480.;
/// The invisible margin around it that holds the shadow and the resize edges.
const SHADOW: f32 = 24.;
const RADIUS: f32 = 16.;
const EDGE: f32 = 8.;
const SIDE: f32 = 16.;
const GAP: f32 = 12.;
const CARD_PADDING: f32 = 14.;
const DELAY_STEP: u64 = 50;
const DELAY_MAX: u64 = 1000;
/// Bars of the microphone check.
const BARS: usize = 40;
/// The stage stops this long after the window loses focus.
const IDLE_AFTER: Duration = Duration::from_secs(3);
const STAGE_FRAME: Duration = Duration::from_millis(33);
/// How long a dictation tried in the window stays on the stage.
const TRIED_SHOWN: Duration = Duration::from_secs(6);
/// Base duration of a transition, before the system's speed setting.
const TRANSITION: f32 = 0.18;

/// Everything the window shows.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub config: Config,
    /// `None` until the sound server has answered.
    pub devices: Option<Result<Vec<Device>, String>>,
    pub autostart: bool,
    /// A dictation is running.
    pub busy: bool,
    /// Some choices wait for its end.
    pub pending: bool,
    /// The real hotkey is held.
    pub key_down: bool,
    pub hotkey_error: Option<String>,
    /// The config file cannot be read; it is left alone.
    pub file_error: Option<String>,
    pub save_error: Option<String>,
    /// Level of the microphone check while it runs.
    pub level: Option<f32>,
    /// Counts the levels, so that equal ones are told apart.
    pub meter_frame: u64,
    /// Share of the check's time still to run.
    pub meter_left: f32,
    pub meter_error: Option<String>,
    /// The text of the last dictation made into this window, and its number.
    pub tried: Option<(u64, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Device,
    Paste,
}

struct Tween {
    from: f32,
    to: f32,
    at: Instant,
}

pub struct Settings {
    state: State,
    sender: Sender,
    focus: HashMap<SharedString, FocusHandle>,
    root: FocusHandle,
    scroll: ScrollHandle,
    open: Option<Menu>,
    /// Items of the open menu, for the arrow keys.
    items: Vec<SharedString>,
    capturing: bool,
    /// The captured spec, sent when the key comes up again.
    captured: Option<String>,
    refusal: Option<&'static str>,
    /// Speed of motion; 0 when the system asks for none.
    motion: f32,
    tweens: HashMap<SharedString, Tween>,
    /// A transition is under way in the frame being built.
    moving: bool,
    /// Time of the stage, seconds; it stands still while nothing is animated.
    clock: f32,
    ticking: bool,
    blurred: Option<Instant>,
    levels: VecDeque<f32>,
    tried_since: Option<Instant>,
    slider: Rc<Cell<Bounds<Pixels>>>,
    dragging: Option<u64>,
    _subscriptions: Vec<Subscription>,
}

impl Drop for Settings {
    fn drop(&mut self) {
        let _ = self.sender.unbounded_send(Event::SettingsClosed);
    }
}

/// `KWISPR_LIVE_THEME=light|dark` overrides the system.
fn is_dark(appearance: WindowAppearance) -> bool {
    match std::env::var("KWISPR_LIVE_THEME").as_deref() {
        Ok("light") => false,
        Ok("dark") => true,
        _ => matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    }
}

impl Settings {
    fn new(state: State, sender: Sender, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root = cx.focus_handle();
        window.focus(&root, cx);
        let appearance = cx.observe_window_appearance(window, |_, _, cx| cx.notify());
        let visibility = cx.observe_window_visibility(window, |_, _, _, cx| cx.notify());
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.blurred = None;
                this.send(Event::SettingsActivated);
            } else {
                this.blurred = Some(Instant::now());
                this.open = None;
                this.dragging = None;
                if this.capturing {
                    this.end_capture(None, cx);
                }
            }
            cx.notify();
        });
        Self {
            state,
            sender,
            focus: HashMap::new(),
            root,
            scroll: ScrollHandle::new(),
            open: None,
            items: Vec::new(),
            capturing: false,
            captured: None,
            refusal: None,
            motion: theme::motion(),
            tweens: HashMap::new(),
            moving: false,
            clock: 0.,
            ticking: false,
            // Until the compositor says it is active.
            blurred: Some(Instant::now()),
            levels: std::iter::repeat_n(0., BARS).collect(),
            tried_since: None,
            slider: Default::default(),
            dragging: None,
            _subscriptions: vec![appearance, visibility, activation],
        }
    }

    pub fn set(&mut self, state: State, cx: &mut Context<Self>) {
        if self.state == state {
            return;
        }
        if state.level.is_none() {
            self.levels.iter_mut().for_each(|l| *l = 0.);
        } else if state.meter_frame != self.state.meter_frame {
            let last = self.levels.back().copied().unwrap_or(0.);
            let level = state.level.unwrap_or(0.).max(last * 0.6);
            self.levels.pop_front();
            self.levels.push_back(level);
        }
        if state.tried != self.state.tried && state.tried.is_some() {
            self.tried_since = Some(Instant::now());
        }
        self.state = state;
        cx.notify();
    }

    fn send(&self, event: Event) {
        let _ = self.sender.unbounded_send(event);
    }

    /// Eases towards `target` whenever it changes.
    fn tween(&mut self, key: impl Into<SharedString>, target: f32) -> f32 {
        let duration = TRANSITION * self.motion;
        let tween = self.tweens.entry(key.into()).or_insert(Tween {
            from: target,
            to: target,
            at: Instant::now(),
        });
        let value = |tween: &Tween| {
            let done = (tween.at.elapsed().as_secs_f32() / duration.max(1e-3)).min(1.);
            let eased = 1. - (1. - done).powi(3);
            (tween.from + (tween.to - tween.from) * eased, done)
        };
        if tween.to != target {
            *tween = Tween {
                from: value(tween).0,
                to: target,
                at: Instant::now(),
            };
        }
        let (now, done) = value(tween);
        if duration <= 0. {
            return target;
        }
        self.moving |= done < 1.;
        now
    }

    /// Whether the stage should run: the window is seen and was used lately.
    fn animating(&self, window: &Window) -> bool {
        self.motion > 0.
            && window.is_visible()
            && (window.is_window_active()
                || self.blurred.is_some_and(|at| at.elapsed() < IDLE_AFTER))
    }

    fn start_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ticking || !self.animating(window) {
            return;
        }
        self.ticking = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(STAGE_FRAME).await;
                let going = this.update_in(cx, |this, window, cx| {
                    this.ticking = this.animating(window);
                    if this.ticking {
                        this.clock += STAGE_FRAME.as_secs_f32();
                        cx.notify();
                    }
                    this.ticking
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn handle(&mut self, id: &SharedString, cx: &mut Context<Self>) -> FocusHandle {
        self.focus
            .entry(id.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    fn focus_on(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.focus.get(id) {
            window.focus(&handle.clone(), cx);
        }
    }

    /// A short window scrolls; what the keyboard reaches must be in view. The
    /// content is little more than a window high, so its two ends are enough.
    fn scroll_to_focused(&self, window: &Window) {
        const LOWER: [&str; 4] = ["fillers", "profanity", "autostart", "open-file"];
        let focused = self.focus.iter().find(|(_, h)| h.is_focused(window));
        if let Some((id, _)) = focused {
            let lower = LOWER.iter().any(|name| id.starts_with(name));
            let y = if lower {
                -self.scroll.max_offset().y
            } else {
                px(0.)
            };
            self.scroll.set_offset(point(px(0.), y));
        }
    }

    fn start_capture(&mut self) {
        if self.capturing {
            return;
        }
        if self.state.busy {
            self.refusal = Some("Сначала закончите диктовку");
            return;
        }
        self.capturing = true;
        self.captured = None;
        self.refusal = None;
        self.open = None;
        self.send(Event::CaptureStarted);
    }

    fn end_capture(&mut self, spec: Option<String>, cx: &mut Context<Self>) {
        self.capturing = false;
        self.captured = None;
        self.refusal = None;
        self.send(Event::CaptureEnded(spec));
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.open.take() else {
            return false;
        };
        self.focus_on(menu.id(), window, cx);
        cx.notify();
        true
    }

    /// Up and down within the open menu.
    fn step_menu(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.items.iter().position(|id| {
            self.focus
                .get(id)
                .is_some_and(|handle| handle.is_focused(window))
        });
        let count = self.items.len() as isize;
        if count == 0 {
            return;
        }
        let next = focused.map_or(0, |i| (i as isize + by).rem_euclid(count));
        let id = self.items[next as usize].clone();
        self.focus_on(&id, window, cx);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let held = window.modifiers();
        let commanding = held.control || held.alt || held.platform;
        if self.capturing {
            if key == "tab" && !commanding {
                // Leaves the field, and Tab goes on to do its job.
                self.end_capture(None, cx);
            } else {
                cx.stop_propagation();
                if event.is_held {
                    return;
                }
                if key == "escape" && !commanding && !held.shift {
                    self.end_capture(None, cx);
                    return;
                }
                let press = Press {
                    key,
                    ctrl: held.control,
                    shift: held.shift,
                    alt: held.alt,
                    meta: held.platform,
                };
                match spec_of(&press) {
                    Ok(spec) => {
                        self.captured = Some(spec);
                        self.refusal = None;
                    }
                    Err(refusal) => {
                        self.captured = None;
                        self.refusal = Some(refusal.message());
                    }
                }
                cx.notify();
                return;
            }
        }
        match key {
            "tab" if !commanding => {
                self.close_menu(window, cx);
                if held.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                self.scroll_to_focused(window);
                cx.stop_propagation();
                cx.notify();
            }
            "up" | "down" if self.open.is_some() => {
                self.step_menu(if key == "up" { -1 } else { 1 }, window, cx);
                cx.stop_propagation();
            }
            "escape" => {
                if !self.close_menu(window, cx) {
                    window.remove_window();
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn key_up(&mut self, _: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.capturing {
            return;
        }
        cx.stop_propagation();
        if let Some(spec) = self.captured.take() {
            self.end_capture(Some(spec), cx);
        }
    }

    fn banner(&self, colors: Palette) -> Option<AnyElement> {
        let errors: Vec<&String> = [&self.state.file_error, &self.state.save_error]
            .into_iter()
            .flatten()
            .collect();
        if errors.is_empty() {
            return None;
        }
        Some(
            div()
                .mx(px(SIDE))
                .mb(px(8.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(12.))
                .bg(faded(colors.coral, 0.16))
                .text_color(colors.text)
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(errors.into_iter().map(|e| div().child(e.clone())))
                .into_any_element(),
        )
    }

    fn footer(&mut self, colors: Palette, cx: &mut Context<Self>) -> AnyElement {
        let device = match self.state.config.device {
            DeviceKind::Cpu => "",
            DeviceKind::Cuda => " · на видеокарте",
        };
        let note = if self.state.pending {
            "Изменения начнут действовать после диктовки".to_string()
        } else {
            format!("GigaAM-v4 · работает без интернета{device}")
        };
        let link = self
            .pressable("open-file", colors, cx, |this, _, _| {
                this.send(Event::OpenFile)
            })
            .px(px(6.))
            .py(px(2.))
            .text_color(colors.muted)
            .hover(move |style| style.text_color(colors.accent_text).underline())
            .child("Файл настроек");
        div()
            .px(px(SIDE + 2.))
            .pt(px(10.))
            .pb(px(12.))
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(12.))
            .text_color(colors.muted)
            .child(note)
            .child(link)
            .into_any_element()
    }

    /// The draggable strip that replaces the title bar.
    fn strip(&mut self, colors: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let close = self
            .pressable("close", colors, cx, |_, window, _| window.remove_window())
            .size(px(28.))
            .rounded(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(24.))
            .line_height(px(24.))
            .text_color(colors.muted)
            .hover(move |style| style.bg(colors.raised).text_color(colors.text))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child("×");
        div()
            .h(px(42.))
            .flex_shrink_0()
            .pl(px(SIDE + 4.))
            .pr(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(
                div()
                    .text_color(colors.muted)
                    .font_weight(FontWeight::MEDIUM)
                    .child(TITLE),
            )
            .child(close)
    }

    /// The panel with its shadow and the invisible resize edges around it.
    fn frame(&self, panel: gpui::Div, colors: Palette, window: &mut Window) -> gpui::Div {
        let floating = matches!(
            window.window_decorations(),
            Decorations::Client { tiling } if !tiling.is_tiled()
        );
        let inset = if floating { SHADOW } else { 0. };
        window.set_client_inset(px(inset));
        let size = window.viewport_size();
        if floating {
            // Clicks into the far shadow go to whatever is below.
            let reach = px(SHADOW - EDGE);
            window.set_input_region(Some(&[Bounds {
                origin: point(reach, reach),
                size: Size::new(size.width - reach * 2., size.height - reach * 2.),
            }]));
        } else {
            window.set_input_region(None);
        }
        let shadow = |alpha: f32, blur: f32, down: f32| BoxShadow {
            color: faded(rgb(0x000000), alpha).into(),
            offset: point(px(0.), px(down)),
            blur_radius: px(blur),
            spread_radius: px(0.),
            inset: false,
        };
        let mut frame = div().size_full().p(px(inset)).child(
            panel
                .size_full()
                .overflow_hidden()
                .bg(colors.base)
                .when(floating, |panel| {
                    panel.rounded(px(RADIUS)).shadow(vec![
                        shadow(if colors.dark { 0.55 } else { 0.22 }, 18., 6.),
                        shadow(0.18, 2., 0.),
                    ])
                }),
        );
        if !floating {
            return frame;
        }
        let at = px(SHADOW - EDGE);
        let corner = px(EDGE * 2.);
        let width = px(EDGE);
        type Place = fn(gpui::Div, Pixels, Pixels, Pixels) -> gpui::Div;
        let edges: [(ResizeEdge, CursorStyle, Place); 8] = [
            (ResizeEdge::Top, CursorStyle::ResizeUpDown, |d, at, w, c| {
                d.top(at).left(at + c).right(at + c).h(w)
            }),
            (
                ResizeEdge::Bottom,
                CursorStyle::ResizeUpDown,
                |d, at, w, c| d.bottom(at).left(at + c).right(at + c).h(w),
            ),
            (
                ResizeEdge::Left,
                CursorStyle::ResizeLeftRight,
                |d, at, w, c| d.left(at).top(at + c).bottom(at + c).w(w),
            ),
            (
                ResizeEdge::Right,
                CursorStyle::ResizeLeftRight,
                |d, at, w, c| d.right(at).top(at + c).bottom(at + c).w(w),
            ),
            (
                ResizeEdge::TopLeft,
                CursorStyle::ResizeUpLeftDownRight,
                |d, at, _, c| d.top(at).left(at).size(c),
            ),
            (
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
                |d, at, _, c| d.bottom(at).right(at).size(c),
            ),
            (
                ResizeEdge::TopRight,
                CursorStyle::ResizeUpRightDownLeft,
                |d, at, _, c| d.top(at).right(at).size(c),
            ),
            (
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
                |d, at, _, c| d.bottom(at).left(at).size(c),
            ),
        ];
        for (edge, cursor, place) in edges {
            frame = frame.child(
                place(div().absolute(), at, width, corner)
                    .cursor(cursor)
                    .on_mouse_down(MouseButton::Left, move |_, window, _| {
                        window.start_window_resize(edge)
                    }),
            );
        }
        frame
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::palette(is_dark(window.appearance()));
        self.moving = false;
        self.start_ticker(window, cx);
        if self
            .tried_since
            .is_some_and(|at| at.elapsed() > TRIED_SHOWN)
        {
            self.tried_since = None;
        }
        let width = f32::from(window.viewport_size().width);
        let inset = f32::from(window.client_inset().unwrap_or(px(SHADOW)));
        let inner = (width - inset * 2.).max(MIN_WIDTH);
        let column = (inner - SIDE * 2. - GAP) / 2.;

        let mut rows: Vec<AnyElement> = Vec::new();
        rows.extend(self.banner(colors));
        let warned = !rows.is_empty();
        rows.push(self.stage(warned, inner, colors, window, cx));
        rows.push(self.groups(column, colors, cx));
        rows.push(self.footer(colors, cx));

        // A soft light behind the key: the shadow of a small disc.
        let glow = div()
            .absolute()
            .left(px(SIDE + stage::KEYS_WIDTH / 2. - 30.))
            .top(px(86.))
            .size(px(60.))
            .rounded(px(30.))
            .shadow(vec![BoxShadow {
                color: faded(colors.coral, if colors.dark { 0.55 } else { 0.45 }).into(),
                offset: point(px(0.), px(0.)),
                blur_radius: px(90.),
                spread_radius: px(34.),
                inset: false,
            }]);
        let body = div()
            .id("scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .children(rows.into_iter().map(|row| div().flex_shrink_0().child(row)));
        let panel = div()
            .relative()
            .flex()
            .flex_col()
            .child(glow)
            .child(self.strip(colors, cx))
            .child(body);
        let frame = self
            .frame(panel, colors, window)
            .text_color(colors.text)
            .font_family(FONT)
            .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
            .text_size(px(14.))
            .line_height(px(20.))
            .track_focus(&self.root)
            .capture_key_down(cx.listener(Self::key_down))
            .capture_key_up(cx.listener(Self::key_up))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::drop_slider))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::drop_slider));
        if self.moving {
            window.request_animation_frame();
        }
        frame
    }
}

/// Opens the window; the handle arrives through `done`.
pub fn open(
    state: State,
    sender: Sender,
    cx: &mut App,
    done: impl FnOnce(Option<gpui::WindowHandle<Settings>>) + 'static,
) {
    let height = cx
        .primary_display()
        .map(|d| f32::from(d.bounds().size.height) - 80.)
        .filter(|&h| h > MIN_HEIGHT)
        .map_or(HEIGHT, |screen| screen.min(HEIGHT));
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(TITLE.into()),
            appears_transparent: true,
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(0.), px(0.)),
            size: Size::new(px(WIDTH + SHADOW * 2.), px(height + SHADOW * 2.)),
        })),
        window_min_size: Some(Size::new(
            px(MIN_WIDTH + SHADOW * 2.),
            px(MIN_HEIGHT + SHADOW * 2.),
        )),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(instance::app_id()),
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| {
        window.set_window_title(TITLE);
        cx.new(|cx| Settings::new(state, sender, window, cx))
    });
    cx.spawn(async move |_| match opened.await {
        Ok(window) => done(Some(window)),
        Err(error) => {
            log::error!("cannot open the settings window: {error:#}");
            done(None);
        }
    })
    .detach();
}
