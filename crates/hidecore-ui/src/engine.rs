//! What the app says about the engine itself: whether it runs, sleeps or is
//! missing, and how to wake it.

use gpui::{AnyElement, App, ClickEvent, Entity, SharedString, div, prelude::*, px};
use hidecore_client::live::{Action, Far, Snapshot};
use hidecore_client::remote::State;
use hidecore_client::show::{self, HOST, Mood};
use hidecore_core::disk::COMPACTING;
use hidecore_core::kubernetes::State as Cluster;
use hidecore_core::model::EngineState;
use hidecore_core::room::RoomLeft;

use crate::daemon::{self, Start};
use crate::pane;
use crate::scroll_bar;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{Tone, button, dot, late, spinner, strip};

/// The engine's state in a word, and its mood.
pub fn state(snapshot: &Snapshot, start: &Start) -> (&'static str, Mood) {
    if let Some(far) = &snapshot.far {
        return match far.connection {
            State::Connecting => ("Connecting", Mood::Going),
            State::Asking(_) => ("Waits for you", Mood::Waiting),
            State::Connected if snapshot.problem.is_some() => ("Trouble", Mood::Bad),
            State::Connected => ("Connected", Mood::Good),
            State::Away(_) => ("Out of reach", Mood::Waiting),
            State::Stuck(_) => ("Not connected", Mood::Bad),
        };
    }
    match snapshot.engine {
        None if *start == Start::Going => ("Starting", Mood::Going),
        None if matches!(start, Start::Failed(_)) => ("Could not start", Mood::Bad),
        None => ("Not running", Mood::Quiet),
        Some(EngineState::Stopped) if snapshot.compacting => ("Giving space back", Mood::Going),
        Some(EngineState::Stopped) => ("Asleep", Mood::Quiet),
        Some(EngineState::Starting) => ("Waking up", Mood::Going),
        Some(EngineState::Running) if snapshot.problem.is_some() => ("Trouble", Mood::Bad),
        Some(EngineState::Running) => ("Running", Mood::Good),
        Some(EngineState::Frozen) if snapshot.room == RoomLeft::None => {
            ("Waits for room", Mood::Waiting)
        }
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
    let far = snapshot.far.as_ref().map(|far| far.name.clone());
    let whose = far.clone().unwrap_or_else(|| "Engine".to_owned());
    div()
        .id("engine")
        .role(gpui::Role::Status)
        .aria_label(SharedString::from(format!("{whose}: {text}")))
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
                .min_w_0()
                .child(dot(mood, colors))
                .child(div().flex_none().child(text))
                // As much of the name as there is room for.
                .children(far.map(|name| {
                    let name = pane::elsewhere(&name, colors);
                    name.flex_initial().min_w_0()
                })),
        )
        .when(asleep, |footer| {
            footer.child(button("wake", "Wake", colors).on_click(wake(store)))
        })
}

/// What shows in the place of the pods and services while the cluster does not tell of any.
pub fn instead_of_cluster(store: &Entity<Store>, cx: &App) -> Option<AnyElement> {
    let colors = Colors::get(cx);
    let snapshot = store.read(cx).snapshot();
    if !matches!(
        snapshot.engine,
        Some(EngineState::Running | EngineState::Frozen)
    ) {
        // The lists of Docker stay as last seen, and these do not.
        let asleep = Snapshot {
            loaded: false,
            ..snapshot.clone()
        };
        return instead_of(&asleep, store, cx);
    }
    let cluster = &snapshot.kubernetes.cluster;
    let (title, text) = match (&cluster.state, &snapshot.cluster.problem) {
        (Cluster::Failed { why }, _) => (
            "Kubernetes did not start",
            format!("{} Settings can try again.", daemon::ended(why)),
        ),
        (Cluster::On, Some(problem)) => ("Kubernetes does not answer", problem.clone()),
        (Cluster::On, None) => return Some(waiting("Asking Kubernetes", "", colors)),
        (Cluster::Off | Cluster::Starting, _) => {
            return Some(waiting("Starting Kubernetes", "", colors));
        }
    };
    Some(message(title, text, colors).into_any_element())
}

/// What a list shows in its place when there is nothing to list because of
/// the engine. `None` when the list itself has the word.
pub fn instead_of_list(store: &Entity<Store>, cx: &App) -> Option<AnyElement> {
    instead_of(store.read(cx).snapshot(), store, cx)
}

