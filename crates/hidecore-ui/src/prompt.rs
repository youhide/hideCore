//! The questions the app asks, where the system has no dialog of its own to
//! ask them (Linux). macOS and Windows show theirs.

use gpui::{
    App, ClickEvent, Context, EventEmitter, FocusHandle, Focusable, FontWeight, IntoElement,
    KeyDownEvent, PromptButton, PromptHandle, PromptLevel, PromptResponse, Render,
    RenderablePromptHandle, Role, SharedString, Window, div, prelude::*, px,
};

use crate::chrome;
use crate::theme::Colors;
use crate::widgets::pressable;
use crate::{FocusNext, FocusPrevious};

pub fn init(cx: &mut App) {
    if cfg!(target_os = "linux") {
        cx.set_prompt_builder(build);
    }
}

fn build(
    _: PromptLevel,
    message: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let question = cx.new(|cx| Question {
        message: message.to_owned().into(),
        detail: detail.map(|detail| detail.to_owned().into()),
        answers: answers
            .iter()
            .map(|answer| (answer.clone(), cx.focus_handle()))
            .collect(),
        focus: cx.focus_handle(),
    });
    handle.with_view(question, window, cx)
}

struct Question {
    message: SharedString,
    detail: Option<SharedString>,
    answers: Vec<(PromptButton, FocusHandle)>,
    focus: FocusHandle,
}

impl EventEmitter<PromptResponse> for Question {}

impl Focusable for Question {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Question {
    /// Tab stays among the answers: what is behind waits.
    fn move_focus(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.answers.len();
        let now = self
            .answers
            .iter()
            .position(|(_, focus)| focus.is_focused(window));
        let next = match now {
            Some(now) => (now + by) % count,
            // The last answer is the safe one.
            None => count - 1,
        };
        window.focus(&self.answers[next].1, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape"
            && let Some(cancel) = self
                .answers
                .iter()
                .position(|(answer, _)| answer.is_cancel())
        {
            cx.emit(PromptResponse(cancel));
        }
        // No key reaches what is behind.
        if event.keystroke.key != "enter" && event.keystroke.key != "space" {
            cx.stop_propagation();
        }
    }
}

impl Render for Question {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let answers = self
            .answers
            .iter()
            .enumerate()
            .map(|(index, (answer, focus))| {
                let label = answer.label().clone();
                let cancel = answer.is_cancel();
                pressable(index, label.clone(), colors)
                    .track_focus(focus)
                    .flex()
                    .items_center()
                    .px_4()
                    .h(px(30.))
                    .rounded_md()
                    .text_sm()
                    .when(cancel, |button| {
                        button
                            .border_color(colors.border)
                            .bg(colors.card)
                            .hover(|button| button.bg(colors.hover))
                    })
                    .when(!cancel, |button| {
                        button
                            .bg(colors.bad.opacity(0.2))
                            .text_color(colors.bad)
                            .hover(|button| button.bg(colors.bad.opacity(0.3)))
                    })
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(PromptResponse(index));
                    }))
                    .child(label)
            });
        // The safe answer first, from the left.
        let mut answers: Vec<_> = answers.collect();
        answers.reverse();
        let backdrop = chrome::Frame::of(window).round(div(), true, true);
        let backdrop = backdrop
            .id("question-backdrop")
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.45))
            .font_family(".SystemUIFont")
            .text_color(colors.text)
            .child(
                div()
                    .id("question")
                    .role(Role::AlertDialog)
                    .aria_label(self.message.clone())
                    .aria_description(self.detail.clone().unwrap_or_default())
                    .track_focus(&self.focus)
                    .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                        this.move_focus(1, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                        this.move_focus(this.answers.len() - 1, window, cx);
                    }))
                    .on_key_down(cx.listener(Self::on_key))
                    .w(px(400.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_5()
                    .rounded_lg()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.window)
                    .shadow_lg()
                    .child(
                        div()
                            .w_full()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.message.clone()),
                    )
                    .children(self.detail.clone().map(|detail| {
                        div()
                            .w_full()
                            .text_sm()
                            .text_color(colors.muted)
                            .child(detail)
                    }))
                    .child(div().flex().justify_end().gap_2().pt_3().children(answers)),
            );
        chrome::Frame::of(window)
            .shadow(div().size_full())
            .child(backdrop)
    }
}
