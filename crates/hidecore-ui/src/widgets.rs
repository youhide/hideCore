//! The small pieces every view is made of.

use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, Pixels,
    Role, SharedString, Stateful, Transformation, Window, accesskit, div, percentage, prelude::*,
    px,
};

use hidecore_client::show::Mood;

use crate::icons::{Icon, icon};
use crate::scroll_bar;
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
    scroll_bar::shown_with_keyboard(div().id(id).focusable())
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
    let id = id.into();
    let group = SharedString::from(format!("icon-button-{id}"));
    pressable(id, label, colors)
        .group(group.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded_md()
        .hover(move |button| button.bg(colors.hover))
        .child(
            icon(glyph, px(14.), colors.muted)
                .group_hover(group, move |icon| icon.text_color(colors.text)),
        )
}

/// A button with a word on it.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> Stateful<Div> {
    small(id, label, colors)
        .border_color(colors.border)
        .bg(colors.card)
        .text_color(colors.text)
        .hover(move |button| button.bg(colors.hover))
}

fn small(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> Stateful<Div> {
    worded(id, label, colors).px_3().h(px(26.)).text_xs()
}

/// The button that goes on, of which a view has one at most.
pub fn main_button(id: &'static str, label: &'static str, colors: Colors) -> Stateful<Div> {
    worded(id, label, colors)
        .debug_selector(|| id.into())
        .px_4()
        .h(px(32.))
        .text_sm()
        .map(|button| accented(button, colors))
}

/// The same, for what cannot be undone.
pub fn danger_button(
    id: &'static str,
    label: impl Into<SharedString>,
    colors: Colors,
) -> Stateful<Div> {
    worded(id, label, colors)
        .debug_selector(|| id.into())
        .px_4()
        .h(px(32.))
        .text_sm()
        .bg(colors.bad.opacity(0.2))
        .text_color(colors.bad)
        .font_weight(FontWeight::MEDIUM)
        .hover(move |button| button.bg(colors.bad.opacity(0.3)))
}

/// As [`button`], for what the news it is in asks for.
pub fn accent_button(
    id: impl Into<ElementId>,
    label: &'static str,
    colors: Colors,
) -> Stateful<Div> {
    small(id, label, colors).map(|button| accented(button, colors))
}

fn accented(button: Stateful<Div>, colors: Colors) -> Stateful<Div> {
    button
        .border_color(colors.accent)
        .bg(colors.accent)
        .text_color(colors.on_accent)
        .font_weight(FontWeight::MEDIUM)
        .hover(move |button| button.bg(colors.accent.opacity(0.88)))
        .map(|button| ringed(button, colors))
}

/// For what has the accent behind it, where a ring of the accent would not show.
fn ringed(on_accent: Stateful<Div>, colors: Colors) -> Stateful<Div> {
    on_accent.focus_visible(move |style| style.border_color(colors.text))
}

fn worded(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> Stateful<Div> {
    let label = label.into();
    pressable(id, label.clone(), colors)
        .flex()
        .flex_none()
        .items_center()
        .rounded_md()
        .child(label)
}

/// How often what moves is drawn again: smooth enough, at half of the work.
const FRAMES: f32 = 30.;

/// Something happens now. All that turn do so together.
pub fn spinner(size: Pixels, color: Hsla) -> impl IntoElement {
    let turn = Animation::new(Duration::from_millis(900))
        .repeat_synced()
        .with_max_fps(FRAMES);
    icon(Icon::Spinner, size, color).with_animation("spinner", turn, |icon, turned| {
        icon.with_transformation(Transformation::rotate(percentage(turned)))
    })
}

/// Shows `what` only once it has been there for a moment: most waits are over before,
/// and would only flicker.
pub fn late(what: Div) -> impl IntoElement {
    let come = Animation::new(Duration::from_millis(500))
        .with_easing(|passed| ((passed - 0.6) / 0.4).max(0.));
    what.with_animation("late", come, |what, there| what.opacity(there))
}

/// The colored dot before a state, or a spinner while it changes. The word next to it
/// says the same.
pub fn dot(mood: Mood, colors: Colors) -> Div {
    let dot = div().flex_none().size(px(8.)).rounded_full();
    match mood {
        // In the room of a dot, for the words after it to stay where they are.
        Mood::Going => dot
            .flex()
            .items_center()
            .justify_center()
            .child(spinner(px(12.), colors.accent)),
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

/// What a [`strip`] is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    News,
    Failed,
    /// It goes on now, and how much of it is done, from 0 to 1, where that is known.
    Going(Option<f32>),
}

/// A line of news under the sections, with what can be done about it.
pub fn strip(
    id: impl Into<ElementId>,
    text: String,
    tone: Tone,
    actions: Vec<AnyElement>,
    colors: Colors,
) -> Stateful<Div> {
    let failed = tone == Tone::Failed;
    let color = if failed { colors.bad } else { colors.accent };
    let (going, part) = match tone {
        Tone::Going(part) => (true, part),
        Tone::News | Tone::Failed => (false, None),
    };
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
        .child(
            div()
                .flex()
                .flex_1()
                .items_center()
                .gap_3()
                .min_w_0()
                .children(going.then(|| spinner(px(16.), colors.accent)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(text)
                        .children(part.map(|part| progress_bar("Done", Some(part), colors))),
                ),
        )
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
pub fn toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    colors: Colors,
) -> Stateful<Div> {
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
        .when(on, |track| {
            ringed(track.bg(colors.accent).justify_end(), colors)
        })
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
                    let segment = segment.bg(colors.accent).text_color(colors.on_accent);
                    ringed(segment, colors)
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

/// How much of something is done, from 0 to 1, or that it goes on where nobody knows
/// how much. `what` is what a screen reader calls that.
pub fn progress_bar(what: &'static str, part: Option<f32>, colors: Colors) -> Stateful<Div> {
    let bar = div()
        .id("progress")
        .role(Role::ProgressIndicator)
        .aria_label(what)
        .mt_2()
        .h(px(4.))
        .w_full()
        .rounded_full()
        .bg(colors.border);
    let done = div().h_full().rounded_full().bg(colors.accent);
    match part {
        Some(part) => bar
            .aria_numeric_value(f64::from((part * 100.).round()))
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .child(done.w(gpui::relative(part))),
        None => {
            // From one end to the other and back.
            let sway = Animation::new(Duration::from_millis(2400))
                .repeat_synced()
                .with_easing(|passed| (1. - (passed * TAU).cos()) / 2.)
                .with_max_fps(FRAMES);
            bar.child(
                done.w(gpui::relative(WIDTH))
                    .with_animation("sway", sway, |done, at| {
                        done.ml(gpui::relative(at * (1. - WIDTH)))
                    }),
            )
        }
    }
}

/// How much of the bar moves in it, while nobody knows how much is done.
const WIDTH: f32 = 0.3;
