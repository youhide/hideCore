//! The small pieces every view is made of.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Role, SharedString, Stateful, Window,
    accesskit, div, prelude::*, px,
};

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
pub fn button(id: impl Into<ElementId>, label: &'static str, colors: Colors) -> Stateful<Div> {
    worded(id, label, colors)
        .px_3()
        .h(px(26.))
        .border_color(colors.border)
        .bg(colors.card)
        .text_xs()
        .text_color(colors.text)
        .hover(move |button| button.bg(colors.hover))
}

/// The button that goes on, of which a view has one at most.
pub fn main_button(id: &'static str, label: &'static str, colors: Colors) -> Stateful<Div> {
    worded(id, label, colors)
        .px_4()
        .h(px(32.))
        .border_color(colors.accent)
        .bg(colors.accent)
        .text_sm()
        .text_color(colors.on_accent)
        .hover(move |button| button.bg(colors.accent.opacity(0.85)))
        // The accent does not show around itself.
        .focus_visible(move |style| style.border_color(colors.text))
}

fn worded(id: impl Into<ElementId>, label: &'static str, colors: Colors) -> Stateful<Div> {
    pressable(id, label, colors)
        .flex()
        .flex_none()
        .items_center()
        .rounded_md()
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
        .mx_3()
        .my_3()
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

/// A line of news under the sections, with what can be done about it.
pub fn strip(
    id: &'static str,
    text: String,
    failed: bool,
    actions: Vec<AnyElement>,
    colors: Colors,
) -> Stateful<Div> {
    let color = if failed { colors.bad } else { colors.accent };
    div()
        .id(id)
        .role(if failed { Role::Alert } else { Role::Status })
        .aria_label(text.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_4()
        .px_4()
        .min_h(px(48.))
        .py_2()
        .border_t_1()
        .border_color(color.opacity(0.5))
        .bg(color.opacity(0.14))
        .text_sm()
        .child(div().min_w_0().child(text))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .children(actions),
        )
}

/// An on/off switch. `label` is what it switches.
pub fn toggle(id: &'static str, label: &'static str, on: bool, colors: Colors) -> Stateful<Div> {
    let toggled = if on {
        accesskit::Toggled::True
    } else {
        accesskit::Toggled::False
    };
    pressable(id, label, colors)
        .role(Role::Switch)
        .aria_toggled(toggled)
        .w(px(40.))
        .h(px(22.))
        .p(px(1.))
        .flex()
        .rounded_full()
        .when(on, |track| track.bg(colors.accent).justify_end())
        .when(!on, |track| track.bg(colors.muted.opacity(0.5)))
        .child(
            div()
                .size(px(18.))
                .rounded_full()
                .bg(gpui::white())
                .shadow_sm(),
        )
}

/// `−  value  +`, for `what`. Each button is there only while it has somewhere
/// to go: `None` for one that does not.
pub fn stepper<F: Fn(&ClickEvent, &mut Window, &mut App) + 'static>(
    what: &'static str,
    value: String,
    less: Option<F>,
    more: Option<F>,
    colors: Colors,
) -> Stateful<Div> {
    let step = |id: &'static str, glyph: Icon, press: Option<F>| {
        let label = format!("{id} {}", what.to_lowercase());
        let color = if press.is_some() {
            colors.text
        } else {
            colors.muted.opacity(0.4)
        };
        let button = pressable(id, label, colors)
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .child(icon(glyph, px(12.), color));
        match press {
            Some(press) => button
                .hover(move |button| button.bg(colors.hover))
                .on_click(press),
            None => button.cursor_default(),
        }
    };
    div()
        .id(what)
        .role(Role::Group)
        .aria_label(format!("{what}: {value}"))
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .bg(colors.window)
        .child(step("Less", Icon::Minus, less))
        .child(
            div()
                .w(px(76.))
                .flex()
                .justify_center()
                .text_sm()
                .child(value),
        )
        .child(step("More", Icon::Plus, more))
}

/// A row of buttons of which one is chosen.
pub fn segmented<T: Clone + PartialEq + 'static, S: Clone + Into<SharedString>>(
    what: &'static str,
    choices: &[(T, S)],
    chosen: T,
    choose: impl Fn(T, &mut App) + 'static,
    colors: Colors,
) -> Stateful<Div> {
    let choose = Rc::new(choose);
    div()
        .id(what)
        .role(Role::RadioGroup)
        .aria_label(what)
        .flex()
        .flex_wrap()
        .p(px(2.))
        .gap(px(2.))
        .rounded_lg()
        .bg(colors.window)
        .border_1()
        .border_color(colors.border)
        .children(choices.iter().map(|(choice, title)| {
            let (choice, title) = (choice.clone(), title.clone().into());
            let selected = choice == chosen;
            let choose = choose.clone();
            pressable(title.clone(), title.clone(), colors)
                .role(Role::RadioButton)
                .aria_selected(selected)
                .px_2p5()
                .h(px(26.))
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .when(selected, |segment| {
                    segment.bg(colors.accent).text_color(colors.on_accent)
                })
                .when(!selected, |segment| {
                    segment
                        .text_color(colors.muted)
                        .hover(|segment| segment.bg(colors.hover))
                })
                .on_click(move |_, _, cx| choose(choice.clone(), cx))
                .child(title)
        }))
}

/// How much of something is done, from 0 to 1. `what` is what a screen reader
/// calls that.
pub fn progress_bar(what: &'static str, part: f32, colors: Colors) -> Stateful<Div> {
    div()
        .id("progress")
        .role(Role::ProgressIndicator)
        .aria_label(what)
        .aria_numeric_value(f64::from((part * 100.).round()))
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .mt_2()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(colors.border)
        .child(
            div()
                .h_full()
                .w(gpui::relative(part))
                .rounded_full()
                .bg(colors.accent),
        )
}
