//! Kubernetes, turned on and off (ADR 0038): what it fetches and changes is said before, each step
//! shows as it goes, and what fails can be tried again. It goes on while something else shows, or no
//! window at all.

use std::io;
use std::path::PathBuf;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight,
    IntoElement, KeyDownEvent, Render, Role, ScrollHandle, SharedString, Subscription, Task,
    Window, div, prelude::*, px,
};
use hidecore_client::kubernetes::{self as words, Allowing};
use hidecore_client::live::{Action, TurnOn};
use hidecore_client::show::Size;
use hidecore_client::terminal::Found;
use hidecore_core::kubernetes::{Kubernetes as Now, Room, State as ClusterState};
use hidecore_core::machine::Progress;

use super::Settings;
use super::compact::lower;
use crate::daemon::{self, ended as sentence};
use crate::form::switch;
use crate::icons::Icon;
use crate::pane::group;
use crate::scroll_bar;
use crate::shown;
use crate::steps::Steps;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{Tone, button, danger_button, icon_button, main_button, spinner, toggle};

/// As the store has it for what would end with the app.
const TURNING_ON: &str = "Turning Kubernetes on";

/// The page is left. What goes on goes on.
pub struct Closed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    On,
    Off,
    /// The cluster, which is off.
    Delete,
}

impl Ask {
    fn title(self) -> &'static str {
        match self {
            Self::On => "Turn on Kubernetes",
            Self::Off => "Turn off Kubernetes",
            Self::Delete => "Delete the cluster",
        }
    }
}

pub struct Kubernetes {
    store: Entity<Store>,
    state: State,
    /// What the cluster takes on the disk. `None` until that is known, or without one.
    room: Option<Room>,
    looking: Option<Task<()>>,
    /// As the store last had it: whether it is on, and how it goes.
    seen: (bool, ClusterState),
    focus: FocusHandle,
    cancel: FocusHandle,
    scroll: ScrollHandle,
    _news: Subscription,
}

enum State {
    Idle,
    Asking {
        ask: Ask,
        /// Whether the cluster goes too, when it is turned off. Never remembered.
        deletes: bool,
        /// What turning it on needs. `None` while hideCore looks.
        needs: Option<Result<Needs, SharedString>>,
        _looking: Option<Task<()>>,
    },
    Going {
        what: Going,
        /// Dropped, turning it on is given up.
        _work: Task<()>,
    },
    Ended {
        what: Work,
        /// What came of it, or why it did not come to its end.
        result: Result<SharedString, SharedString>,
        read: bool,
    },
}

/// What this computer needs before the cluster runs, or beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Needs {
    allowing: Option<Allowing>,
    kubectl: bool,
}

/// What was asked for, to try it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Work {
    On(Needs),
    Off,
    Delete,
    /// Takes back what root gave for it.
    TakeBack,
}

