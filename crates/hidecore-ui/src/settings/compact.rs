//! Giving Windows the space back that hideCore's disk no longer needs (ADR 0033, 8): what the disk
//! takes, the question before, how it goes and what came of it. It goes on while something else
//! shows, or no window at all.

use std::path::PathBuf;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, Render, Role, ScrollHandle, SharedString, Task, Window, div,
    prelude::*, px,
};
use hidecore_client::compact::{self, Place};
use hidecore_client::live::{Compacting, Compaction};
use hidecore_core::disk::{self, DiskUse};
use hidecore_core::machine::Progress;

use super::Settings;
use crate::daemon;
use crate::form::switch;
use crate::icons::Icon;
use crate::pane::group;
use crate::scroll_bar;
use crate::shown;
use crate::steps::Steps;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{Tone, button, danger_button, icon_button, main_button, spinner};

const TITLE: &str = "Give space back to Windows";

/// The page is left. What goes on goes on.
pub struct Closed;

pub struct Compact {
    store: Entity<Store>,
    state: State,
    /// Whether the user goes on without a copy, for this once.
    without_copy: bool,
    focus: FocusHandle,
    cancel: FocusHandle,
    scroll: ScrollHandle,
}

enum State {
    /// Nobody asked yet: that would wake the engine.
    Unknown,
    Looking(#[expect(dead_code, reason = "it ends with this")] Task<()>),
    Known(DiskUse),
    /// Why nobody knows.
    Failed(SharedString),
    Going {
        steps: Steps,
        /// Dropped, it ends, if nothing has changed yet.
        _compacting: Option<(Compacting, Task<()>)>,
    },
    Ended {
        /// What came of it, or why it did not come to its end.
        result: Result<SharedString, SharedString>,
        read: bool,
    },
}

impl EventEmitter<Closed> for Compact {}

impl Compact {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self {
            store,
            state: State::Unknown,
            without_copy: false,
            focus: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// Whether there is something to see that the user began, and has not seen to its end.
    pub fn is_open(&self) -> bool {
        matches!(
            self.state,
            State::Going { .. } | State::Ended { read: false, .. }
        )
    }

    /// The settings are looked at anew: what the disk took a while ago is no news.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        if !self.is_open() && !matches!(self.state, State::Looking(_)) {
            self.state = State::Unknown;
            cx.notify();
        }
    }

