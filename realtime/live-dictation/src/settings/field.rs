//! A one-line text field. GPUI has none of its own: this draws the text, the caret and the
//! selection and takes typed and composed text from the platform's input handler.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    InspectorElementId, InteractiveElement as _, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, Render, ShapedLine,
    SharedString, Style, Styled as _, TextRun, UTF16Selection, UnderlineStyle, Window, div, fill,
    point, px, relative, size,
};

use super::is_dark;
use crate::theme::{self, faded};

const DOT: char = '•';
/// Longer than any phrase worth checking, short enough to lay out at once.
const LIMIT: usize = 500;

pub(super) struct Field {
    focus: FocusHandle,
    content: String,
    placeholder: SharedString,
    selected: Range<usize>,
    /// The caret is at the start of the selection.
    reversed: bool,
    /// Text the input method is still composing.
    marked: Option<Range<usize>>,
    line: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    /// How far a long text is pushed to the left to keep the caret in sight.
    scroll: Pixels,
    selecting: bool,
    /// Takes digits only, this many at most.
    digits: Option<usize>,
    limit: usize,
    /// Drawn as dots, and not copied out.
    pub(super) hidden: bool,
}

impl Field {
    pub(super) fn new(placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            content: String::new(),
            placeholder: placeholder.into(),
            selected: 0..0,
            reversed: false,
            marked: None,
            line: None,
            bounds: None,
            scroll: px(0.),
            selecting: false,
            digits: None,
            limit: LIMIT,
            hidden: false,
        }
    }

    pub(super) fn digits(mut self, limit: usize) -> Self {
        self.digits = Some(limit);
        self
    }

    pub(super) fn long(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub(super) fn secret(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// Where byte `at` of the content is in the text that is drawn.
    fn drawn(&self, at: usize) -> usize {
        if self.hidden {
            self.content[..at].chars().count() * DOT.len_utf8()
        } else {
            at
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.content
    }

    pub(super) fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.content = text.to_owned();
        self.selected = text.len()..text.len();
        self.reversed = false;
        self.marked = None;
        self.scroll = px(0.);
        cx.notify();
    }

    /// Puts `text` where the selection is, on one line.
    pub(super) fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, text, window, cx);
    }

    fn caret(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn move_to(&mut self, to: usize, extend: bool, window: &Window, cx: &mut Context<Self>) {
        if extend {
            let anchor = if self.reversed {
                self.selected.end
            } else {
                self.selected.start
            };
            self.reversed = to < anchor;
            self.selected = anchor.min(to)..anchor.max(to);
        } else {
            self.selected = to..to;
            self.reversed = false;
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    /// One character before or after `from`, or one word.
    fn step(&self, from: usize, back: bool, word: bool) -> usize {
        // A combining mark stays with its letter.
        let combining = |c: char| ('\u{300}'..='\u{36f}').contains(&c);
        let mut chars: Box<dyn Iterator<Item = char>> = if back {
            Box::new(self.content[..from].chars().rev())
        } else {
            Box::new(self.content[from..].chars())
        };
        let mut moved = 0;
        if word {
            let mut inside = false;
            for c in chars.by_ref() {
                let letter = c.is_alphanumeric() || combining(c);
                if inside && !letter {
                    break;
                }
                inside |= letter;
                moved += c.len_utf8();
            }
        } else if back {
            for c in chars {
                moved += c.len_utf8();
                if !combining(c) {
                    break;
                }
            }
        } else {
            for (i, c) in chars.enumerate() {
                if i > 0 && !combining(c) {
                    break;
                }
                moved += c.len_utf8();
            }
        }
        if back { from - moved } else { from + moved }
    }

    fn erase(&mut self, back: bool, word: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            let caret = self.caret();
            let to = self.step(caret, back, word);
            self.selected = caret.min(to)..caret.max(to);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if !self.selected.is_empty() && !self.hidden {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected.clone()].to_owned(),
            ));
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let held = key.modifiers;
        if held.alt || held.platform {
            return;
        }
        let (control, shift) = (held.control, held.shift);
        // A selection collapses to its near end on a plain arrow.
        let near = (!shift && !control && !self.selected.is_empty()).then(|| self.selected.clone());
        match key.key.as_str() {
            "left" => {
                let to = near.map_or_else(|| self.step(self.caret(), true, control), |s| s.start);
                self.move_to(to, shift, window, cx);
            }
            "right" => {
                let to = near.map_or_else(|| self.step(self.caret(), false, control), |s| s.end);
                self.move_to(to, shift, window, cx);
            }
            "home" => self.move_to(0, shift, window, cx),
            "end" => self.move_to(self.content.len(), shift, window, cx),
            "backspace" => self.erase(true, control, window, cx),
            "delete" if shift => {
                self.copy(cx);
                if !self.selected.is_empty() {
                    self.replace_text_in_range(None, "", window, cx);
                }
            }
            "delete" => self.erase(false, control, window, cx),
            "a" if control => {
                self.move_to(0, false, window, cx);
                self.move_to(self.content.len(), true, window, cx);
            }
            "c" if control => self.copy(cx),
            "insert" if control => self.copy(cx),
            "x" if control => {
                self.copy(cx);
                if !self.selected.is_empty() {
                    self.replace_text_in_range(None, "", window, cx);
                }
            }
            "v" if control => self.paste(window, cx),
            "insert" if shift => self.paste(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.insert(text.trim_end_matches(['\r', '\n']), window, cx);
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(line)) = (self.bounds, self.line.as_ref()) else {
            return 0;
        };
        if self.content.is_empty() {
            return 0;
        }
        let at = line.closest_index_for_x(position.x - bounds.left() + self.scroll);
        if !self.hidden {
            return at.min(self.content.len());
        }
        self.content
            .char_indices()
            .nth(at / DOT.len_utf8())
            .map_or(self.content.len(), |(i, _)| i)
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut seen = 0;
        for (at, c) in self.content.char_indices() {
            if seen >= offset {
                return at;
            }
            seen += c.len_utf16();
        }
        self.content.len()
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content[..offset].encode_utf16().count()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    /// Replaces the given, composed or selected range and returns where the new text is.
    fn splice(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range
            .map(|r| self.range_from_utf16(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selected.clone());
        let room = self.limit.saturating_sub(
            self.content.chars().count() - self.content[range.clone()].chars().count(),
        );
        let text: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(room)
            .collect();
        self.content.replace_range(range.clone(), &text);
        range.start..range.start + text.len()
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.hidden {
            return None;
        }
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = self.range_from_utf16(&range);
        self.reversed = false;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = match self.digits {
            Some(limit) => {
                let replaced = range
                    .as_ref()
                    .map(|r| self.range_from_utf16(r))
                    .or(self.marked.clone())
                    .unwrap_or_else(|| self.selected.clone());
                let room = limit.saturating_sub(self.content.len() - replaced.len());
                let kept: String = (text.chars())
                    .filter(char::is_ascii_digit)
                    .take(room)
                    .collect();
                // A letter typed over a selection leaves it alone.
                if kept.is_empty() && !text.is_empty() {
                    return;
                }
                kept
            }
            None => text.to_owned(),
        };
        let put = self.splice(range, &text);
        self.selected = put.end..put.end;
        self.reversed = false;
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let put = self.splice(range, text);
        self.marked = (!put.is_empty()).then(|| put.clone());
        let start = self.offset_to_utf16(put.start);
        let end = self.offset_to_utf16(put.end);
        self.selected = selected.map_or(put.end..put.end, |s| {
            self.range_from_utf16(&((start + s.start).min(end)..(start + s.end).min(end)))
        });
        self.reversed = false;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.line.as_ref()?;
        let range = self.range_from_utf16(&range);
        let x = |at: usize| bounds.left() + line.x_for_index(self.drawn(at)) - self.scroll;
        Some(Bounds::from_corners(
            point(x(range.start), bounds.top()),
            point(x(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.index_at(position)))
    }
}

impl Focusable for Field {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The line of text itself.
struct Line(Entity<Field>);

struct Painted {
    line: ShapedLine,
    selection: Option<Bounds<Pixels>>,
    caret: Bounds<Pixels>,
    scroll: Pixels,
}

impl Element for Line {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Painted {
        let colors = theme::palette(is_dark(window.appearance()));
        let field = self.0.read(cx);
        let style = window.text_style();
        let (text, color): (SharedString, _) = if field.content.is_empty() {
            (field.placeholder.clone(), faded(colors.muted, 0.75).into())
        } else if field.hidden {
            let dots: String = field.content.chars().map(|_| DOT).collect();
            (dots.into(), style.color)
        } else {
            (field.content.clone().into(), style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs: Vec<TextRun> = match field.marked.as_ref().filter(|_| !field.hidden) {
            Some(marked) => [
                (marked.start, false),
                (marked.len(), true),
                (text.len() - marked.end, false),
            ]
            .into_iter()
            .filter(|(len, _)| *len > 0)
            .map(|(len, marked)| TextRun {
                len,
                underline: marked.then(|| UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.),
                    wavy: false,
                }),
                ..run.clone()
            })
            .collect(),
            None => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);
        let x = |at: usize| {
            if field.content.is_empty() {
                px(0.)
            } else {
                line.x_for_index(field.drawn(at))
            }
        };
        let room = bounds.size.width - px(2.);
        let caret = x(field.caret());
        let end = x(field.content.len());
        let scroll = field
            .scroll
            .min(caret)
            .max(caret - room)
            .min((end - room).max(px(0.)))
            .max(px(0.));
        let at = |x: Pixels| bounds.left() + x - scroll;
        let selection = (!field.selected.is_empty()).then(|| {
            Bounds::from_corners(
                point(at(x(field.selected.start)), bounds.top()),
                point(at(x(field.selected.end)), bounds.bottom()),
            )
        });
        Painted {
            line,
            selection,
            caret: Bounds::new(
                point(at(caret), bounds.top()),
                size(px(2.), bounds.size.height),
            ),
            scroll,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let colors = theme::palette(is_dark(window.appearance()));
        let focus = self.0.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        let line = painted.line.clone();
        let focused = focus.is_focused(window);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused && let Some(selection) = painted.selection {
                window.paint_quad(fill(selection, faded(colors.coral, 0.35)));
            }
            let origin = point(bounds.left() - painted.scroll, bounds.top());
            let height = window.line_height();
            if let Err(error) = line.paint(origin, height, gpui::TextAlign::Left, None, window, cx)
            {
                log::warn!("cannot draw the text field: {error}");
            }
            if focused {
                window.paint_quad(fill(painted.caret, colors.accent_text));
            }
        });
        let scroll = painted.scroll;
        self.0.update(cx, |field, _| {
            field.line = Some(line);
            field.bounds = Some(bounds);
            field.scroll = scroll;
        });
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::palette(is_dark(window.appearance()));
        let focused = self.focus.is_focused(window);
        div()
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .h(px(38.))
            .w_full()
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(10.))
            .bg(colors.raised)
            .border(px(2.))
            .border_color(if focused {
                colors.accent_text
            } else {
                colors.raised
            })
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus.clone(), cx);
                    this.selecting = true;
                    let at = this.index_at(event.position);
                    this.move_to(at, event.modifiers.shift, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if this.selecting && event.pressed_button == Some(MouseButton::Left) {
                    let at = this.index_at(event.position);
                    this.move_to(at, true, window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .child(div().flex_1().min_w_0().child(Line(cx.entity())))
    }
}
