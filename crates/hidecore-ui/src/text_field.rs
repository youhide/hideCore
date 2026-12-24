//! A one-line text field, with the keys that each system has for one: the caret, the
//! selection, the clipboard, undoing, and input methods. Enter confirms and Escape gives
//! up. The search is one, with a glass. What happens to the text is in [`line`].

mod line;

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, IntoElement, KeyBinding, KeyDownEvent, Keystroke, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, Role, ShapedLine,
    SharedString, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, canvas, div, fill,
    point, prelude::*, px, size,
};

use crate::icons::{Icon, icon};
use crate::scroll_bar;
use crate::shown;
use crate::theme::Colors;
use crate::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use hidecore_client::remote::{Answer, LONGEST};
use line::{By, Line, To};
use zeroize::Zeroizing;

const CONTEXT: &str = "TextField";
const CARET: (Pixels, Pixels) = (px(1.5), px(16.));

/// The keys that the menu shows too. [`key`] has the others.
pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-x", Cut, context),
            KeyBinding::new("cmd-c", Copy, context),
            KeyBinding::new("cmd-v", Paste, context),
            KeyBinding::new("cmd-a", SelectAll, context),
            KeyBinding::new("cmd-z", Undo, context),
            KeyBinding::new("cmd-shift-z", Redo, context),
        ]);
    } else {
        // The menu shows the last one of each.
        cx.bind_keys([
            KeyBinding::new("shift-delete", Cut, context),
            KeyBinding::new("ctrl-x", Cut, context),
            KeyBinding::new("ctrl-insert", Copy, context),
            KeyBinding::new("ctrl-c", Copy, context),
            KeyBinding::new("shift-insert", Paste, context),
            KeyBinding::new("ctrl-v", Paste, context),
            KeyBinding::new("ctrl-a", SelectAll, context),
            KeyBinding::new("ctrl-z", Undo, context),
            KeyBinding::new("ctrl-y", Redo, context),
            KeyBinding::new("ctrl-shift-z", Redo, context),
        ]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Go(To),
    Delete(To),
}

/// What a key does to the text, on a Mac or elsewhere. Shift selects on the way.
fn key(keystroke: &Keystroke, mac: bool) -> Option<Key> {
    let held = keystroke.modifiers;
    let name = keystroke.key.as_str();
    // Control and Alt together type characters on many keyboards.
    let (word, end) = match (held.control, held.alt, held.platform) {
        (false, false, false) => (false, false),
        (false, true, false) if mac => (true, false),
        (false, false, true) if mac => (false, true),
        (true, false, false) if !mac => (true, false),
        (true, false, false) => {
            return Some(match name {
                "a" => Key::Go(To::Start),
                "e" => Key::Go(To::End),
                "b" => Key::Go(To::Left),
                "f" => Key::Go(To::Right),
                "h" => Key::Delete(To::Left),
                "d" => Key::Delete(To::Right),
                "k" => Key::Delete(To::End),
                _ => return None,
            });
        }
        _ => return None,
    };
    let to = |one, a_word, all| match (word, end) {
        (true, _) => a_word,
        (_, true) => all,
        _ => one,
    };
    Some(match name {
        "left" => Key::Go(to(To::Left, To::WordLeft, To::Start)),
        "right" => Key::Go(to(To::Right, To::WordRight, To::End)),
        "backspace" => Key::Delete(to(To::Left, To::WordLeft, To::Start)),
        "delete" => Key::Delete(to(To::Right, To::WordRight, To::End)),
        "up" if mac => Key::Go(To::Start),
        "down" if mac => Key::Go(To::End),
        "home" if !mac => Key::Go(To::Start),
        "end" if !mac => Key::Go(To::End),
        _ => return None,
    })
}

/// GPUI tells of the keyboard's coming and going at the end of a drawing, when a view that
/// says it changed is not drawn again.
fn draw_again(window: &Window, cx: &mut App) {
    window.defer(cx, |window, _| window.refresh());
}

/// What goes into one line: the first one of several, without control characters.
fn one_line(text: &str) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty());
    line.unwrap_or(text)
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect()
}