    /// How it goes, or what came of it, for while the page is out of sight.
    pub fn line(&self) -> Option<(String, Tone)> {
        match &self.state {
            State::Going { steps, .. } => {
                let text = format!("Giving space back: {}", lower(steps.title()));
                Some((text, Tone::Going(steps.part())))
            }
            State::Ended {
                result,
                read: false,
            } => Some(match result {
                Ok(text) => (text.to_string(), Tone::News),
                Err(why) => (why.to_string(), Tone::Failed),
            }),
            _ => None,
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let asked = self.store.read(cx).disk_use();
        self.state = State::Looking(cx.spawn(async move |this, cx| {
            let answer = asked.await;
            let _ = this.update(cx, |this, cx| {
                this.state = match answer {
                    Ok(disk) => State::Known(disk),
                    Err(error) => State::Failed(sentence(&error.to_string()).into()),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The question is asked anew.
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.without_copy = false;
        scroll_bar::to_top(&self.scroll);
        cx.notify();
    }

    /// Does it, if the user may: without a copy only once they said so.
    fn begin(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let State::Known(disk) = &self.state else {
            return;
        };
        let copy = Place::best(disk).map(|place| place.folder);
        if copy.is_none() && !self.without_copy {
            return;
        }
        let steps = Steps::new(disk::steps(copy.is_some()));
        let compacting = self.follow(copy, cx);
        self.state = State::Going {
            steps,
            _compacting: compacting,
        };
        scroll_bar::to_top(&self.scroll);
        self.tell(cx);
        // The button is gone.
        self.focus(window, cx);
    }

    fn follow(
        &self,
        copy: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Option<(Compacting, Task<()>)> {
        let (tell, mut told) = mpsc::unbounded();
        let compacting = self.store.read(cx).live()?.compact(copy, move |news| {
            let _ = tell.unbounded_send(news);
        });
        let follow = cx.spawn(async move |this, cx| {
            while let Some(news) = told.next().await {
                if this.update(cx, |this, cx| this.heard(news, cx)).is_err() {
                    return;
                }
            }
        });
        Some((compacting, follow))
    }

    fn heard(&mut self, news: Compaction, cx: &mut Context<Self>) {
        let could = self.can_cancel();
        let State::Going { steps, .. } = &mut self.state else {
            return;
        };
        match news {
            Compaction::Going(progress) => {
                if matches!(&progress, Progress::Step { text } if text == disk::STARTING)
                    && !steps.is_past(disk::COMPARING)
                {
                    steps.fail_until(disk::STARTING);
                }
                steps.hear(progress);
            }
            Compaction::Ended(result) => {
                let result = match result {
                    Ok(done) => Ok(compact::came_back(&done).into()),
                    Err(error) => Err(sentence(&error.to_string()).into()),
                };
                let read = false;
                self.state = State::Ended { result, read };
                scroll_bar::to_top(&self.scroll);
            }
        }
        if could && !self.can_cancel() {
            // The button is gone, and the keyboard was maybe on it.
            let (page, cancel) = (self.focus.clone(), self.cancel.clone());
            shown::in_window(cx, move |window, cx| {
                if cancel.is_focused(window) {
                    window.focus(&page, cx);
                }
            });
        }
        self.tell(cx);
    }

    /// Whether leaving it changes nothing yet.
    fn can_cancel(&self) -> bool {
        matches!(&self.state, State::Going { steps, .. } if !steps.is_past(disk::TELLING))
    }

    fn cancel(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_cancel() {
            self.state = State::Unknown;
            self.tell(cx);
            cx.emit(Closed);
        }
    }

    /// Says to all, and to who is asked before the app quits.
    fn tell(&self, cx: &mut Context<Self>) {
        let ends_with_the_app = self.can_cancel();
        self.store.update(cx, |store, cx| {
            store.gives_space_back(ends_with_the_app, cx)
        });
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if let State::Ended { read, .. } = &mut self.state {
            *read = true;
        }
        cx.emit(Closed);
        cx.notify();
    }

    fn render_question(&self, disk: &DiskUse, cx: &mut Context<Self>) -> (Vec<Div>, AnyElement) {
        let colors = Colors::get(cx);
        let copy = Place::best(disk);
        let words = |text: String| div().text_sm().child(text);
        let copied = group("The copy", colors).gap_3().children(
            compact::about_copy(disk, copy.as_ref())
                .into_iter()
                .map(words),
        );
        let copied = if copy.is_some() {
            copied
        } else {
            copied.child(switch(
                "without-copy",
                "Go on without a copy",
                "Make room on a drive instead, and look again, if you cannot lose what is in \
                 hideCore.",
                self.without_copy,
                colors,
                |toggle| {
                    toggle.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.without_copy = !this.without_copy;
                        cx.notify();
                    }))
                },
            ))
        };
        let groups = vec![
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(words(compact::takes(disk)))
                .child(words(compact::spare(disk)).font_weight(FontWeight::MEDIUM)),
            group("What happens", colors)
                .gap_3()
                .children(compact::what_happens(disk, "Cancel").into_iter().map(words)),
            copied,
        ];
        let go = if copy.is_some() {
            main_button("give-back", "Give Space Back", colors)
        } else {
            danger_button("give-back", "Give Back Without a Copy", colors)
        };
        let ready = copy.is_some() || self.without_copy;
        let go = if ready {
            go.on_click(cx.listener(Self::begin))
        } else {
            go.opacity(0.4)
                .cursor_default()
                .tab_stop(false)
                .aria_label("Give Back Without a Copy, once you say so above")
        };
        let not = button("leave-it", "Not Now", colors)
            .h(px(32.))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        let foot = div()
            .flex()
            .items_center()
            .gap_2()
            .child(not)
            .child(go)
            .into_any_element();
        (groups, foot)
    }

    fn render_going(&self, steps: &Steps, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let can_cancel = self.can_cancel();
        let text = if can_cancel {
            "hideCore still runs, and you can go on with something else. Cancel leaves everything \
             as it is."
        } else {
            "hideCore stops until this is done, and it goes on also if this window is closed. Do \
             not shut Windows down until then."
        };
        let cancel = can_cancel.then(|| {
            div().flex().child(
                button("give-up", "Cancel", colors)
                    .track_focus(&self.cancel)
                    .on_click(cx.listener(Self::cancel)),
            )
        });
        [
            Some(div().child(steps.render(colors))),
            Some(div().text_xs().text_color(colors.muted).child(text)),
            cancel,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn render_end(
        &self,
        result: &Result<SharedString, SharedString>,
        cx: &mut Context<Self>,
    ) -> (Vec<Div>, AnyElement) {
        let colors = Colors::get(cx);
        let (role, text, color) = match result {
            Ok(text) => (Role::Status, text, colors.good),
            Err(why) => (Role::Alert, why, colors.bad),
        };
        let told = div()
            .id("came-of-it")
            .role(role)
            .aria_label(text.clone())
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(color.opacity(0.5))
            .bg(color.opacity(0.14))
            .text_sm()
            .child(text.clone());
        let done = main_button("done", "Done", colors)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        (vec![div().child(told)], done.into_any_element())
    }
}

/// A step's title, after something else.
fn lower(title: &str) -> String {
    let mut letters = title.chars();
    let first = letters.next().map(|first| first.to_lowercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

/// An error as a text of its own.
fn sentence(error: &str) -> String {
    let text = daemon::sentence(error);
    if text.ends_with(['.', '!', '?']) {
        text
    } else {
        text + "."
    }
}

impl Render for Compact {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let (groups, foot) = match &self.state {
            State::Known(disk) => {
                let (groups, foot) = self.render_question(disk, cx);
                (groups, Some(foot))
            }
            State::Going { steps, .. } => (self.render_going(steps, cx), None),
            State::Ended { result, .. } => {
                let (groups, foot) = self.render_end(result, cx);
                (groups, Some(foot))
            }
            State::Unknown | State::Looking(_) | State::Failed(_) => (Vec::new(), None),
        };
        let content = div()
            .flex()
            .flex_col()
            .gap_6()
            .p_6()
            .max_w(px(720.))
            .children(groups);
        let back = icon_button("back", Icon::Back, "Back to the settings", colors)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(back)
                    .child(
                        div()
                            .id("compact-title")
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(TITLE)
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(TITLE),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(scroll_bar::page("give-space-back", TITLE, content).with(&self.scroll)),
            )
            .children(foot.map(|foot| {
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .px_6()
                    .py_3()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(foot)
            }))
    }
}

impl Settings {
    /// What the disk takes, once somebody asks, and the way to give it back.
    pub(super) fn disk_row(&self, cx: &mut Context<Self>) -> Option<Div> {
        const LOOK: &str = "What you delete in hideCore stays in its disk's file until you give it \
                            back to Windows. Looking at how much that is starts the engine.";
        let colors = Colors::get(cx);
        let of_another = self.store.read(cx).snapshot().compacting;
        let look = |label: &'static str, cx: &mut Context<Self>| {
            button("look-at-disk", label, colors)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.compact.update(cx, Compact::look);
                }))
                .into_any_element()
        };
        let open = |label: &'static str, cx: &mut Context<Self>| {
            button("open-compact", label, colors)
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.compact.update(cx, Compact::ask);
                    this.show_compact(window, cx);
                }))
                .into_any_element()
        };
        let compact = self.compact.clone();
        let (text, control) = match &compact.read(cx).state {
            State::Going { .. } | State::Ended { read: false, .. } => {
                let line = compact.read(cx).line().map(|(text, _)| text);
                (line.unwrap_or_default(), open("Show", cx))
            }
            // By the command line, or by an app that has quit since.
            _ if of_another => (format!("{}.", disk::COMPACTING), turning(colors)),
            State::Unknown => (LOOK.to_owned(), look("Look", cx)),
            State::Looking(_) => (LOOK.to_owned(), turning(colors)),
            State::Failed(why) => (why.to_string(), look("Look Again", cx)),
            State::Known(disk) => {
                let takes = compact::takes(disk);
                match compact::too_little(disk) {
                    Some(little) => (format!("{takes} {little}"), div().into_any_element()),
                    None => (
                        format!("{takes} {}", compact::spare(disk)),
                        open("Give Back…", cx),
                    ),
                }
            }
            State::Ended { result, .. } => {
                let (Ok(text) | Err(text)) = result;
                (text.to_string(), look("Look Again", cx))
            }
        };
        self.row("Disk space", &text, None, control, cx)
    }

