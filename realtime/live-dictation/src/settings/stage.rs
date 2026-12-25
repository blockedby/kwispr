//! The top of the window: the hotkey as a keycap that moves with the real one,
//! the mode, and the overlay typing a sample that obeys the text settings.

use super::{
    controls::{Segment, Slide},
    *,
};
use crate::{
    overlay::{self, Levels},
    sample::{self, Word},
};
use gpui::{TextRun, font, prelude::FluentBuilder as _};

/// The key, the line under the keys and the preview, and the mode.
const KEY_HEIGHT: f32 = 128.;
const NOTE_HEIGHT: f32 = 34.;
const CONTENT_HEIGHT: f32 = KEY_HEIGHT + NOTE_HEIGHT + BUTTON_HEIGHT;
const STAGE_HEIGHT: f32 = CONTENT_HEIGHT + GAP * 2.;
const PREVIEW_TEXT: f32 = 22.;
const PREVIEW_LINE: f32 = 32.;
/// Between words: a space of this size.
const SPACE: f32 = 5.;
/// Seconds: a word appears, the pause before cleaning, cleaning, reading, leaving.
const PER_WORD: f32 = 0.24;
const BEFORE: f32 = 0.5;
const COLLAPSE: f32 = 0.45;
const HOLD: f32 = 2.2;
const LEAVE: f32 = 0.35;

/// How far the sample is at one moment.
struct Moment {
    /// Words said so far.
    said: usize,
    typing: bool,
    /// 0 as said, 1 cleaned.
    cleaned: f32,
    opacity: f32,
}

fn ease(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    1. - (1. - x).powi(3)
}

fn moment(clock: f32, words: usize) -> Moment {
    let typed = words as f32 * PER_WORD;
    let cycle = typed + BEFORE + COLLAPSE + HOLD + LEAVE;
    let t = clock.rem_euclid(cycle);
    Moment {
        said: ((t / PER_WORD) as usize + 1).min(words),
        typing: t < typed,
        cleaned: ease((t - typed - BEFORE) / COLLAPSE),
        opacity: ((cycle - t) / LEAVE).min(t / 0.15).clamp(0., 1.),
    }
}

/// Without motion: everything said, and the dropped words struck out.
const STILL: Moment = Moment {
    said: usize::MAX,
    typing: false,
    cleaned: 0.,
    opacity: 1.,
};

fn width_of(text: &str, window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: font(FONT),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(PREVIEW_TEXT),
        &[run],
        None,
    );
    f32::from(line.width)
}

fn word(word: &Word, index: usize, now: &Moment, still: bool, window: &Window) -> gpui::Div {
    let colors = theme::palette(true);
    // The newest two words are not confirmed yet.
    let dim = now.typing && index + 2 > now.said;
    let base = div().whitespace_nowrap().overflow_hidden().flex_shrink_0();
    match &word.pasted {
        None => {
            let left = 1. - now.cleaned;
            let struck = still || now.cleaned > 0. || !now.typing;
            let width = width_of(&word.said, window) + 1.;
            base.w(px(width * left))
                .mr(px(SPACE * left))
                .opacity(left)
                .text_color(if struck {
                    colors.accent_text
                } else if dim {
                    colors.muted
                } else {
                    colors.text
                })
                .when(struck, |d| d.line_through())
                .child(word.said.clone())
        }
        Some(pasted) => {
            let (from, to) = (width_of(&word.said, window), width_of(pasted, window));
            let shown = if now.cleaned > 0.5 {
                pasted
            } else {
                &word.said
            };
            base.w(px(from + (to - from) * now.cleaned + 1.))
                .mr(px(SPACE))
                .text_color(if dim { colors.muted } else { colors.text })
                .child(shown.clone())
        }
    }
}

/// The parts of a spec as they stand on the caps.
fn parts(spec: &str) -> Vec<String> {
    spec.split('+').map(str::to_string).collect()
}