#[derive(Clone)]
pub enum TextFieldEvent {
    /// The text changed.
    Edited,
    /// Enter was pressed, or the field lost focus after an edit.
    Confirmed,
    /// Escape was pressed.
    Cancelled,
}

pub struct TextField {
    line: Line,
    /// The text that was told of last, or for a secret how often it had changed.
    told: String,
    told_changes: u64,
    /// What a screen reader calls it, and what it shows while empty.
    placeholder: SharedString,
    is_search: bool,
    focus_handle: FocusHandle,
    edited: bool,
    /// How far the text is scrolled.
    offset: Pixels,
    /// The text as it was drawn, and where.
    drawn: Option<(ShapedLine, Point<Pixels>)>,
    #[cfg(test)]
    painted: Range<usize>,
    /// The pointer is pressed, and selects.
    selecting: bool,
    /// The keyboard comes by a press of the pointer, or back with the window: what was
    /// selected stays so. Otherwise all is, to type over it.
    keeps_selection: bool,
    _focus: [gpui::Subscription; 2],
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl TextField {
    pub fn new(
        text: &str,
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let focus = focus_handle.clone();
        let blur = shown::each(window, cx, move |window, cx| {
            cx.on_blur(&focus, window, |this: &mut Self, window, cx| {
                this.keeps_selection = !window.is_window_active();
                this.selecting = false;
                this.line.unmark();
                this.changed(cx);
                draw_again(window, cx);
                if this.edited && !this.line.is_secret() {
                    this.edited = false;
                    cx.emit(TextFieldEvent::Confirmed);
                }
            })
        });
        let focus = focus_handle.clone();
        let came = shown::each(window, cx, move |window, cx| {
            cx.on_focus(&focus, window, |this: &mut Self, window, cx| {
                if !std::mem::take(&mut this.keeps_selection) {
                    this.line.select_all();
                    draw_again(window, cx);
                }
            })
        });
        Self {
            line: Line::new(text),
            told: text.to_owned(),
            told_changes: 0,
            placeholder: placeholder.into(),
            is_search: false,
            focus_handle,
            edited: false,
            offset: px(0.),
            drawn: None,
            #[cfg(test)]
            painted: 0..0,
            selecting: false,
            keeps_selection: false,
            _focus: [blur, came],
        }
    }

    /// Makes it a search: round, with a glass.
    pub fn into_search(self) -> Self {
        Self {
            is_search: true,
            ..self
        }
    }

    /// Makes it one for what nobody may see: it shows dots, gives nothing to the clipboard
    /// or to the system, and is not confirmed by the keyboard's going elsewhere.
    pub fn into_secret(self) -> Self {
        Self {
            line: Line::secret(LONGEST),
            ..self
        }
    }

    /// Takes the secret out of the field.
    pub fn take(&mut self, cx: &mut Context<Self>) -> Answer {
        let secret = std::mem::replace(&mut self.line, Line::secret(LONGEST));
        cx.notify();
        Answer::typed(secret.text())
    }

    pub fn text(&self) -> &str {
        self.line.text()
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.placeholder = placeholder.into();
    }

    /// Puts another text in the field, which is no edit of the user's.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let all = self.line.is_all_selected();
        self.line = Line::new(text);
        if all {
            self.line.select_all();
        }
        self.told = text.to_owned();
        cx.notify();
    }