    /// Puts the page about it over the settings.
    pub(super) fn show_compact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compacts = true;
        self.compact.update(cx, |page, cx| page.focus(window, cx));
        cx.notify();
    }
}

fn turning(colors: Colors) -> AnyElement {
    spinner(px(16.), colors.accent).into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io;
    use std::rc::Rc;

    use gpui::{KeyUpEvent, Keystroke, TestAppContext, VisualTestContext, WindowAppearance};
    use hidecore_client::live::Snapshot;
    use hidecore_core::disk::{Compacted, CopyPlace, STARTING, STOPPING, TELLING};

    use super::*;

    const GB: u64 = 1_000_000_000;

    /// The page, with the question of a disk that has `folders` for a copy.
    fn page<'a>(
        folders: &[&str],
        cx: &'a mut TestAppContext,
    ) -> (Entity<Compact>, &'a mut VisualTestContext) {
        cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
        let disk = DiskUse {
            file: "disk".into(),
            takes: 71 * GB,
            holds: 50 * GB,
            places: folders
                .iter()
                .map(|folder| CopyPlace {
                    folder: (*folder).into(),
                    is_beside: true,
                    free: 100 * GB,
                })
                .collect(),
            others: Vec::new(),
        };
        let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
        let (page, cx) = cx.add_window_view(|window, cx| {
            shown::set(window, cx);
            let mut page = Compact::new(store, cx);
            page.state = State::Known(disk);
            page.ask(cx);
            page.focus(window, cx);
            page
        });
        cx.run_until_parked();
        (page, cx)
    }

    fn tab(times: usize, cx: &mut VisualTestContext) {
        for _ in 0..times {
            cx.update(|window, cx| window.focus_next(cx));
            cx.run_until_parked();
        }
    }

    /// A button is pressed once the key is up again.
    fn press(key: &'static str, cx: &mut VisualTestContext) {
        cx.simulate_keystrokes(key);
        let keystroke = Keystroke::parse(key).expect("a key");
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    fn goes(page: &Entity<Compact>, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        page.read_with(cx, |page, _| matches!(page.state, State::Going { .. }))
    }

    fn hear(page: &Entity<Compact>, step: &str, cx: &mut VisualTestContext) {
        let text = step.to_owned();
        let news = Compaction::Going(Progress::Step { text });
        page.update(cx, |page, cx| page.heard(news, cx));
        cx.run_until_parked();
    }

    fn end(page: &Entity<Compact>, result: io::Result<Compacted>, cx: &mut VisualTestContext) {
        page.update(cx, |page, cx| page.heard(Compaction::Ended(result), cx));
        cx.run_until_parked();
    }

    /// How often the page was left.
    fn left(page: &Entity<Compact>, cx: &mut VisualTestContext) -> Rc<Cell<usize>> {
        let left = Rc::new(Cell::new(0));
        let count = left.clone();
        cx.update(|_, cx| {
            cx.subscribe(page, move |_, _: &Closed, _| count.set(count.get() + 1))
                .detach();
        });
        left
    }

    #[gpui::test]
    fn without_a_copy_only_once_the_user_says_so(cx: &mut TestAppContext) {
        let (page, cx) = page(&[], cx);
        let button = cx.debug_bounds("give-back").expect("it shows");
        cx.simulate_click(button.center(), Default::default());
        assert!(!goes(&page, cx));
        cx.update(|window, cx| page.update(cx, |page, cx| page.focus(window, cx)));
        // Back, what scrolls and the tick.
        tab(3, cx);
        press("space", cx);
        assert!(page.read_with(cx, |page, _| page.without_copy));
        // Each time anew.
        page.update(cx, Compact::ask);
        assert!(!page.read_with(cx, |page, _| page.without_copy));
        cx.run_until_parked();
        press("space", cx);
        tab(2, cx);
        press("enter", cx);
        assert!(goes(&page, cx));
        page.read_with(cx, |page, _| {
            let State::Going { steps, .. } = &page.state else {
                unreachable!()
            };
            assert!(steps.is_past(disk::COPYING), "there is no such step");
        });
    }

    #[gpui::test]
    fn it_can_be_left_until_the_engine_stops(cx: &mut TestAppContext) {
        let (page, cx) = page(&["beside"], cx);
        let left = left(&page, cx);
        let under_way = |cx: &mut VisualTestContext| {
            page.read_with(cx, |page, cx| page.store.read(cx).under_way(cx).len())
        };
        // Back, what scrolls, the way out and the button.
        tab(4, cx);
        press("enter", cx);
        assert!(goes(&page, cx));
        assert_eq!(under_way(cx), 1);
        hear(&page, TELLING, cx);
        // Leaving the page ends nothing.
        cx.simulate_keystrokes("escape");
        assert_eq!(left.get(), 1);
        assert!(goes(&page, cx) && page.read_with(cx, |page, _| page.is_open()));
        cx.update(|window, cx| page.read(cx).cancel.clone().focus(window, cx));
        hear(&page, STOPPING, cx);
        assert_eq!(under_way(cx), 0, "it goes on without the app");
        // The keyboard is still in the page.
        cx.simulate_keystrokes("escape");
        assert_eq!(left.get(), 2);
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.cancel(&ClickEvent::default(), window, cx)
            });
        });
        assert!(goes(&page, cx));
    }

    #[gpui::test]
    fn cancel_leaves_it(cx: &mut TestAppContext) {
        let (page, cx) = page(&["beside"], cx);
        let left = left(&page, cx);
        tab(4, cx);
        press("enter", cx);
        hear(&page, TELLING, cx);
        // Back, what scrolls and Cancel.
        tab(3, cx);
        press("enter", cx);
        assert!(!goes(&page, cx));
        assert_eq!(left.get(), 1);
        page.read_with(cx, |page, cx| {
            assert!(!page.is_open() && page.line().is_none());
            assert!(page.store.read(cx).under_way(cx).is_empty());
        });
    }

    #[gpui::test]
    fn what_came_of_it_stays_until_it_was_read(cx: &mut TestAppContext) {
        for (result, starts, tone) in [
            (
                Ok(Compacted {
                    before: 71 * GB,
                    after: 50 * GB,
                }),
                "Windows has 21.0 GB back",
                Tone::News,
            ),
            (Err(io::Error::other("no")), "No.", Tone::Failed),
        ] {
            let (page, cx) = page(&["beside"], cx);
            tab(4, cx);
            press("enter", cx);
            hear(&page, "Copying the disk to beside", cx);
            hear(&page, STARTING, cx);
            page.read_with(cx, |page, _| {
                let (line, _) = page.line().expect("it goes on");
                assert_eq!(line, "Giving space back: starting hideCore again");
            });
            end(&page, result, cx);
            // The settings are opened again.
            page.update(cx, Compact::forget);
            page.read_with(cx, |page, _| {
                let (line, of) = page.line().expect("nobody read it");
                assert!(line.starts_with(starts), "{line}");
                assert!(page.is_open() && of == tone);
            });
            cx.simulate_keystrokes("escape");
            page.read_with(cx, |page, _| {
                assert!(!page.is_open() && page.line().is_none());
            });
            page.update(cx, Compact::forget);
            page.read_with(cx, |page, _| assert!(matches!(page.state, State::Unknown)));
        }
    }

    #[test]
    fn errors_are_sentences() {
        assert_eq!(sentence("the disk is full"), "The disk is full.");
        assert_eq!(sentence("Try again."), "Try again.");
        assert_eq!(sentence("hideCore ended"), "hideCore ended.");
        assert_eq!(sentence(""), ".");
    }
}