/// A keycap with depth; `down` is how far it is pressed, `glow` how lit.
fn cap(
    label: String,
    width: f32,
    height: f32,
    size: f32,
    down: f32,
    glow: f32,
    colors: Palette,
) -> gpui::Div {
    const DEPTH: f32 = 11.;
    let (face, side, rim) = if colors.dark {
        (rgb(0x2c313c), rgb(0x040506), rgb(0x4a515f))
    } else {
        (rgb(0xffffff), rgb(0xbdb6a9), rgb(0xffffff))
    };
    let glowing = BoxShadow {
        color: faded(colors.coral, 0.75 * glow).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(34.),
        spread_radius: px(2.),
        inset: false,
    };
    let resting = BoxShadow {
        color: faded(rgb(0x000000), if colors.dark { 0.5 } else { 0.16 }).into(),
        offset: point(px(0.), px(8. - 5. * down)),
        blur_radius: px(16.),
        spread_radius: px(0.),
        inset: false,
    };
    let lit = if glow > 0.01 { colors.coral } else { rim };
    div()
        .relative()
        .w(px(width))
        .h(px(height + DEPTH))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(DEPTH))
                .h(px(height))
                .rounded(px(16.))
                .bg(side)
                .shadow(vec![resting]),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(6. * down))
                .h(px(height))
                .rounded(px(16.))
                .bg(face)
                .border_1()
                .border_color(faded(lit, if glow > 0.01 { glow } else { 1. }))
                .shadow(vec![glowing])
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size))
                .line_height(px(size * 1.3))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.text)
                .child(label),
        )
}

