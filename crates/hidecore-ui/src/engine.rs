//! What the app says about the engine itself: whether it runs, sleeps or is
//! missing, and how to wake it.

use gpui::{AnyElement, App, ClickEvent, Entity, SharedString, div, prelude::*, px};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::show::{HOST, Mood};
use hidecore_core::disk::COMPACTING;
use hidecore_core::model::EngineState;

use crate::daemon::{self, Start};
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{button, dot, late, spinner};

/// The engine's state in a word, and its mood.
pub fn state(snapshot: &Snapshot, start: &Start) -> (&'static str, Mood) {
    match snapshot.engine {
        None if *start == Start::Going => ("Starting", Mood::Going),
        None if matches!(start, Start::Failed(_)) => ("Could not start", Mood::Bad),
        None => ("Not running", Mood::Quiet),
        Some(EngineState::Stopped) if snapshot.compacting => ("Giving space back", Mood::Going),
        Some(EngineState::Stopped) => ("Asleep", Mood::Quiet),
        Some(EngineState::Starting) => ("Waking up", Mood::Going),
        Some(EngineState::Running) if snapshot.problem.is_some() => ("Trouble", Mood::Bad),
        Some(EngineState::Running) => ("Running", Mood::Good),
        Some(EngineState::Frozen) => ("Paused while idle", Mood::Quiet),
        Some(EngineState::Stopping) => ("Going to sleep", Mood::Going),
    }
}

fn wake(store: &Entity<Store>) -> impl Fn(&ClickEvent, &mut gpui::Window, &mut App) + 'static {
    let store = store.clone();
    move |_, _, cx| {
        let started = store.read(cx).act(Action::StartEngine);
        // What comes of it shows in the engine's state.
        cx.spawn(async move |_| {
            if let Err(error) = started.await {
                log::error!("could not wake the engine: {error}");
            }
        })
        .detach();
    }
}

/// The line at the foot of the sidebar.
pub fn footer(store: &Entity<Store>, cx: &App) -> impl IntoElement + use<> {
    let colors = Colors::get(cx);
    let snapshot = store.read(cx).snapshot();
    let (text, mood) = state(snapshot, store.read(cx).start());
    let asleep = snapshot.engine == Some(EngineState::Stopped) && !snapshot.compacting;
    div()
        .id("engine")
        .role(gpui::Role::Status)
        .aria_label(SharedString::from(format!("Engine: {text}")))
        .flex()
        .items_center()
        .justify_between()
        .h(px(48.))
        .px_4()
        .border_t_1()
        .border_color(colors.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(colors.muted)
                .child(dot(mood, colors))
                .child(text),
        )
        .when(asleep, |footer| {
            footer.child(button("wake", "Wake", colors).on_click(wake(store)))
        })
}

/// What a list shows in its place when there is nothing to list because of
/// the engine. `None` when the list itself has the word.
pub fn instead_of_list(store: &Entity<Store>, cx: &App) -> Option<AnyElement> {
    let colors = Colors::get(cx);
    let snapshot = store.read(cx).snapshot();
    if snapshot.engine.is_none() {
        return Some(not_running(store, cx));
    }
    let (title, text, asleep) = match snapshot.engine {
        // The lists stay as last seen.
        _ if snapshot.loaded => return None,
        Some(EngineState::Stopped) if snapshot.compacting => {
            let text = format!("{COMPACTING}.");
            return Some(waiting("Giving space back", text, colors));
        }
        None | Some(EngineState::Stopped | EngineState::Stopping) => (
            "hideCore is asleep",
            "It wakes up by itself when something uses Docker.".to_owned(),
            snapshot.engine == Some(EngineState::Stopped),
        ),
        Some(EngineState::Starting) => {
            let text = match &snapshot.problem {
                Some(waits) => waits.clone(),
                None => format!("The {HOST} is starting."),
            };
            return Some(waiting("Waking up", text, colors));
        }
        Some(EngineState::Running | EngineState::Frozen) => match &snapshot.problem {
            None => return Some(waiting("Asking Docker", "", colors)),
            Some(problem) => ("Docker does not answer", problem.clone(), false),
        },
    };
    let message = message(title, text, colors);
    Some(
        message
            .when(asleep, |message| {
                message.child(button("wake-now", "Wake It Now", colors).on_click(wake(store)))
            })
            .into_any_element(),
    )
}

/// Without a daemon: it starts, or could not and why, or waits to be asked.
fn not_running(store: &Entity<Store>, cx: &App) -> AnyElement {
    let colors = Colors::get(cx);
    let (title, text) = match store.read(cx).start() {
        Start::Going => {
            return waiting(
                "Starting hideCore",
                if cfg!(target_os = "macos") {
                    "The first time, macOS may ask what it is allowed to do."
                } else if daemon::may_ask() {
                    daemon::PASSWORD
                } else {
                    "The first time takes a little longer."
                },
                colors,
            );
        }
        Start::Failed(problem) => ("hideCore could not start", problem.text.clone()),
        Start::NotAsked => {
            let problem = store.read(cx).snapshot().problem.clone();
            ("hideCore is not running", problem.unwrap_or_default())
        }
    };
    if daemon::command().is_none() {
        return message(title, "Start it with: hidecore start", colors).into_any_element();
    }
    let store = store.clone();
    message(title, text, colors)
        .child(
            button("start", "Start hideCore", colors)
                .on_click(move |_, _, cx| store.update(cx, Store::start_daemon)),
        )
        .into_any_element()
}

/// As [`message`], while something is awaited.
pub fn waiting(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    colors: Colors,
) -> AnyElement {
    let turning = div().pb_2().child(spinner(px(28.), colors.accent));
    late(told(Some(turning), title.into(), text.into(), colors)).into_any_element()
}

/// A title and a sentence in the middle of an empty place.
pub fn message(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    colors: Colors,
) -> gpui::Div {
    told(None, title.into(), text.into(), colors)
}

fn told(
    over: Option<gpui::Div>,
    title: SharedString,
    text: SharedString,
    colors: Colors,
) -> gpui::Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .p_8()
        .children(over)
        .child(
            div()
                .text_base()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .text_sm()
                .text_color(colors.muted)
                .text_center()
                .child(text),
        )
}
