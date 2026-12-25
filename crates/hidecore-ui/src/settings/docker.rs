//! What the user would otherwise ask a terminal: where Docker commands go, the address
//! of Docker, sleep and waking up, and the logs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, PromptButton, PromptLevel, Window, div,
    prelude::*,
};
use hidecore_client::live::Action;
use hidecore_client::welcome::{self, Facts};
use hidecore_client::{context, show};
use hidecore_core::model::EngineState;
use hidecore_core::paths::Paths;

use super::Settings;
use crate::icons::{Icon, icon};
use crate::theme::Colors;
use crate::widgets::button;

/// How long the button says that the address was copied.
const COPIED: Duration = Duration::from_millis(1500);

/// What is known of this computer beside the configuration.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Known {
    facts: Facts,
    /// What a tool that knows no contexts has to be told.
    address: Option<String>,
    log: Option<PathBuf>,
}

impl Known {
    fn read(paths: &Paths, home: &Path) -> Self {
        let address = context::host(&context::docker_config(home), context::NAME);
        Self {
            facts: Facts::read(paths, home),
            address: address.ok().flatten(),
            log: Some(paths.daemon_log()).filter(|log| log.is_file()),
        }
    }
}

type How = fn(&Paths, &Path) -> std::io::Result<()>;

impl Settings {
    /// Looks at the computer again, away from the window, after it was changed by `how`.
    /// `failed` begins what is said of an error.
    pub(super) fn look(&mut self, how: Option<(&'static str, How)>, cx: &mut Context<Self>) {
        self.looking = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_spawn(async move {
                let (paths, home) = (Paths::current()?, std::env::home_dir()?);
                let changed = how.map(|(failed, how)| (failed, how(&paths, &home)));
                Some((changed, Known::read(&paths, &home)))
            });
            let Some((changed, known)) = read.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Some((failed, result)) = changed {
                    let failed = result.map_err(|error| format!("{failed}: {error}").into());
                    this.problem = failed.err();
                    cx.notify();
                }
                if this.known.as_ref() != Some(&known) {
                    this.known = Some(known);
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn docker(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(known) = &self.known else {
            return Vec::new();
        };
        let colors = Colors::get(cx);
        let facts = &known.facts;
        let change = |id, label, failed, how: How, cx: &mut Context<Self>| {
            let change =
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.look(Some((failed, how)), cx);
                };
            button(id, label, colors)
                .on_click(cx.listener(change))
                .into_any_element()
        };
        const SWITCH: &str = "Could not switch";
        let (text, control) = match (facts.in_use, facts.other) {
            (false, _) => (
                "The docker of your terminals goes to another engine now.",
                change("use", "Use hideCore", SWITCH, welcome::use_hidecore, cx),
            ),
            (true, true) => (
                "The docker of your terminals goes to hideCore.",
                change("use-other", "Switch Back", SWITCH, welcome::use_before, cx),
            ),
            (true, false) => (
                "The docker of your terminals goes to hideCore.",
                word("hideCore", colors),
            ),
        };
        let goes = self.row("Docker commands", text, None, control, cx);
        let missing = facts.add_to_path.as_ref().and_then(|_| {
            const FAILED: &str = "Could not add it";
            let add = change("add", "Add", FAILED, welcome::add_to_terminals, cx);
            const TEXT: &str = "Your terminals find no docker. hideCore brings one.";
            self.row("Docker in terminals", TEXT, None, add, cx)
        });
        let address = known.address.clone().and_then(|address| {
            let copy = button(
                "copy-address",
                if self.copied { "Copied" } else { "Copy" },
                colors,
            )
            .when(self.copied, |copy| {
                copy.child(icon(Icon::Check, gpui::px(12.), colors.text))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.copy(address.clone(), cx);
            }));
            self.row(
                "Docker's address",
                "For editors and other tools that ask where Docker is, as DOCKER_HOST does.",
                None,
                copy,
                cx,
            )
        });
        [goes, missing, address].into_iter().flatten().collect()
    }

    fn copy(&mut self, address: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(address));
        self.copied = true;
        cx.notify();
        self.copying = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = false;
                cx.notify();
            });
        }));
    }

    /// Sleep and waking up, now and not only once nothing uses it.
    pub(super) fn sleep_row(&self, cx: &mut Context<Self>) -> Option<Div> {
        let colors = Colors::get(cx);
        let store = self.store.read(cx);
        let state = store.snapshot().engine?;
        let is_away = store.snapshot().compacting;
        let (title, text, control) = match state {
            EngineState::Stopped if is_away => {
                let (state, _) = crate::engine::state(store.snapshot(), store.start());
                ("Sleep now", "In a moment.", word(state, colors))
            }
            EngineState::Running | EngineState::Frozen => (
                "Sleep now",
                "Gives its memory back at once. The next use of Docker starts it.",
                button("sleep", "Sleep", colors)
                    .on_click(cx.listener(Self::sleep))
                    .into_any_element(),
            ),
            EngineState::Stopped => (
                "Asleep",
                "The next use of Docker starts it.",
                button("wake", "Wake Up", colors)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.ask(Action::StartEngine, cx);
                    }))
                    .into_any_element(),
            ),
            EngineState::Starting | EngineState::Stopping => {
                let (state, _) = crate::engine::state(store.snapshot(), store.start());
                let title = "Sleep now";
                (title, "In a moment.", word(state, colors))
            }
        };
        self.row(title, text, None, control, cx)
    }

    /// Says what stops, if anything does, and asks first.
    fn sleep(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stops) = show::what_stops(self.store.read(cx).snapshot()) else {
            return self.ask(Action::StopEngine, cx);
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Put hideCore to sleep?",
            Some(&format!(
                "This stops {stops}. When it wakes up, Docker starts again the containers with a \
                 restart policy. Nothing in hideCore is deleted."
            )),
            &[PromptButton::ok("Sleep"), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.ask(Action::StopEngine, cx));
            }
        })
        .detach();
    }

    pub(super) fn ask(&mut self, action: Action, cx: &mut Context<Self>) {
        self.problem = None;
        let done = self.store.read(cx).act(action);
        cx.spawn(async move |this, cx| {
            let Err(error) = done.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.problem = Some(error.to_string().into());
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn logs_row(&self, cx: &mut Context<Self>) -> Option<Div> {
        let log = self.known.as_ref()?.log.clone()?;
        let show = button("show-logs", super::REVEAL, Colors::get(cx))
            .on_click(move |_, _, cx| cx.reveal_path(&log));
        self.row(
            "Logs",
            "What hideCore wrote down, and Linux in it. They help when you report a problem.",
            None,
            show,
            cx,
        )
    }
}

/// Where there is nothing to press.
fn word(text: &'static str, colors: Colors) -> AnyElement {
    let word = div().text_xs().text_color(colors.muted).child(text);
    word.into_any_element()
}