impl Settings {
    fn keys(&mut self, width: f32, colors: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let spec = match (&self.captured, self.capturing) {
            (Some(captured), _) => captured.clone(),
            (None, true) => String::new(),
            (None, false) => self.state.config.hotkey.clone(),
        };
        let blank = self.capturing && self.captured.is_none();
        let down = self.tween("cap", if self.state.key_down { 1. } else { 0. });
        let pulse = if blank && self.motion > 0. {
            0.35 + 0.25 * (self.clock * 4.).sin()
        } else if self.capturing {
            0.5
        } else {
            0.
        };
        let glow = down.max(pulse);
        let parts = parts(&spec);
        let mut caps = div().flex().items_center().justify_center().gap(px(8.));
        if blank {
            caps = caps.child(cap(String::new(), 128., 117., 34., down, glow, colors));
        } else if let [only] = &parts[..] {
            let long = only.chars().count() > 3;
            let size = if long { 22. } else { 36. };
            let cap_width = if long { 160. } else { 128. };
            // With its depth of 11 the cap is as high as the preview beside it.
            caps = caps.child(cap(only.clone(), cap_width, 117., size, down, glow, colors));
        } else {
            let cap_width = ((236. - 8. * parts.len() as f32) / parts.len() as f32).min(72.);
            for part in &parts {
                let size = if part.chars().count() > 4 { 12. } else { 17. };
                caps = caps.child(cap(part.clone(), cap_width, 68., size, down, glow, colors));
            }
        }
        let button = self
            .pressable("hotkey", colors, cx, |this, _, _| this.start_capture())
            .w_full()
            .h(px(KEY_HEIGHT))
            .rounded(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .child(caps);

        let (note, color) = if let Some(refusal) = self.refusal {
            (refusal.to_string(), colors.accent_text)
        } else if self.capturing {
            (
                "Нажми сочетание · Esc — отмена\nНет реакции — оно занято".into(),
                colors.text,
            )
        } else if let Some(error) = &self.state.hotkey_error {
            (error.clone(), colors.accent_text)
        } else {
            ("Нажмите на клавишу, чтобы сменить".into(), colors.muted)
        };
        let mode = self.state.config.mode;
        let segments = [(Mode::Hold, "Держать"), (Mode::Toggle, "По нажатию")]
            .into_iter()
            .map(|(value, label)| Segment {
                label,
                // The pill spans the column.
                width: (width - 6.) / 2.,
                change: Change::Mode(value),
                selected: value == mode,
            })
            .collect();
        let pill = self.pill("mode", segments, colors, cx);
        div()
            .w(px(width))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .child(button)
            .child(
                div()
                    .h(px(NOTE_HEIGHT))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_center()
                    .text_size(px(12.))
                    .line_height(px(15.))
                    .text_color(color)
                    .child(note),
            )
            .child(pill)
    }

    fn preview(&mut self, colors: Palette, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        // On the line of the mode, with its words where those of the cards below begin.
        let quiet = self
            .slider(Slide::Quiet, colors, cx)
            .h(px(BUTTON_HEIGHT))
            .px(px(CARD_PADDING));
        let tried = self
            .tried_since
            .and(self.state.tried.as_ref())
            .map(|(_, text)| text.clone());
        let words = sample::words(&self.state.config);
        let still = self.motion <= 0.;
        let after_release = self
            .state
            .model
            .as_ref()
            .or(self.state.loading.as_ref())
            .and_then(|id| self.state.models.iter().find(|r| &r.id == id))
            .is_some_and(|r| !r.live);
        let now = if still {
            STILL
        } else {
            moment(self.clock, words.len())
        };
        let mut levels: Levels = [0.3; 5];
        if now.typing && tried.is_none() {
            for (i, level) in levels.iter_mut().enumerate() {
                let phase = self.clock * 9. + i as f32 * 1.7;
                *level = 0.35 + 0.65 * (phase.sin() * (phase * 0.37).cos()).abs();
            }
        }
        let text = match tried.clone() {
            Some(tried) => div().child(tried),
            None => div().flex().flex_wrap().opacity(now.opacity).children(
                words
                    .iter()
                    .enumerate()
                    .take(now.said)
                    .map(|(i, w)| word(w, i, &now, still, window)),
            ),
        };
        let panel = if after_release && tried.is_none() {
            // Listening, then recognizing, then the text that is pasted.
            const LISTEN: f32 = 2.4;
            const RECOGNIZE: f32 = 0.9;
            let t = if still {
                0.
            } else {
                self.clock.rem_euclid(LISTEN + RECOGNIZE + HOLD)
            };
            if t < LISTEN + RECOGNIZE {
                let listening = t < LISTEN;
                let mut levels: Levels = [0.15; 5];
                if listening {
                    for (i, level) in levels.iter_mut().enumerate() {
                        let phase = self.clock * 9. + i as f32 * 1.7;
                        *level = 0.35 + 0.65 * (phase.sin() * (phase * 0.37).cos()).abs();
                    }
                }
                let panel = theme::palette(true);
                Some(overlay::compact(
                    levels,
                    if listening { panel.coral } else { panel.muted },
                    if listening {
                        "Слушаю"
                    } else {
                        "Распознаю"
                    },
                ))
            } else {
                None
            }
        } else {
            None
        };
        let caption = if after_release && !tried_is_shown(self) {
            "Эта модель отдаёт текст после отпускания клавиши"
        } else if tried_is_shown(self) {
            "Это распознано только что и никуда не вставлено"
        } else if self.state.config.mode == Mode::Hold {
            "Держите клавишу и говорите — проверьте прямо здесь"
        } else {
            "Нажмите — запись пойдёт, нажмите ещё раз — текст вставится"
        };
        let shadow = vec![BoxShadow {
            color: faded(rgb(0x000000), if colors.dark { 0.45 } else { 0.25 }).into(),
            offset: point(px(0.), px(10.)),
            blur_radius: px(28.),
            spread_radius: px(0.),
            inset: false,
        }];
        let height = px(PREVIEW_LINE * 3. + 32.);
        let panel = match panel {
            // As the overlay: a small panel at the right edge.
            Some(panel) => div()
                .h(height)
                .flex()
                .items_end()
                .justify_end()
                .child(panel.shadow(shadow)),
            None => {
                let text = if after_release && self.tried_since.is_none() {
                    let pasted: Vec<_> = words.iter().filter_map(|w| w.pasted.as_deref()).collect();
                    div().child(pasted.join(" "))
                } else {
                    text
                };
                div().child(
                    overlay::panel(PREVIEW_TEXT, PREVIEW_LINE)
                        .items_center()
                        .min_h(height)
                        .shadow(shadow)
                        .child(overlay::mark(
                            levels,
                            theme::palette(true).coral,
                            theme::palette(true).text,
                            PREVIEW_LINE,
                        ))
                        .child(text.flex_1().min_w_0()),
                )
            }
        };
        // The panel stands as the key does, the caption on the line of the key's note.
        div()
            .flex_1()
            .min_w_0()
            .h(px(CONTENT_HEIGHT))
            .flex()
            .flex_col()
            .child(panel)
            .child(
                div()
                    .h(px(NOTE_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_center()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(colors.muted)
                    .child(caption),
            )
            .child(quiet)
    }

    pub(super) fn stage(
        &mut self,
        warned: bool,
        width: f32,
        column: f32,
        colors: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let keys = self.keys(column, colors, cx);
        let preview = self.preview(colors, window, cx);
        div()
            .relative()
            .w(px(width))
            // A warning above takes its room from the stage.
            .h(px(if warned { CONTENT_HEIGHT } else { STAGE_HEIGHT }))
            .px(px(SIDE))
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(keys)
            .child(preview)
            .into_any_element()
    }
}

fn tried_is_shown(settings: &Settings) -> bool {
    settings.tried_since.is_some() && settings.state.tried.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_types_cleans_and_loops() {
        let start = moment(0.01, 5);
        assert_eq!((start.said, start.typing), (1, true));
        let typed = moment(5. * PER_WORD + 0.1, 5);
        assert_eq!((typed.said, typed.typing, typed.cleaned), (5, false, 0.));
        let done = moment(5. * PER_WORD + BEFORE + COLLAPSE + 0.1, 5);
        assert_eq!(done.cleaned, 1.);
        let again = moment(5. * PER_WORD + BEFORE + COLLAPSE + HOLD + LEAVE + 0.01, 5);
        assert_eq!(again.said, 1);
    }
}
