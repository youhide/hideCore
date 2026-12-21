//! A one-line text field: typing (input methods included), Backspace, paste,
//! Enter to confirm and Escape to give up.

use std::ops::Range;

use gpui::{
    ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter, FocusHandle,
    Hsla, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Render, Role,
    SharedString, UTF16Selection, Window, canvas, div, prelude::*, px,
};

pub enum TextFieldEvent {
    /// The text changed.
    Edited,
    /// Enter was pressed, or the field lost focus after an edit.
    Confirmed,
    /// Escape was pressed.
    Cancelled,
}

/// Colors for a [`TextField`].
#[derive(Clone, Copy)]
pub struct FieldColors {
    pub text: Hsla,
    pub placeholder: Hsla,
    pub background: Hsla,
    pub border: Hsla,
    pub focus: Hsla,
}

pub struct TextField {
    text: String,
    placeholder: SharedString,
    focus_handle: FocusHandle,
    colors: FieldColors,
    edited: bool,
    /// Text an input method is composing.
    marked: Option<String>,
    _blur: gpui::Subscription,
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl TextField {
    pub fn new(
        text: &str,
        placeholder: impl Into<SharedString>,
        colors: FieldColors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let blur = cx.on_blur(&focus_handle, window, |this: &mut Self, _, cx| {
            if this.edited {
                this.edited = false;
                cx.emit(TextFieldEvent::Confirmed);
            }
        });
        Self {
            text: text.to_owned(),
            placeholder: placeholder.into(),
            focus_handle,
            colors,
            edited: false,
            marked: None,
            _blur: blur,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Empties the field.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.text.is_empty() {
            self.edit(cx, String::clear);
        }
    }

    pub fn set_colors(&mut self, colors: FieldColors) {
        self.colors = colors;
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut String)) {
        change(&mut self.text);
        self.edited = true;
        cx.emit(TextFieldEvent::Edited);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let shortcut = modifiers.platform || modifiers.control;
        match keystroke.key.as_str() {
            "backspace" if shortcut => self.edit(cx, String::clear),
            "backspace" => self.edit(cx, |text| {
                text.pop();
            }),
            "enter" => {
                self.edited = false;
                cx.emit(TextFieldEvent::Confirmed);
            }
            "escape" => {
                self.edited = false;
                cx.emit(TextFieldEvent::Cancelled);
            }
            "v" if shortcut => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let line = text.lines().next().unwrap_or_default().to_owned();
                    self.edit(cx, |text| text.push_str(&line));
                }
            }
            "c" if shortcut => cx.write_to_clipboard(ClipboardItem::new_string(self.text.clone())),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.text.encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.marked.as_deref()?;
        Some(0..marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if !text.is_empty() {
            self.edit(cx, |current| current.push_str(&text));
        } else {
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: gpui::Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.colors;
        let focused = self.focus_handle.is_focused(window);
        let entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let empty = self.text.is_empty() && self.marked.is_none();
        let mut shown = self.text.clone();
        if let Some(marked) = &self.marked {
            shown.push_str(marked);
        }
        div()
            .id("text-field")
            .role(Role::SearchInput)
            .aria_label(self.placeholder.clone())
            .aria_value(self.text.clone())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.focus(window, cx)),
            )
            .relative()
            .flex()
            .items_center()
            .h(px(30.))
            .px_2()
            .rounded_md()
            .border_1()
            .border_color(if focused { colors.focus } else { colors.border })
            .bg(colors.background)
            .text_sm()
            .cursor_text()
            .overflow_hidden()
            .when(!empty, |field| {
                field.child(
                    div()
                        .text_color(colors.text)
                        .whitespace_nowrap()
                        .child(shown),
                )
            })
            .when(focused, |field| {
                field.child(div().w(px(1.5)).h(px(16.)).bg(colors.focus))
            })
            .when(empty, |field| {
                field.child(
                    div()
                        .text_color(colors.placeholder)
                        .whitespace_nowrap()
                        .child(self.placeholder.clone()),
                )
            })
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus_handle,
                            ElementInputHandler::new(bounds, entity),
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}
