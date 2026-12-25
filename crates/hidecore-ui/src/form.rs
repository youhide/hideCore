//! What a page makes, behind its **+** and the button of an empty page: a form in the
//! place of an open item. The list opens it, closes it and shows what it made; a
//! [`Form`] has the fields, and says how the making goes.

use gpui::{
    AnyElement, AnyView, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, IntoElement,
    KeyDownEvent, Render, Role, SharedString, Stateful, Subscription, Window, div, prelude::*, px,
};

use crate::chrome;
use crate::icons::Icon;
use crate::pane::{self, group};
use crate::store::Store;
use crate::text_field::TextField;
use crate::theme::Colors;
use crate::widgets::{Tone, icon_button, problem_bar, toggle};
use crate::work::Work;

#[derive(Clone)]
pub enum FormEvent {
    /// The user closes it. What it is making goes on.
    Close,
    /// It is there: the ID of the item, which the list opens.
    Made(String),
    /// It began work, with [`Store::begin`], which takes its place.
    Began(Entity<Work>),
    /// It could not be made: the form says why, and comes back for it.
    Failed,
}

pub trait Form: Render + EventEmitter<FormEvent> + Sized {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self;

    /// Gives the keyboard to its first field.
    fn focus(&self, window: &mut Window, cx: &mut Context<Self>);

    /// The name of what it is making, where that takes long: it has a row in the list
    /// meanwhile, and goes on while the form is closed.
    fn making(&self) -> Option<SharedString> {
        None
    }

    /// How that goes, in a line, for while the form is out of sight.
    fn line(&self) -> Option<(String, Tone)> {
        None
    }
}

/// For a page that makes nothing.
pub struct NoForm;

impl EventEmitter<FormEvent> for NoForm {}

impl Form for NoForm {
    fn new(_: Entity<Store>, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self
    }

    fn focus(&self, _: &mut Window, _: &mut Context<Self>) {}
}

impl Render for NoForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A form about an item, whatever is in it, for a list to have beside it.
pub struct AnyForm {
    view: AnyView,
    _events: Subscription,
}

impl EventEmitter<FormEvent> for AnyForm {}

impl AnyForm {
    pub fn new<F: Render + EventEmitter<FormEvent>>(
        form: Entity<F>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _events: cx.subscribe(&form, |_, _, event: &FormEvent, cx| cx.emit(event.clone())),
            view: form.into(),
        }
    }

    #[cfg(test)]
    pub fn form<F: 'static>(&self) -> Option<Entity<F>> {
        self.view.clone().downcast().ok()
    }
}

impl Render for AnyForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone())
    }
}

/// What is in a [`frame`].
pub enum Content {
    /// Groups of fields, which scroll.
    Groups(Vec<Div>),
    /// One thing in all of the room, such as a word in its middle.
    Whole(AnyElement),
}

/// A form around its content: its title and the way out, what went wrong, and at the foot
/// the button that makes it, or what stands for it meanwhile.
pub fn frame<F: EventEmitter<FormEvent>>(
    title: SharedString,
    problem: Option<SharedString>,
    content: Content,
    foot: Option<Div>,
    window: &Window,
    cx: &mut Context<F>,
) -> impl IntoElement + use<F> {
    let colors = Colors::get(cx);
    let content = match content {
        Content::Groups(groups) => pane::scrolling("form", &title, groups).into_any_element(),
        Content::Whole(whole) => whole,
    };
    let close = cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(FormEvent::Close));
    div()
        .size_full()
        .flex()
        .flex_col()
        .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                cx.emit(FormEvent::Close);
                cx.stop_propagation();
            }
        }))
        .child(
            chrome::bar("form-bar", colors)
                .justify_between()
                .gap_3()
                .pl_4()
                .pr(px(8. + chrome::captions_width(window)))
                .child(
                    div()
                        .id("form-title")
                        .role(Role::Heading)
                        .aria_level(2)
                        .aria_label(title.clone())
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    chrome::controls()
                        .child(icon_button("close", Icon::Close, "Close", colors).on_click(close)),
                ),
        )
        .children(problem.map(|problem| problem_bar(problem, colors).pr_3().py_2()))
        .child(div().flex_1().min_h_0().child(content))
        .children(foot.map(|foot| {
            div()
                .flex()
                .flex_none()
                .justify_end()
                .px_4()
                .py_2()
                .border_t_1()
                .border_color(colors.border)
                .child(foot)
        }))
}

/// A field of text under its name, and a word on what goes in it.
pub fn field(
    title: &'static str,
    field: &Entity<TextField>,
    about: &'static str,
    colors: Colors,
) -> Div {
    let about = div().text_xs().text_color(colors.muted).child(about);
    group(title, colors).child(field.clone()).child(about)
}

/// Something that is on or off. Give the switch its press with `on_click`.
pub fn switch(
    id: &'static str,
    title: &'static str,
    about: impl Into<SharedString>,
    on: bool,
    colors: Colors,
    press: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .text_sm()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_xs().text_color(colors.muted).child(about.into())),
        )
        .child(
            div()
                .flex_none()
                .child(press(toggle(id, title, on, colors))),
        )
}
