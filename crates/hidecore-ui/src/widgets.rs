//! The small pieces every view is made of.

use gpui::{Div, ElementId, FontWeight, Role, SharedString, Stateful, div, prelude::*, px};

use hidecore_client::show::Mood;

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

/// A button with a word on it.
pub fn button(id: &'static str, label: &'static str, colors: Colors) -> Stateful<Div> {
    pressable(id, label, colors)
        .flex()
        .flex_none()
        .items_center()
        .px_3()
        .h(px(26.))
        .rounded_md()
        .border_color(colors.border)
        .bg(colors.card)
        .text_xs()
        .text_color(colors.text)
        .hover(move |button| button.bg(colors.hover))
        .child(label)
}

/// The colored dot before a state. The word next to it says the same.
pub fn dot(mood: Mood, colors: Colors) -> Div {
    let dot = div().flex_none().size(px(8.)).rounded_full();
    match mood {
        Mood::Good => dot.bg(colors.good),
        Mood::Waiting => dot.bg(colors.waiting),
        Mood::Bad => dot.bg(colors.bad),
        Mood::Quiet => dot.border_1().border_color(colors.muted),
    }
}

/// What went wrong with the last thing asked for, over a list.
pub fn problem_bar(problem: SharedString, colors: Colors) -> Stateful<Div> {
    div()
        .id("problem")
        .role(Role::Alert)
        .aria_label(problem.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_3()
        .mx_6()
        .mb_3()
        .pl_3()
        .pr_1()
        .py_1()
        .rounded_md()
        .bg(colors.bad.opacity(0.14))
        .border_1()
        .border_color(colors.bad.opacity(0.5))
        .text_sm()
        .child(div().min_w_0().child(problem))
}
