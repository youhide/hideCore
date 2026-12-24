//! The steps of something long, as a machine that is made or space that is given back: which
//! are done, what the one under way is at, and those to come.

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use gpui::{Div, FontWeight, Role, SharedString, Stateful, div, prelude::*, px};
use hidecore_client::show::{self, Mood, Size};
use hidecore_core::machine::Progress;

use crate::icons::{Icon, icon};
use crate::theme::Colors;
use crate::widgets::{dot, progress_bar, spinner};

pub struct Steps {
    titles: Vec<&'static str>,
    /// Which of them is under way, and since when.
    step: usize,
    since: Instant,
    /// How long each one before took.
    took: Vec<Duration>,
    /// What the step is at, and how much of it is done.
    at: Option<At>,
}

enum At {
    Bytes {
        done: u64,
        total: u64,
    },
    Doing {
        text: SharedString,
        done: u64,
        total: u64,
    },
}

impl At {
    /// From 0 to 1, where it is known. What came whole is not all: it has to be put in
    /// its place.
    fn part(&self) -> Option<f32> {
        let (&Self::Bytes { done, total } | &Self::Doing { done, total, .. }) = self;
        (done < total).then_some(done as f32 / total as f32)
    }
}

impl Steps {
    pub fn new(titles: Vec<&'static str>) -> Self {
        Self {
            titles,
            step: 0,
            since: Instant::now(),
            took: Vec::new(),
            at: None,
        }
    }

    pub fn hear(&mut self, progress: Progress) {
        match progress {
            Progress::Step { text } => {
                if let Some(step) = self.find(&text) {
                    self.begin(step);
                }
            }
            Progress::Bytes { done, total } => self.at = Some(At::Bytes { done, total }),
            Progress::Doing { text, done, total } => {
                let text = text.into();
                self.at = Some(At::Doing { text, done, total });
            }
            // Said again at the end.
            Progress::Done | Progress::Failed { .. } => {}
        }
    }

    /// The step that `text` is about, which may say more than its title.
    fn find(&self, text: &str) -> Option<usize> {
        self.titles.iter().position(|title| text.starts_with(title))
    }

    fn begin(&mut self, step: usize) {
        if step > self.step {
            // One that was not told of took no time.
            self.took.push(self.since.elapsed());
            self.took.resize(step, Duration::ZERO);
            self.since = Instant::now();
        }
        self.step = step;
        self.at = None;
    }

    pub fn begin_last(&mut self) {
        self.begin(self.titles.len() - 1);
    }

    /// Goes on with the step of `title` after the one under way failed: neither that one nor
    /// those between are done.
    pub fn fail_until(&mut self, title: &str) {
        if let Some(next) = self.find(title).filter(|next| *next > self.step) {
            self.titles.drain(self.step..next);
            self.since = Instant::now();
            self.at = None;
        }
    }

    /// The one under way.
    pub fn title(&self) -> &'static str {
        self.titles[self.step]
    }

    /// How much of it is done, from 0 to 1, where that is known.
    pub fn part(&self) -> Option<f32> {
        self.at.as_ref().and_then(At::part)
    }

    /// Whether the step of `title` is over.
    pub fn is_past(&self, title: &str) -> bool {
        self.find(title).is_none_or(|step| self.step > step)
    }

    /// Every step, for the user to see where it is, and what the one under way is at.
    pub fn render(&self, colors: Colors) -> Stateful<Div> {
        let steps = self.titles.iter().enumerate().map(|(index, title)| {
            let mark = match index.cmp(&self.step) {
                Ordering::Less => icon(Icon::Check, px(14.), colors.good).into_any_element(),
                Ordering::Equal => spinner(px(16.), colors.accent).into_any_element(),
                Ordering::Greater => dot(Mood::Quiet, colors).into_any_element(),
            };
            let passed = show::took_whole(self.since.elapsed().as_secs());
            let (said, state) = match (index.cmp(&self.step), &self.at) {
                (Ordering::Less, _) => {
                    // Not the ones that nothing was heard of.
                    let took = Some(self.took[index]).filter(|took| !took.is_zero());
                    let took = took.map(|took| show::took_whole(took.as_secs().max(1)));
                    (took.unwrap_or_default(), "done")
                }
                (Ordering::Greater, _) => (String::new(), "to come"),
                (Ordering::Equal, Some(At::Bytes { done, total })) if *total > 0 => {
                    (format!("{} of {}", Size(*done), Size(*total)), "now")
                }
                (Ordering::Equal, Some(At::Doing { done, total, .. })) if done < total => {
                    (format!("{}%", done * 100 / total), "now")
                }
                (Ordering::Equal, _) => (passed, "now"),
            };
            let now = index == self.step;
            let under = now.then(|| {
                let detail = match &self.at {
                    Some(At::Doing { text, .. }) => text.clone(),
                    _ => SharedString::default(),
                };
                div()
                    .pl(px(28.))
                    .child(progress_bar(title, self.part(), colors))
                    // It has its place before there is something in it.
                    .child(
                        div()
                            .h(px(26.))
                            .pt_2()
                            .text_xs()
                            .text_color(colors.muted)
                            .truncate()
                            .child(detail),
                    )
            });
            div()
                .id(*title)
                .role(Role::ListItem)
                .aria_label(format!("{title}, {state}"))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_sm()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(16.))
                                .child(mark),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(now, |title| title.font_weight(FontWeight::MEDIUM))
                                .when(!now, |title| title.text_color(colors.muted))
                                .child(*title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(colors.muted)
                                .child(said),
                        ),
                )
                .children(under)
        });
        div()
            .id("steps")
            .role(Role::List)
            .aria_label("Steps")
            .flex()
            .flex_col()
            .gap_4()
            .children(steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(text: &str) -> Progress {
        Progress::Step { text: text.into() }
    }

    #[test]
    fn a_step_may_say_more_and_be_told_twice() {
        let mut steps = Steps::new(vec!["Looking", "Copying", "Comparing", "Starting"]);
        steps.hear(step("Copying to there"));
        assert_eq!((steps.title(), steps.took.len()), ("Copying", 1));
        steps.hear(Progress::Bytes { done: 1, total: 4 });
        assert_eq!(steps.part(), Some(0.25));
        steps.hear(step("Comparing"));
        assert_eq!(steps.part(), None);
        steps.hear(step("Comparing"));
        assert_eq!((steps.title(), steps.took.len()), ("Comparing", 2));
        steps.hear(step("something else"));
        assert_eq!(steps.title(), "Comparing");
        assert!(steps.is_past("Copying") && !steps.is_past("Comparing"));
        steps.begin_last();
        assert_eq!(steps.title(), "Starting");
    }

    #[test]
    fn what_failed_is_not_done() {
        let mut steps = Steps::new(vec!["Looking", "Copying", "Comparing", "Starting"]);
        steps.hear(step("Copying"));
        steps.fail_until("Starting");
        assert_eq!(steps.titles, ["Looking", "Starting"]);
        assert_eq!((steps.title(), steps.took.len()), ("Starting", 1));
        // It is there already.
        steps.fail_until("Starting");
        assert_eq!(steps.titles, ["Looking", "Starting"]);
    }
}