enum Going {
    On(Steps),
    Other(&'static str),
}

impl EventEmitter<Closed> for Kubernetes {}

impl Kubernetes {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, store, cx| {
            let now = &store.read(cx).snapshot().kubernetes;
            let now = (now.wanted, now.cluster.state.clone());
            if now == this.seen {
                return;
            }
            // Somebody else did it, as from the command line: the question is no more.
            if let State::Asking { ask, .. } = this.state
                && now.0 != this.seen.0
                && now.0 != (ask == Ask::Off)
            {
                this.close(cx);
            }
            this.seen = now;
            this.look_at_room(cx);
            cx.notify();
        });
        let now = &store.read(cx).snapshot().kubernetes;
        Self {
            seen: (now.wanted, now.cluster.state.clone()),
            store,
            state: State::Idle,
            room: None,
            looking: None,
            focus: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            _news: news,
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

    /// How it goes, or what came of it, for while the page is out of sight.
    pub fn line(&self) -> Option<(String, Tone)> {
        match &self.state {
            State::Going { what, .. } => Some(match what {
                Going::On(steps) => (
                    format!("{TURNING_ON}: {}", lower(steps.title())),
                    Tone::Going(steps.part()),
                ),
                Going::Other(doing) => ((*doing).to_owned(), Tone::Going(None)),
            }),
            State::Ended {
                result,
                read: false,
                ..
            } => Some(match result {
                Ok(text) => (text.to_string(), Tone::News),
                Err(why) => (why.to_string(), Tone::Failed),
            }),
            _ => None,
        }
    }

    /// Asks what the cluster takes. The engine is not woken for it.
    pub fn look_at_room(&mut self, cx: &mut Context<Self>) {
        let asked = self.store.read(cx).cluster_room();
        self.looking = Some(cx.spawn(async move |this, cx| {
            // Without an answer nothing is said of it.
            let room = asked.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                this.room = room;
                cx.notify();
            });
        }));
    }

    /// The question is asked anew.
    fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let looking = (ask == Ask::On).then(|| {
            let lacking = self.store.read(cx).snapshot().lacking.clone();
            // The user's shell is asked, which may take a moment.
            let found = cx.background_spawn(async move { needs(&lacking) });
            cx.spawn(async move |this, cx| {
                let found = found.await;
                let _ = this.update(cx, |this, cx| this.found(found, cx));
            })
        });
        self.state = State::Asking {
            ask,
            deletes: false,
            needs: None,
            _looking: looking,
        };
        self.look_at_room(cx);
        scroll_bar::to_top(&self.scroll);
        cx.notify();
    }

    fn found(&mut self, found: io::Result<Needs>, cx: &mut Context<Self>) {
        if let State::Asking { needs, .. } = &mut self.state {
            *needs = Some(found.map_err(|error| sentence(&error.to_string()).into()));
            cx.notify();
        }
    }

    fn begin(&mut self, work: Work, window: &mut Window, cx: &mut Context<Self>) {
        let what = match work {
            Work::On(needs) => Going::On(Steps::new(words::steps(
                needs.allowing.is_some(),
                needs.kubectl,
            ))),
            Work::Off => Going::Other("Turning Kubernetes off"),
            Work::Delete => Going::Other("Deleting the cluster"),
            Work::TakeBack => Going::Other("Waiting for your password"),
        };
        let doing = cx.spawn(async move |this, cx| {
            let result = match work {
                Work::On(needs) => Self::turn_on(&this, needs, cx).await,
                Work::Off | Work::Delete => {
                    let (action, done) = match work {
                        Work::Off => (
                            Action::TurnOffKubernetes,
                            "Kubernetes is off. The cluster and its volumes are kept.",
                        ),
                        _ => (
                            Action::DeleteKubernetes,
                            "The cluster is gone, and Kubernetes is off.",
                        ),
                    };
                    let asked = this.update(cx, |this, cx| this.store.read(cx).act(action));
                    let Ok(asked) = asked else {
                        return;
                    };
                    asked.await.map(|()| done.to_owned())
                }
                Work::TakeBack => {
                    let asked = cx.background_spawn(async { daemon::take_kubernetes_back() });
                    let done = "What Kubernetes had asked an administrator for is gone, too.";
                    asked.await.map(|()| done.to_owned())
                }
            };
            let _ = this.update(cx, |this, cx| this.ended(work, result, cx));
        });
        self.state = State::Going { what, _work: doing };
        scroll_bar::to_top(&self.scroll);
        self.tell(cx);
        // The button is gone.
        self.focus(window, cx);
    }

    /// All of it, one after the other, and what to say in the end.
    async fn turn_on(
        this: &gpui::WeakEntity<Self>,
        needs: Needs,
        cx: &mut gpui::AsyncApp,
    ) -> io::Result<String> {
        let gone = |_| io::Error::from(io::ErrorKind::Interrupted);
        if needs.allowing.is_some() {
            cx.background_spawn(async { daemon::allow_kubernetes() })
                .await?;
        }
        this.update(cx, |this, cx| this.step(words::PREPARING, cx))
            .map_err(gone)?;
        let (tell, mut told) = mpsc::unbounded();
        // Dropped with this, it is given up.
        let _turning = this
            .update(cx, |this, cx| {
                let live = this.store.read(cx).live()?;
                Some(live.turn_on_kubernetes(move |news| {
                    let _ = tell.unbounded_send(news);
                }))
            })
            .map_err(gone)?;
        loop {
            match told.next().await {
                Some(TurnOn::Going(progress)) => this
                    .update(cx, |this, cx| this.heard(progress, cx))
                    .map_err(gone)?,
                Some(TurnOn::Ended(result)) => break result?,
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
        let on = "Kubernetes is on. Pods and Services are in the sidebar.";
        if !needs.kubectl {
            return Ok(on.to_owned());
        }
        this.update(cx, |this, cx| this.step(words::KUBECTL_STEP, cx))
            .map_err(gone)?;
        let (tell, mut told) = mpsc::unbounded();
        let fetching = cx.background_spawn(async move {
            fetch_kubectl(&mut |done, total| {
                let _ = tell.unbounded_send(Progress::Bytes { done, total });
            })
        });
        while let Some(progress) = told.next().await {
            this.update(cx, |this, cx| this.heard(progress, cx))
                .map_err(gone)?;
        }
        // The cluster is on without it.
        Ok(match fetching.await {
            Ok(None) => format!("{on} Terminals that you open from now on have kubectl."),
            // The user took hideCore's folder out, or has a shell that it does not know.
            Ok(Some(place)) => format!(
                "{on} Your terminals do not look for commands in hideCore's folder: kubectl is at {}.",
                place.display()
            ),
            Err(error) => format!(
                "{on} kubectl could not be fetched, so your terminals have none: {}",
                sentence(&error.to_string())
            ),
        })
    }

    fn step(&mut self, title: &str, cx: &mut Context<Self>) {
        let text = title.to_owned();
        self.heard(Progress::Step { text }, cx);
    }

    fn heard(&mut self, progress: Progress, cx: &mut Context<Self>) {
        let could = self.can_cancel();
        if let State::Going {
            what: Going::On(steps),
            ..
        } = &mut self.state
        {
            steps.hear(progress);
        }
        self.keep_the_keyboard(could, cx);
        self.tell(cx);
    }

    fn ended(&mut self, what: Work, result: io::Result<String>, cx: &mut Context<Self>) {
        let could = self.can_cancel();
        self.state = State::Ended {
            what,
            result: match result {
                Ok(text) => Ok(text.into()),
                Err(error) => Err(sentence(&error.to_string()).into()),
            },
            read: false,
        };
        scroll_bar::to_top(&self.scroll);
        self.look_at_room(cx);
        self.keep_the_keyboard(could, cx);
        self.tell(cx);
    }

    /// The button is gone, and the keyboard was maybe on it.
    fn keep_the_keyboard(&self, could_cancel: bool, cx: &mut Context<Self>) {
        if could_cancel && !self.can_cancel() {
            let (page, cancel) = (self.focus.clone(), self.cancel.clone());
            shown::in_window(cx, move |window, cx| {
                if cancel.is_focused(window) {
                    window.focus(&page, cx);
                }
            });
        }
    }

    /// Whether leaving it ends it: not while an administrator is asked, which the user can say
    /// no to there, nor once the cluster is on.
    fn can_cancel(&self) -> bool {
        matches!(
            &self.state,
            State::Going { what: Going::On(steps), .. }
                if !matches!(steps.title(), words::ALLOWING | words::KUBECTL_STEP)
        )
    }

    fn cancel(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_cancel() {
            self.state = State::Idle;
            self.tell(cx);
            cx.emit(Closed);
        }
    }

    /// Says to all, and to who is asked before the app quits.
    fn tell(&self, cx: &mut Context<Self>) {
        let ends = matches!(
            self.state,
            State::Going {
                what: Going::On(_),
                ..
            }
        );
        self.store.update(cx, |store, cx| {
            store.ends_with_the_app(TURNING_ON, ends, cx);
        });
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        match &mut self.state {
            State::Ended { read, .. } => *read = true,
            State::Asking { .. } => self.state = State::Idle,
            State::Idle | State::Going { .. } => {}
        }
        cx.emit(Closed);
        cx.notify();
    }

    fn render_on(
        &self,
        needs: Option<&Result<Needs, SharedString>>,
        cx: &mut Context<Self>,
    ) -> (Vec<Div>, AnyElement) {
        let colors = Colors::get(cx);
        let needs = match needs {
            Some(Err(why)) => {
                let not = main_button("leave-it", "Close", colors)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
                return (vec![told(Err(why), colors)], not.into_any_element());
            }
            Some(Ok(needs)) => Some(*needs),
            None => None,
        };
        let kept = self.room.is_some();
        let fetches = words::fetches(kept, needs.is_some_and(|needs| needs.kubectl));
        let looking = needs.is_none().then(|| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(colors.muted)
                .child(spinner(px(16.), colors.accent))
                .child("Looking at what this computer has already")
        });
        let mut groups = vec![
            div().child(text(words::ABOUT.to_owned())),
            group("What is downloaded", colors)
                .gap_3()
                .children(fetches.into_iter().map(text))
                .children(looking),
        ];
        if let Some(allowing) = needs.and_then(|needs| needs.allowing) {
            groups.push(
                group("Once, on this computer", colors)
                    .gap_3()
                    .children(allowing.text().into_iter().map(text)),
            );
        }
        groups.push(
            group("While it is on", colors)
                .gap_3()
                .children(words::while_on().into_iter().map(text)),
        );
        let go = main_button("turn-on", "Turn On", colors);
        let go = match needs {
            Some(needs) => go.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.begin(Work::On(needs), window, cx);
            })),
            None => go
                .opacity(0.4)
                .cursor_default()
                .tab_stop(false)
                .aria_label("Turn On, once hideCore has looked"),
        };
        let foot = self.foot(go, cx);
        (groups, foot)
    }

    fn render_off(&self, deletes: bool, cx: &mut Context<Self>) -> (Vec<Div>, AnyElement) {
        let colors = Colors::get(cx);
        let store = self.store.read(cx);
        let now = &store.snapshot().kubernetes;
        let about = match self.room {
            Some(room) => format!(
                "With its volumes and their files. That gives {} back, and cannot be undone.",
                Size(room.all())
            ),
            None => "With its volumes and their files. It cannot be undone.".to_owned(),
        };
        let also = switch(
            "delete-too",
            "Delete the cluster too",
            about,
            deletes,
            colors,
            |toggle| {
                toggle.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let State::Asking { deletes, .. } = &mut this.state {
                        *deletes = !*deletes;
                        cx.notify();
                    }
                }))
            },
        );
        let (said, goes) = if deletes {
            let goes = group("What goes", colors).child(text(sentence(&words::goes(self.room))));
            (words::before_delete_too(now), Some(goes))
        } else {
            (words::before_off(now), None)
        };
        let groups = [Some(div().child(text(said))), Some(also), goes];
        let go = if deletes {
            danger_button("turn-off", "Turn Off and Delete", colors)
        } else {
            main_button("turn-off", "Turn Off", colors)
        };
        let go = go.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            let work = if deletes { Work::Delete } else { Work::Off };
            this.begin(work, window, cx);
        }));
        (groups.into_iter().flatten().collect(), self.foot(go, cx))
    }

    fn render_delete(&self, cx: &mut Context<Self>) -> (Vec<Div>, AnyElement) {
        let colors = Colors::get(cx);
        let groups =
            vec![group("What goes", colors).child(text(sentence(&words::goes(self.room))))];
        let go = danger_button("delete-cluster", "Delete the Cluster", colors).on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| this.begin(Work::Delete, window, cx)),
        );
        (groups, self.foot(go, cx))
    }

    /// The button that does it, after the one that does not.
    fn foot(&self, go: impl IntoElement, cx: &mut Context<Self>) -> AnyElement {
        let not = button("leave-it", "Not Now", Colors::get(cx))
            .h(px(32.))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(not)
            .child(go)
            .into_any_element()
    }

    fn render_going(&self, what: &Going, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let Going::On(steps) = what else {
            let doing = self.line().map(|(text, _)| text).unwrap_or_default();
            let line = div()
                .id("doing")
                .role(Role::Status)
                .aria_label(doing.clone())
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(spinner(px(16.), colors.accent))
                .child(doing);
            return vec![div().child(line)];
        };
        let can_cancel = self.can_cancel();
        let about = match steps.title() {
            words::ALLOWING => {
                "Your password is asked for in a window of the system's. Then hideCore starts again."
            }
            words::KUBECTL_STEP => "The cluster is on already.",
            _ => {
                "You can go on with something else meanwhile. Cancel leaves Kubernetes off, and so \
                 does quitting the app."
            }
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
            Some(div().text_xs().text_color(colors.muted).child(about)),
            cancel,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn render_end(
        &self,
        what: Work,
        result: &Result<SharedString, SharedString>,
        cx: &mut Context<Self>,
    ) -> (Vec<Div>, AnyElement) {
        let colors = Colors::get(cx);
        let mut groups = vec![told(result.as_ref(), colors)];
        let left = match what {
            Work::Delete if result.is_ok() => words::given_by_root(),
            _ => Vec::new(),
        };
        if !left.is_empty() {
            let take = button("take-back", "Remove Them…", colors).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.begin(Work::TakeBack, window, cx),
            ));
            groups.push(
                group("Still on this computer", colors)
                    .gap_3()
                    .child(text(format!(
                        "What Kubernetes asked an administrator for: {}. It does no harm. \
                         Removing it asks for your password.",
                        left.join(" and ")
                    )))
                    .child(div().flex().child(take)),
            );
        }
        let close = cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx));
        let foot = if result.is_ok() {
            main_button("done", "Done", colors)
                .on_click(close)
                .into_any_element()
        } else {
            let again = main_button("try-again", "Try Again", colors).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| this.try_again(what, window, cx),
            ));
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    button("leave-it", "Close", colors)
                        .h(px(32.))
                        .on_click(close),
                )
                .child(again)
                .into_any_element()
        };
        (groups, foot)
    }

    /// Does again what failed. What this computer needs may be there by now.
    fn try_again(&mut self, what: Work, window: &mut Window, cx: &mut Context<Self>) {
        let Work::On(needs) = what else {
            return self.begin(what, window, cx);
        };
        let lacking = self.store.read(cx).snapshot().lacking.clone();
        match Allowing::of(&lacking) {
            // The password was asked for before, or hideCore says that it will be.
            Ok(allowing) if allowing.is_none() || allowing == needs.allowing => {
                self.begin(Work::On(Needs { allowing, ..needs }), window, cx);
            }
            _ => {
                self.ask(Ask::On, cx);
                self.focus(window, cx);
            }
        }
    }

    fn title(&self) -> &'static str {
        let ask = match &self.state {
            State::Asking { ask, .. } => *ask,
            State::Going {
                what: Going::On(_), ..
            }
            | State::Ended {
                what: Work::On(_), ..
            } => Ask::On,
            State::Ended {
                what: Work::Delete, ..
            } => Ask::Delete,
            State::Ended {
                what: Work::Off, ..
            } => Ask::Off,
            _ => return "Kubernetes",
        };
        ask.title()
    }
}

