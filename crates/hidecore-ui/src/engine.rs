//! What the app says about the engine itself: whether it runs, sleeps or is
//! missing, and how to wake it.

use gpui::{AnyElement, App, ClickEvent, Entity, SharedString, div, prelude::*, px};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::show::Mood;
use hidecore_core::model::EngineState;

use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{button, dot};

/// The engine's state in a word, and its mood.
fn state(snapshot: &Snapshot) -> (&'static str, Mood) {
    match snapshot.engine {
        None => ("Not running", Mood::Quiet),
        Some(EngineState::Stopped) => ("Asleep", Mood::Quiet),
        Some(EngineState::Starting) => ("Waking up", Mood::Waiting),
        Some(EngineState::Running) if snapshot.problem.is_some() => ("Trouble", Mood::Bad),
        Some(EngineState::Running) => ("Running", Mood::Good),
        Some(EngineState::Frozen) => ("Paused while idle", Mood::Quiet),
        Some(EngineState::Stopping) => ("Going to sleep", Mood::Waiting),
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
    let (text, mood) = state(snapshot);
    let asleep = snapshot.engine == Some(EngineState::Stopped);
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
    let (title, text, asleep) = match snapshot.engine {
        None => (
            "hideCore is not running",
            snapshot
                .problem
                .clone()
                .unwrap_or_else(|| "Start it with: hidecore start".to_owned()),
            false,
        ),
        // The lists stay as last seen.
        _ if snapshot.loaded => return None,
        Some(EngineState::Stopped | EngineState::Stopping) => (
            "hideCore is asleep",
            "It wakes up by itself when something uses Docker.".to_owned(),
            snapshot.engine == Some(EngineState::Stopped),
        ),
        Some(EngineState::Starting) => ("Waking up", "The Linux VM is starting.".to_owned(), false),
        Some(EngineState::Running | EngineState::Frozen) => (
            "Asking Docker",
            snapshot.problem.clone().unwrap_or_default(),
            false,
        ),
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

/// A title and a sentence in the middle of an empty place.
pub fn message(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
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
        .child(
            div()
                .text_base()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            div()
                .text_sm()
                .text_color(colors.muted)
                .text_center()
                .child(text.into()),
        )
}