    /// Empties the field.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.line = Line::new("");
        self.changed(cx);
    }

    /// Whether what is typed goes in it.
    pub fn has_keyboard(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window)
    }

    /// Gives it the keyboard, with all selected.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.line.select_all();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Draws it again, and tells of another text, but not of one still being composed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let is_another = match self.line.is_secret() {
            true => self.line.changes() != self.told_changes,
            false => self.line.text() != self.told,
        };
        if self.line.marked().is_none() && is_another {
            self.told_changes = self.line.changes();
            if !self.line.is_secret() {
                self.told = self.line.text().to_owned();
            }
            self.edited = true;
            cx.emit(TextFieldEvent::Edited);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        match key(keystroke, cfg!(target_os = "macos")) {
            Some(Key::Go(to)) => self.line.go(to, keystroke.modifiers.shift),
            Some(Key::Delete(to)) => self.line.delete(to),
            None => match keystroke.key.as_str() {
                // The next question may be there already, and wants an answer of its own.
                "enter" if self.line.is_secret() && event.is_held => {}
                "enter" => {
                    self.line.unmark();
                    self.changed(cx);
                    self.edited = false;
                    cx.emit(TextFieldEvent::Confirmed);
                }
                "escape" => {
                    self.edited = false;
                    cx.emit(TextFieldEvent::Cancelled);
                }
                _ => return,
            },
        }
        window.invalidate_character_coordinates();
        self.changed(cx);
        cx.stop_propagation();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.line.selected();
        if !selected.is_empty() && !self.line.is_secret() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.line.is_secret() {
            return;
        }
        self.copy(&Copy, window, cx);
        self.line.paste("");
        self.changed(cx);
    }

    fn paste_text(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        let text = Zeroizing::new(text.unwrap_or_default());
        let text = Zeroizing::new(one_line(&text));
        if !text.is_empty() {
            self.line.paste(&text);
            self.changed(cx);
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_all();
        self.changed(cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        self.line.undo();
        self.changed(cx);
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        self.line.redo();
        self.changed(cx);
    }

    /// The place in the text that is under `x`. For the caret, it is the nearest one
    /// between two characters.
    fn place_at(&self, x: Pixels, caret: bool) -> usize {
        let Some((drawn, origin)) = &self.drawn else {
            return 0;
        };
        let x = x - origin.x;
        let place = if caret {
            drawn.closest_index_for_x(x)
        } else {
            drawn.index_for_x(x).unwrap_or(usize::MAX)
        };
        // While it is empty, what is drawn is the placeholder.
        self.line.behind_shown(place)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus_handle.is_focused(window) {
            self.keeps_selection = true;
            self.focus_handle.focus(window, cx);
        }
        let by = match event.click_count {
            0 | 1 => By::Character,
            2 => By::Word,
            _ => By::All,
        };
        let at = self.place_at(event.position.x, by == By::Character);
        if event.modifiers.shift && by == By::Character {
            self.line.press_on(at);
        } else {
            self.line.press(at, by);
        }
        self.selecting = true;
        window.invalidate_character_coordinates();
        self.changed(cx);
    }

    fn on_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        let by_character = self.line.pressed_by() == By::Character;
        let at = self.place_at(event.position.x, by_character);
        self.line.drag(at);
        self.changed(cx);
    }

    /// Lays out what shows, scrolled to where the caret is in sight.
    fn lay_out(&mut self, bounds: Bounds<Pixels>, window: &Window, colors: Colors) {
        let text = self.line.shown();
        let style = window.text_style();
        let run = |len, underlined: bool, color| TextRun {
            len,
            font: style.font(),
            color,
            background_color: None,
            underline: underlined.then(|| UnderlineStyle {
                thickness: px(1.),
                ..UnderlineStyle::default()
            }),
            strikethrough: None,
        };
        let (shown, runs) = if text.is_empty() {
            let shown = self.placeholder.clone();
            let run = run(shown.len(), false, colors.muted);
            (shown, vec![run])
        } else {
            let marked = self.line.marked().unwrap_or(0..0);
            let marked = self.line.to_shown(marked.start)..self.line.to_shown(marked.end);
            let runs = [
                run(marked.start, false, colors.text),
                run(marked.len(), true, colors.text),
                run(text.len() - marked.end, false, colors.text),
            ];
            let runs = runs.into_iter().filter(|run| run.len > 0).collect();
            (SharedString::from(text.to_string()), runs)
        };
        let size = style.font_size.to_pixels(window.rem_size());
        let drawn = window.text_system().shape_line(shown, size, &runs, None);
        self.offset = if text.is_empty() || !self.focus_handle.is_focused(window) {
            px(0.)
        } else {
            let caret = drawn.x_for_index(self.line.to_shown(self.line.caret()));
            let (view, whole) = (bounds.size.width, drawn.width() + CARET.0);
            let offset = self.offset.max(caret + CARET.0 - view).min(caret);
            offset.min(whole - view).max(px(0.))
        };
        let origin = point(bounds.left() - self.offset, bounds.top());
        self.drawn = Some((drawn, origin));
        #[cfg(test)]
        {
            self.painted = self.line.selection();
        }
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        colors: Colors,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Result<()> {
        let Some((drawn, origin)) = &self.drawn else {
            return Ok(());
        };
        let height = bounds.size.height;
        let top = bounds.top() + (height - CARET.1) / 2.;
        let part = |left, width| Bounds::new(point(origin.x + left, top), size(width, CARET.1));
        let focused = self.focus_handle.is_focused(window);
        let selection = self.line.selection();
        let selection = self.line.to_shown(selection.start)..self.line.to_shown(selection.end);
        if focused && !selection.is_empty() {
            let left = drawn.x_for_index(selection.start);
            let width = drawn.x_for_index(selection.end) - left;
            window.paint_quad(fill(part(left, width), colors.accent.opacity(0.35)));
        }
        drawn.paint(*origin, height, TextAlign::Left, None, window, cx)?;
        if focused && selection.is_empty() {
            let left = match self.line.to_shown(self.line.caret()) {
                0 => px(0.),
                caret => drawn.x_for_index(caret),
            };
            window.paint_quad(fill(part(left, CARET.0), colors.accent));
        }
        Ok(())
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        // What the system reads it for, such as a dictionary, is no use of a secret.
        if self.line.is_secret() {
            return None;
        }
        let range = self.line.range_from_utf16(range);
        *adjusted = Some(self.line.range_to_utf16(range.clone()));
        Some(self.line.text()[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.line.range_to_utf16(self.line.selection()),
            reversed: self.line.is_reversed(),
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.line.select(self.line.range_from_utf16(range));
        self.changed(cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.line.to_utf16(self.line.text().len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.line.marked()?;
        Some(self.line.range_to_utf16(marked))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.line.unmark();
        self.changed(cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = Zeroizing::new(one_line(text));
        // A key that types nothing deletes nothing.
        if typed.is_empty() && !text.is_empty() {
            return;
        }
        let range = range.map(|range| self.line.range_from_utf16(range));
        self.line.insert(range, &typed);
        window.invalidate_character_coordinates();
        self.changed(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = Zeroizing::new(one_line(text));
        let range = range.map(|range| self.line.range_from_utf16(range));
        let selection = selection.map(|selection| line::range_from_utf16(&text, selection));
        self.line.compose(range, &text, selection);
        window.invalidate_character_coordinates();
        self.changed(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.line.range_from_utf16(range);
        let (drawn, origin) = self.drawn.as_ref()?;
        let x = |at| match at {
            0 => origin.x,
            at => origin.x + drawn.x_for_index(at),
        };
        Some(Bounds::from_corners(
            point(x(self.line.to_shown(range.start)), bounds.top()),
            point(x(self.line.to_shown(range.end)), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.line.to_utf16(self.place_at(at.x, false)))
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let focused = self.focus_handle.is_focused(window);
        let entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let laid_out = entity.clone();
        scroll_bar::shown_with_keyboard(div().id("text-field"))
            .role(match (self.is_search, self.line.is_secret()) {
                (true, _) => Role::SearchInput,
                (_, true) => Role::PasswordInput,
                _ => Role::TextInput,
            })
            .aria_label(self.placeholder.clone())
            .aria_value(self.line.shown().into_owned())
            .track_focus(&self.focus_handle)
            .key_context(CONTEXT)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste_text))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_3()
            .when(self.is_search, |field| field.rounded_full())
            .when(!self.is_search, |field| field.rounded_md())
            .border_1()
            .border_color(if focused {
                colors.accent
            } else {
                colors.border
            })
            .bg(colors.card)
            .text_sm()
            .cursor_text()
            .overflow_hidden()
            .when(self.is_search, |field| {
                field.child(icon(Icon::Search, px(13.), colors.muted))
            })
            .child(
                canvas(
                    move |bounds, window, cx| {
                        laid_out.update(cx, |this, _| this.lay_out(bounds, window, colors));
                    },
                    move |bounds, (), window, cx| {
                        let input = ElementInputHandler::new(bounds, entity.clone());
                        window.handle_input(&focus_handle, input, cx);
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            entity.update(cx, |this, cx| {
                                if let Err(error) = this.paint(bounds, colors, window, cx) {
                                    log::error!("could not draw the text of a field: {error:#}");
                                }
                            });
                        });
                        if !entity.read(cx).selecting {
                            return;
                        }
                        // Also outside the field, until the button is up.
                        let dragged = entity.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase.bubble() {
                                dragged.update(cx, |this, cx| this.on_drag(event, cx));
                            }
                        });
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase.bubble() {
                                entity.update(cx, |this, _| this.selecting = false);
                            }
                        });
                    },
                )
                .flex_1()
                .min_w_0()
                .h_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;

    /// A field, and another thing that can have the keyboard.
    struct Form {
        field: Entity<TextField>,
        other: FocusHandle,
        /// Keys that the field had no use for. Letters pass here before they are typed.
        passed: Vec<String>,
        told: Vec<String>,
        _events: gpui::Subscription,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                    let key = &event.keystroke.key;
                    if key.len() > 1 {
                        this.passed.push(key.clone());
                    }
                }))
                .child(div().w(px(200.)).child(self.field.clone()))
                .child(div().size_4().track_focus(&self.other))
        }
    }

    fn form<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Form>, Entity<TextField>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            cx.set_global(Colors::of(gpui::WindowAppearance::Dark));
            bind_keys(cx);
        });
        let (form, cx) = cx.add_window_view(|window, cx| {
            let field = cx.new(|cx| TextField::new(text, "Name", window, cx));
            let events = cx.subscribe(&field, |this: &mut Form, field, event, cx| {
                let text = field.read(cx).text();
                this.told.push(match event {
                    TextFieldEvent::Edited => text.to_owned(),
                    TextFieldEvent::Confirmed => format!("confirmed {text}"),
                    TextFieldEvent::Cancelled => "cancelled".to_owned(),
                });
            });
            Form {
                field,
                other: cx.focus_handle(),
                passed: Vec::new(),
                told: Vec::new(),
                _events: events,
            }
        });
        let field = form.read_with(cx, |form, _| form.field.clone());
        field.update_in(cx, |field, window, cx| {
            window.activate_window();
            field.focus(window, cx);
        });
        cx.run_until_parked();
        (form, field, cx)
    }

    #[track_caller]
    fn has(field: &Entity<TextField>, cx: &VisualTestContext, text: &str, selected: &str) {
        field.read_with(cx, |field, _| {
            assert_eq!((field.text(), field.line.selected()), (text, selected));
        });
    }

    /// Command on a Mac, Control elsewhere.
    fn command(keys: &str) -> String {
        let held = if cfg!(target_os = "macos") {
            "cmd-"
        } else {
            "ctrl-"
        };
        keys.replace("command-", held)
    }

    #[gpui::test]
    fn a_secret_leaves_the_field_only_as_the_answer(cx: &mut TestAppContext) {
        let (form, _, cx) = form("", cx);
        let field = form.update_in(cx, |form, window, cx| {
            let field = cx.new(|cx| TextField::new("", "Answer", window, cx).into_secret());
            form._events = cx.subscribe(&field, |this: &mut Form, _, event, _| {
                this.told.push(match event {
                    TextFieldEvent::Edited => "edited".to_owned(),
                    TextFieldEvent::Confirmed => "confirmed".to_owned(),
                    TextFieldEvent::Cancelled => "cancelled".to_owned(),
                });
            });
            form.field = field.clone();
            cx.notify();
            field
        });
        field.update_in(cx, |field, window, cx| field.focus(window, cx));
        cx.run_until_parked();
        cx.write_to_clipboard(ClipboardItem::new_string("before".to_owned()));
        cx.simulate_input("tr0ub4dor");
        let copy = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(&format!("{copy}-a {copy}-c {copy}-x"));
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(clipboard.as_deref(), Some("before"));
        field.update_in(cx, |field, window, cx| {
            assert_eq!(field.text(), "tr0ub4dor");
            assert_eq!(field.told, "");
            let drawn = &field.drawn.as_ref().unwrap().0;
            assert_eq!(drawn.text.as_ref(), "•".repeat(9));
            assert_eq!(field.text_for_range(0..9, &mut None, window, cx), None);
        });
        // Going elsewhere is no answer.
        let other = form.read_with(cx, |form, _| form.other.clone());
        cx.update(|window, cx| other.focus(window, cx));
        cx.run_until_parked();
        let told = |cx: &mut VisualTestContext| form.read_with(cx, |form, _| form.told.clone());
        assert!(told(cx).iter().all(|told| told == "edited"));
        field.update_in(cx, |field, window, cx| field.focus(window, cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(told(cx).last().unwrap(), "confirmed");
        field.update(cx, |field, cx| {
            field.take(cx);
            assert_eq!(field.text(), "");
        });
    }

    #[gpui::test]
    fn typing_selecting_and_the_clipboard(cx: &mut TestAppContext) {
        let (form, field, cx) = form("ubuntu", cx);
        // It comes with all selected, to type over it.
        has(&field, cx, "ubuntu", "ubuntu");
        cx.simulate_input("web");
        has(&field, cx, "web", "");
        cx.simulate_keystrokes("left shift-left");
        has(&field, cx, "web", "e");
        cx.simulate_keystrokes(&command("command-c right command-v"));
        has(&field, cx, "weeb", "");
        cx.simulate_keystrokes(&command("command-a command-x"));
        has(&field, cx, "", "");
        cx.simulate_keystrokes(&command("command-v command-v"));
        has(&field, cx, "weebweeb", "");
        cx.simulate_keystrokes(&command("command-z"));
        has(&field, cx, "weeb", "");
        cx.simulate_keystrokes(&command("command-shift-z backspace delete"));
        has(&field, cx, "weebwee", "");
        // With nothing selected, copying leaves the clipboard alone.
        cx.simulate_keystrokes(&command("command-c"));
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("weeb"));
        // Of several lines, the first with something in it.
        cx.write_to_clipboard(ClipboardItem::new_string("\n\ta b\r\nc".into()));
        cx.simulate_keystrokes(&command("command-a command-v"));
        has(&field, cx, " a b", "");
        form.update(cx, |form, _| assert!(form.passed.is_empty()));
    }

    #[gpui::test]
    fn what_it_tells_and_what_it_leaves_to_others(cx: &mut TestAppContext) {
        let (form, field, cx) = form("a", cx);
        cx.simulate_input("bc");
        cx.simulate_keystrokes("left home end pageup enter escape");
        form.update(cx, |form, _| {
            let told = std::mem::take(&mut form.told);
            assert_eq!(told, ["b", "bc", "confirmed bc", "cancelled"]);
            let passed = std::mem::take(&mut form.passed);
            if cfg!(target_os = "macos") {
                assert_eq!(passed, ["home", "end", "pageup"]);
            } else {
                assert_eq!(passed, ["pageup"]);
            }
        });
        // Leaving it confirms too, but only after an edit.
        let other = form.read_with(cx, |form, _| form.other.clone());
        cx.update(|window, cx| other.focus(window, cx));
        cx.run_until_parked();
        form.update(cx, |form, _| assert!(form.told.is_empty()));
        cx.simulate_keystrokes("left home x");
        has(&field, cx, "bc", "");
        form.update(cx, |form, _| {
            assert_eq!(std::mem::take(&mut form.passed), ["left", "home"]);
        });
        field.update_in(cx, |field, window, cx| field.focus(window, cx));
        cx.simulate_input("d");
        cx.update(|window, cx| other.focus(window, cx));
        cx.run_until_parked();
        form.update(cx, |form, _| assert_eq!(form.told, ["d", "confirmed d"]));
    }

    #[gpui::test]
    fn all_is_selected_where_tab_comes_to_it(cx: &mut TestAppContext) {
        let (form, field, cx) = form("one two", cx);
        cx.simulate_keystrokes("right");
        for handle in [
            form.read_with(cx, |form, _| form.other.clone()),
            field.read_with(cx, |field, _| field.focus_handle.clone()),
        ] {
            cx.update(|window, cx| handle.focus(window, cx));
            cx.run_until_parked();
        }
        // It shows, too.
        field.read_with(cx, |field, _| assert_eq!(field.painted, 0..7));
    }

    #[gpui::test]
    fn the_window_may_go_and_come_back(cx: &mut TestAppContext) {
        let (_, field, cx) = form("one two", cx);
        cx.simulate_keystrokes("right shift-left");
        has(&field, cx, "one two", "o");
        cx.deactivate_window();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        has(&field, cx, "one two", "o");
    }

    #[gpui::test]
    fn the_pointer_selects(cx: &mut TestAppContext) {
        let (form, field, cx) = form("one two three", cx);
        let at = |cx: &mut VisualTestContext, place| {
            field.read_with(cx, |field, _| {
                let (drawn, origin) = field.drawn.as_ref().unwrap();
                point(origin.x + drawn.x_for_index(place), px(15.))
            })
        };
        let none = Modifiers::default();
        let other = form.read_with(cx, |form, _| form.other.clone());
        cx.update(|window, cx| other.focus(window, cx));
        // A press puts the caret there, also when it brings the keyboard.
        let place = at(cx, 5);
        cx.simulate_click(place, none);
        has(&field, cx, "one two three", "");
        field.read_with(cx, |field, _| assert_eq!(field.line.caret(), 5));
        let place = at(cx, 7);
        cx.simulate_click(place, Modifiers::shift());
        has(&field, cx, "one two three", "wo");

        let place = at(cx, 4);
        cx.simulate_mouse_down(place, MouseButton::Left, none);
        // Far outside of the field, too.
        cx.simulate_mouse_move(point(px(900.), px(300.)), MouseButton::Left, none);
        has(&field, cx, "one two three", "two three");
        cx.simulate_mouse_up(point(px(900.), px(300.)), MouseButton::Left, none);
        cx.simulate_mouse_move(place, None, none);
        has(&field, cx, "one two three", "two three");

        let place = at(cx, 5);
        for (click_count, selected) in [(1, ""), (2, "two"), (3, "one two three")] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: place,
                modifiers: none,
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(place, MouseButton::Left, none);
            has(&field, cx, "one two three", selected);
        }
    }

    #[gpui::test]
    fn a_long_text_scrolls_with_the_caret(cx: &mut TestAppContext) {
        let (form, field, cx) = form("", cx);
        let caret = |cx: &mut VisualTestContext| {
            field.read_with(cx, |field, _| {
                let (drawn, _) = field.drawn.as_ref().unwrap();
                let caret = drawn.x_for_index(field.line.caret()) - field.offset;
                (f32::from(field.offset), f32::from(caret))
            })
        };
        cx.simulate_input(&"many words ".repeat(20));
        let (offset, x) = caret(cx);
        assert!(offset > 100. && x > 100. && x < 200., "{offset} {x}");
        // Within what shows, only the caret moves.
        cx.simulate_keystrokes("left left");
        assert_eq!(caret(cx).0, offset);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-left"
        } else {
            "home"
        });
        assert_eq!(caret(cx), (0., 0.));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-right"
        } else {
            "end"
        });
        assert_eq!(caret(cx).0, offset);
        // Without the keyboard it shows its start.
        let other = form.read_with(cx, |form, _| form.other.clone());
        cx.update(|window, cx| other.focus(window, cx));
        cx.run_until_parked();
        assert_eq!(caret(cx).0, 0.);
    }

    #[gpui::test]
    fn input_methods(cx: &mut TestAppContext) {
        let (form, field, cx) = form("", cx);
        cx.simulate_input("ol");
        field.update_in(cx, |field, window, cx| {
            // A dead key, and the letter for it.
            field.replace_and_mark_text_in_range(None, "´", None, window, cx);
            assert_eq!(field.text(), "ol´");
            assert_eq!(field.marked_text_range(window, cx), Some(2..3));
            field.replace_text_in_range(None, "á", window, cx);
            assert_eq!(field.marked_text_range(window, cx), None);
        });
        field.update_in(cx, |field, window, cx| {
            // A held key's accents replace the letter before.
            field.replace_text_in_range(Some(0..1), "õ", window, cx);
            let whole = field.text_for_range(0..9, &mut None, window, cx);
            assert_eq!(whole.as_deref(), Some("õlá"));
            let selection = field.selected_text_range(false, window, cx).unwrap();
            assert_eq!(selection.range, 1..1);
        });
        field.update_in(cx, |field, window, cx| {
            field.replace_and_mark_text_in_range(None, "に", Some(1..1), window, cx);
        });
        cx.run_until_parked();
        // Its list of words comes up below what is composed.
        field.update_in(cx, |field, window, cx| {
            let (_, origin) = field.drawn.clone().unwrap();
            let within = Bounds::new(point(px(13.), px(1.)), size(px(170.), px(28.)));
            let marked = field.bounds_for_range(1..2, within, window, cx).unwrap();
            assert!(marked.left() > origin.x && marked.size.width > px(0.));
        });
        // Nobody hears of what is not finished.
        form.update(cx, |form, _| {
            assert_eq!(form.told, ["o", "ol", "olá", "õlá"])
        });
        cx.simulate_keystrokes("enter");
        form.update(cx, |form, _| {
            assert_eq!(form.told[4..], ["õにlá", "confirmed õにlá"]);
        });
    }

    #[test]
    fn each_system_has_its_keys() {
        let act = |keys: &'static str, mac| key(&Keystroke::parse(keys).unwrap(), mac);
        let (go, delete) = (|to| Some(Key::Go(to)), |to| Some(Key::Delete(to)));
        for (keys, on_a_mac, elsewhere) in [
            ("left", go(To::Left), go(To::Left)),
            ("shift-right", go(To::Right), go(To::Right)),
            ("alt-left", go(To::WordLeft), None),
            ("ctrl-right", None, go(To::WordRight)),
            ("cmd-shift-right", go(To::End), None),
            ("home", None, go(To::Start)),
            ("ctrl-shift-end", None, go(To::End)),
            ("up", go(To::Start), None),
            ("alt-backspace", delete(To::WordLeft), None),
            ("ctrl-backspace", None, delete(To::WordLeft)),
            ("ctrl-delete", None, delete(To::WordRight)),
            ("cmd-backspace", delete(To::Start), None),
            ("ctrl-e", go(To::End), None),
            ("ctrl-k", delete(To::End), None),
            // These type characters, or are the window's.
            ("ctrl-alt-e", None, None),
            ("alt-e", None, None),
            ("a", None, None),
            ("pagedown", None, None),
        ] {
            assert_eq!(act(keys, true), on_a_mac, "{keys} on a Mac");
            assert_eq!(act(keys, false), elsewhere, "{keys} elsewhere");
        }
    }
}