/// What turning it on needs here, by what the engine is `lacking`.
fn needs(lacking: &[String]) -> io::Result<Needs> {
    Ok(Needs {
        allowing: Allowing::of(lacking)?,
        kubectl: !has_kubectl(),
    })
}

/// Whether the user's terminals have a `kubectl`, or there is none to offer.
fn has_kubectl() -> bool {
    let Some(paths) = hidecore_core::paths::Paths::current() else {
        return true;
    };
    let home = paths.expand("~");
    hidecore_client::terminal::have(&paths.data_dir, &home, "kubectl")
}

/// Returns where it is if terminals do not find it by themselves.
fn fetch_kubectl(tell: &mut dyn FnMut(u64, u64)) -> io::Result<Option<PathBuf>> {
    let paths = hidecore_core::paths::Paths::current()
        .ok_or_else(|| io::Error::other("your home folder was not found"))?;
    let home = paths.expand("~");
    let found = hidecore_update::kubectl::offer(&paths.data_dir, &home, tell)?;
    let ours = hidecore_client::terminal::kubectl(&paths.data_dir);
    Ok(Some(ours).filter(|ours| found == Found::No && ours.exists()))
}

fn text(text: String) -> Div {
    div().text_sm().child(text)
}

/// What came of it, in a box of its color.
fn told(result: Result<&SharedString, &SharedString>, colors: Colors) -> Div {
    let (role, text, color) = match result {
        Ok(text) => (Role::Status, text, colors.good),
        Err(why) => (Role::Alert, why, colors.bad),
    };
    div().child(
        div()
            .id("came-of-it")
            .role(role)
            .aria_label(text.clone())
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(color.opacity(0.5))
            .bg(color.opacity(0.14))
            .text_sm()
            .child(text.clone()),
    )
}