fn instead_of(snapshot: &Snapshot, store: &Entity<Store>, cx: &App) -> Option<AnyElement> {
    let colors = Colors::get(cx);
    if let Some(far) = &snapshot.far {
        return not_there(store, far, cx);
    }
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

/// The same for another computer.
fn not_there(store: &Entity<Store>, far: &Far, cx: &App) -> Option<AnyElement> {
    let colors = Colors::get(cx);
    let snapshot = store.read(cx).snapshot();
    let name = &far.name;
    if let State::Asking(_) = &far.connection {
        // Its answer goes before the lists.
        let asked = store.read(cx).asked().cloned();
        let asked = asked.map(|asked| div().w_full().max_w(px(520.)).child(asked));
        let page = div().flex().justify_center().p_8().children(asked);
        return Some(scroll_bar::page("question", "Question", page).into_any_element());
    }
    if snapshot.loaded {
        // The lists stay as last seen, under a line that says so.
        return None;
    }
    let (title, text) = match &far.connection {
        State::Connecting | State::Asking(_) => {
            return Some(waiting(format!("Connecting to {name}"), "", colors));
        }
        State::Connected => match &snapshot.problem {
            None => return Some(waiting(format!("Asking Docker on {name}"), "", colors)),
            Some(problem) => (format!("Docker on {name} does not answer"), problem.clone()),
        },
        State::Away(why) => (format!("{name} is out of reach"), why.clone()),
        State::Stuck(why) => (
            format!("hideCore is not connected to {name}"),
            why.to_string(),
        ),
    };
    let text = div().max_w(px(520.)).child(text);
    let mut buttons = tries(store, far, colors);
    // Why no terminal opened.
    let problem = snapshot.problem.clone();
    let problem = problem.filter(|_| far.connection != State::Connected);
    let problem = problem.map(|why| div().text_sm().text_color(colors.bad).child(why));
    buttons.reverse();
    let words = message(title, "", colors);
    let words = words.child(text.text_sm().text_color(colors.muted).text_center());
    let words = words.child(div().flex().gap_2().children(buttons));
    Some(words.children(problem).into_any_element())
}

/// What the user can do about a connection that is not there.
fn tries(store: &Entity<Store>, far: &Far, colors: Colors) -> Vec<AnyElement> {
    let mut buttons = Vec::new();
    if let State::Stuck(why) = &far.connection
        && why.is_for_a_terminal()
    {
        let store = store.clone();
        let open = button("ssh-in-a-terminal", "Connect in a Terminal", colors);
        let open = open.on_click(move |_, _, cx| store.update(cx, Store::open_terminal));
        buttons.push(open.into_any_element());
    }
    if matches!(far.connection, State::Stuck(_) | State::Away(_)) {
        let store = store.clone();
        let again = button("try-again", "Try Now", colors);
        let again = again.on_click(move |_, _, cx| store.read(cx).try_again());
        buttons.push(again.into_any_element());
    }
    buttons
}

/// The line over a list of another computer that is as it was last seen.
pub fn lost(store: &Entity<Store>, cx: &App) -> Option<impl IntoElement + use<>> {
    let snapshot = store.read(cx).snapshot();
    let far = snapshot.far.as_ref()?;
    let seen = far.seen.filter(|_| snapshot.loaded)?;
    let colors = Colors::get(cx);
    let seen = show::ago(seen, pane::now());
    let why = match &far.connection {
        State::Connecting => "Connecting again.".to_owned(),
        // The question is under it, in the place of the list.
        State::Asking(_) => return None,
        State::Connected => return None,
        State::Away(why) => why.clone(),
        State::Stuck(why) => why.to_string(),
    };
    let text = format!("{}, last seen {seen}. {why}", far.name);
    let tone = match &far.connection {
        State::Stuck(_) => Tone::Failed,
        _ => Tone::News,
    };
    let line = strip("lost", text, tone, tries(store, far, colors), colors);
    let line = line.debug_selector(|| "lost".into());
    Some(line.border_t_0().border_b_1())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_still_for_room_is_not_idling() {
        let mut snapshot = Snapshot {
            engine: Some(EngineState::Frozen),
            ..Snapshot::default()
        };
        let said = |snapshot: &Snapshot| state(snapshot, &Start::default()).0;
        assert_eq!(said(&snapshot), "Paused while idle");
        snapshot.room = RoomLeft::None;
        assert_eq!(said(&snapshot), "Waits for room");
    }
}
