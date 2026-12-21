//! The small pieces every view is made of.

use gpui::{Div, ElementId, FontWeight, Role, SharedString, Stateful, div, prelude::*, px};

use crate::icons::{Icon, icon};
use crate::theme::Colors;

/// A heading over a group, in small capitals' place.
pub fn caption(text: &'static str, colors: Colors) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colors.muted)
        .child(text)
}

/// Something to press, with the mouse or, focused with Tab, with Enter or
/// Space. `label` is what a screen reader says.
pub fn pressable(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> Stateful<Div> {
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .role(Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(colors.accent))
}

/// A square button with only an icon.
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: Icon,
    label: impl Into<SharedString>,
    colors: Colors,
) -> Stateful<Div> {
    pressable(id, label, colors)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded_md()
        .hover(move |button| button.bg(colors.hover))
        .child(icon(glyph, px(14.), colors.muted))
}

/// What a list says when it has nothing to show.
pub fn nothing(text: impl Into<SharedString>, colors: Colors) -> Div {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .p_8()
        .text_sm()
        .text_color(colors.muted)
        .child(text.into())
}