impl Render for Kubernetes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let title = self.title();
        let (groups, foot) = match &self.state {
            State::Idle => (Vec::new(), None),
            State::Asking {
                ask,
                deletes,
                needs,
                ..
            } => {
                let (groups, foot) = match ask {
                    Ask::On => self.render_on(needs.as_ref(), cx),
                    Ask::Off => self.render_off(*deletes, cx),
                    Ask::Delete => self.render_delete(cx),
                };
                (groups, Some(foot))
            }
            State::Going { what, .. } => (self.render_going(what, cx), None),
            State::Ended { what, result, .. } => {
                let (groups, foot) = self.render_end(*what, result, cx);
                (groups, Some(foot))
            }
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
                            .id("kubernetes-title")
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(title)
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(scroll_bar::page("kubernetes", title, content).with(&self.scroll)),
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

/// How it is now, for the row in the settings.
fn how(now: &Now) -> String {
    if let Some(trouble) = &now.trouble {
        return sentence(trouble);
    }
    match &now.cluster.state {
        ClusterState::Failed { why } if now.wanted => {
            format!("It did not start: {}", sentence(why))
        }
        ClusterState::Off if !now.wanted => words::ABOUT.to_owned(),
        ClusterState::Off => "It starts with the engine.".to_owned(),
        // The engine has yet to say that it is off.
        _ if !now.wanted => "It is being turned off.".to_owned(),
        _ => format!("It is {}.", words::state(now)),
    }
}

impl Settings {
    /// Whether it is on, with the way to turn it on and off, and what is left of it.
    pub(super) fn kubernetes_rows(&self, cx: &mut Context<Self>) -> Vec<Div> {
        const TITLE: &str = "Kubernetes";
        let colors = Colors::get(cx);
        let snapshot = self.store.read(cx).snapshot();
        let (now, answers) = (snapshot.kubernetes.clone(), snapshot.engine.is_some());
        let page = self.kubernetes.read(cx);
        let room = page.room;
        if page.is_open() {
            let line = page.line().map(|(text, _)| text).unwrap_or_default();
            let show = button("show-kubernetes", "Show", colors).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.show_kubernetes(None, window, cx),
            ));
            return self.row(TITLE, &line, None, show, cx).into_iter().collect();
        }
        let failed = matches!(now.cluster.state, ClusterState::Failed { .. });
        // Somebody else turns it on.
        let turning = !now.wanted && now.cluster.state == ClusterState::Starting;
        let control = if !answers {
            div().into_any_element()
        } else if turning {
            spinner(px(16.), colors.accent).into_any_element()
        } else {
            let again = (failed && now.wanted).then(|| {
                button("start-kubernetes", "Try Again", colors).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.show_kubernetes(None, window, cx);
                        this.kubernetes.update(cx, |page, cx| {
                            let needs = Needs {
                                allowing: None,
                                kubectl: false,
                            };
                            page.try_again(Work::On(needs), window, cx);
                        });
                    },
                ))
            });
            let ask = if now.wanted { Ask::Off } else { Ask::On };
            // It turns only once it was asked and done.
            let turn = toggle("kubernetes", TITLE, now.wanted, colors).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| this.show_kubernetes(Some(ask), window, cx),
            ));
            div()
                .flex()
                .items_center()
                .gap_3()
                .children(again)
                .child(turn)
                .into_any_element()
        };
        let mut said = how(&now);
        if !answers {
            said.push_str(" hideCore has to run for it.");
        }
        let first = self.row(TITLE, &said, None, control, cx);
        let kept = room.filter(|_| !now.wanted && !turning).and_then(|room| {
            let delete = button("delete-kept", "Delete…", colors).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.show_kubernetes(Some(Ask::Delete), window, cx);
                },
            ));
            let text = format!(
                "It is off and kept, with its volumes. It takes {} on the disk.",
                Size(room.all())
            );
            self.row("The cluster", &text, None, delete, cx)
        });
        first.into_iter().chain(kept).collect()
    }

    /// Puts the page about it over the settings, with a question or what there is to see.
    pub(super) fn show_kubernetes(
        &mut self,
        ask: Option<Ask>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.over = Some(super::Over::Kubernetes);
        self.kubernetes.update(cx, |page, cx| {
            if let Some(ask) = ask {
                page.ask(ask, cx);
            }
            page.focus(window, cx);
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{KeyUpEvent, Keystroke, TestAppContext, VisualTestContext, WindowAppearance};
    use hidecore_client::live::Snapshot;
    use hidecore_core::kubernetes::{Cluster, DOWNLOADING, STARTING};

    use super::*;

    const NEEDS: Needs = Needs {
        allowing: None,
        kubectl: true,
    };

    /// The page with a question, of a cluster that is on or not.
    fn page(
        ask: Ask,
        wanted: bool,
        cx: &mut TestAppContext,
    ) -> (Entity<Kubernetes>, &mut VisualTestContext) {
        cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
        let store = cx.new(|cx| Store::for_a_test(snapshot(wanted), cx));
        let (page, cx) = cx.add_window_view(|window, cx| {
            shown::set(window, cx);
            let mut page = Kubernetes::new(store, cx);
            page.state = State::Asking {
                ask,
                deletes: false,
                needs: None,
                _looking: None,
            };
            page.focus(window, cx);
            page
        });
        cx.run_until_parked();
        (page, cx)
    }

    fn snapshot(wanted: bool) -> Snapshot {
        Snapshot {
            kubernetes: Now {
                wanted,
                cluster: Cluster {
                    pods: 2,
                    ..Cluster::default()
                },
                ..Now::default()
            },
            ..Snapshot::default()
        }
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

    /// What was begun, or ended.
    fn work(page: &Entity<Kubernetes>, cx: &mut VisualTestContext) -> Option<(Work, bool)> {
        cx.run_until_parked();
        page.read_with(cx, |page, _| match &page.state {
            State::Ended { what, result, .. } => Some((*what, result.is_ok())),
            _ => None,
        })
    }

    /// As if it were under way: a test has no daemon.
    fn going(page: &Entity<Kubernetes>, cx: &mut VisualTestContext) {
        page.update(cx, |page, cx| {
            page.state = State::Going {
                what: Going::On(Steps::new(words::steps(false, true))),
                _work: Task::ready(()),
            };
            page.tell(cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn nothing_begins_before_it_was_said_what(cx: &mut TestAppContext) {
        let (page, cx) = page(Ask::On, false, cx);
        let button = cx.debug_bounds("turn-on").expect("it shows");
        cx.simulate_click(button.center(), Default::default());
        assert_eq!(work(&page, cx), None);
        page.update(cx, |page, cx| page.found(Ok(NEEDS), cx));
        cx.run_until_parked();
        let button = cx.debug_bounds("turn-on").expect("it shows");
        cx.simulate_click(button.center(), Default::default());
        // Without a daemon it ends at once, and can be tried again.
        assert_eq!(work(&page, cx), Some((Work::On(NEEDS), false)));
        assert!(cx.debug_bounds("try-again").is_some());
    }

    #[gpui::test]
    fn what_this_computer_cannot_have_is_not_offered(cx: &mut TestAppContext) {
        let (page, cx) = page(Ask::On, false, cx);
        let why = io::Error::other("there is no cpuset");
        page.update(cx, |page, cx| page.found(Err(why), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("turn-on").is_none());
    }

    #[gpui::test]
    fn the_cluster_is_deleted_only_when_that_is_ticked(cx: &mut TestAppContext) {
        let (page, cx) = page(Ask::Off, true, cx);
        // Back, what scrolls and the tick.
        tab(3, cx);
        press("space", cx);
        // Not Now, and the button.
        tab(2, cx);
        press("enter", cx);
        assert_eq!(work(&page, cx).map(|(work, _)| work), Some(Work::Delete));
        // The next time it is not ticked.
        page.update(cx, |page, cx| page.ask(Ask::Off, cx));
        cx.update(|window, cx| page.update(cx, |page, cx| page.focus(window, cx)));
        cx.run_until_parked();
        tab(5, cx);
        press("enter", cx);
        assert_eq!(work(&page, cx).map(|(work, _)| work), Some(Work::Off));
    }

    #[gpui::test]
    fn it_goes_on_while_something_else_shows(cx: &mut TestAppContext) {
        let (page, cx) = page(Ask::On, false, cx);
        going(&page, cx);
        let hear = |step: &str, cx: &mut VisualTestContext| {
            page.update(cx, |page, cx| page.step(step, cx));
            cx.run_until_parked();
        };
        hear(DOWNLOADING, cx);
        cx.simulate_keystrokes("escape");
        page.read_with(cx, |page, cx| {
            let (line, _) = page.line().expect("it goes on");
            assert_eq!(line, "Turning Kubernetes on: downloading Kubernetes");
            assert!(page.is_open() && page.can_cancel());
            assert_eq!(page.store.read(cx).under_way(cx), [TURNING_ON]);
        });
        hear(STARTING, cx);
        // The cluster is on by then, and the keyboard is still in the page.
        cx.update(|window, cx| page.read(cx).cancel.clone().focus(window, cx));
        hear(words::KUBECTL_STEP, cx);
        page.read_with(cx, |page, _| assert!(!page.can_cancel()));
        cx.update(|window, cx| assert!(page.read(cx).focus.is_focused(window)));
        page.update(cx, |page, cx| {
            page.ended(Work::On(NEEDS), Ok("On.".to_owned()), cx);
        });
        page.read_with(cx, |page, cx| {
            assert_eq!(page.line(), Some(("On.".to_owned(), Tone::News)));
            assert!(page.store.read(cx).under_way(cx).is_empty());
        });
        cx.simulate_keystrokes("escape");
        page.read_with(cx, |page, _| assert!(page.line().is_none()));
    }

    #[gpui::test]
    fn cancel_gives_it_up(cx: &mut TestAppContext) {
        let (page, cx) = page(Ask::On, false, cx);
        going(&page, cx);
        // Back, what scrolls and Cancel.
        tab(3, cx);
        press("enter", cx);
        page.read_with(cx, |page, cx| {
            assert!(!page.is_open());
            assert!(page.store.read(cx).under_way(cx).is_empty());
        });
    }

    #[gpui::test]
    fn a_question_that_somebody_else_answered_goes(cx: &mut TestAppContext) {
        let (page, cx) = page(Ask::On, false, cx);
        let store = page.read_with(cx, |page, _| page.store.clone());
        store.update(cx, |store, cx| store.hear_for_a_test(snapshot(true), cx));
        cx.run_until_parked();
        page.read_with(cx, |page, _| assert!(matches!(page.state, State::Idle)));
    }

    #[test]
    fn how_it_is_shows_in_a_sentence() {
        let of = |wanted, state| {
            how(&Now {
                wanted,
                cluster: Cluster {
                    state,
                    ..Cluster::default()
                },
                ..Now::default()
            })
        };
        assert_eq!(of(true, ClusterState::Off), "It starts with the engine.");
        let why = "no room".to_owned();
        assert_eq!(of(false, ClusterState::On), "It is being turned off.");
        let failed = of(true, ClusterState::Failed { why });
        assert_eq!(failed, "It did not start: No room.");
        let mut paused = Now {
            wanted: true,
            ..Now::default()
        };
        (paused.cluster.state, paused.cluster.paused) = (ClusterState::On, true);
        assert_eq!(how(&paused), "It is paused until it is used.");
    }
}
