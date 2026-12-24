//! A page in a window that only a test sees: its list with what is beside it, the mouse
//! and the keyboard. There is no engine: what Docker is asked for fails.

use std::time::{Duration, Instant};

use gpui::{
    Context, Entity, IntoElement, Modifiers, MouseButton, Pixels, Point, Render, Subscription,
    TestAppContext, VisualTestContext, Window, WindowAppearance, div, point, prelude::*, px, size,
};
use hidecore_client::live::{Far, Snapshot};
use hidecore_client::remote::State;

use crate::list::{self, Kind, List, ListEvent, Page};
use crate::store::Store;
use crate::table;
use crate::theme::Colors;
use crate::{menu, shown, text_field};

pub struct Trial<K: Kind> {
    pub list: Entity<List<K>>,
    pub store: Entity<Store>,
    /// What the list asked the window for.
    pub told: Vec<ListEvent>,
    _events: [Subscription; 2],
}

impl<K: Kind> Render for Trial<K> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (list, beside) = self.list.views(cx);
        div()
            .size_full()
            .flex()
            .child(div().flex_1().min_w_0().h_full().child(list))
            .children(beside.map(|beside| div().w(px(420.)).h_full().child(beside)))
    }
}

pub fn open<K: Kind>(
    snapshot: Snapshot,
    cx: &mut TestAppContext,
) -> (Entity<Trial<K>>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.set_global(Colors::of(WindowAppearance::Dark));
        menu::bind_keys(cx);
        list::bind_keys(cx);
        text_field::bind_keys(cx);
    });
    // Work is on threads of its own.
    cx.executor().allow_parking();
    let store = cx.new(|cx| Store::for_a_test(Snapshot::default(), cx));
    let (trial, cx) = cx.add_window_view(|window, cx| {
        shown::set(window, cx);
        let list = cx.new(|cx| List::new(store.clone(), cx));
        Trial {
            _events: [
                cx.subscribe(&list, |this: &mut Trial<K>, _, event: &ListEvent, _| {
                    this.told.push(event.clone());
                }),
                cx.observe(&list, |_, _, cx| cx.notify()),
            ],
            list,
            store: store.clone(),
            told: Vec::new(),
        }
    });
    trial.update(cx, |trial, cx| trial.list.set_on_screen(true, cx));
    store.update(cx, |store, cx| store.hear_for_a_test(snapshot, cx));
    cx.simulate_resize(size(px(900.), px(900.)));
    cx.run_until_parked();
    (trial, cx)
}

/// Turns the page into the one of another computer, `nas`.
pub fn go_far<K: Kind>(trial: &Entity<Trial<K>>, cx: &mut VisualTestContext) {
    let store = trial.read_with(cx, |trial, _| trial.store.clone());
    store.update(cx, |store, cx| {
        let far = Some(Far {
            name: "nas".into(),
            connection: State::Connected,
            seen: None,
        });
        let now = Snapshot {
            far,
            ..store.snapshot().clone()
        };
        store.hear_for_a_test(now, cx);
    });
    cx.run_until_parked();
}

/// What the menu of an item offers.
pub fn menu_of<K: Kind>(
    list: &Entity<List<K>>,
    id: &str,
    cx: &mut VisualTestContext,
) -> Vec<String> {
    list.update_in(cx, |list, window, cx| {
        list.menu_for_a_test(vec![id.to_owned()], window, cx)
    })
}

/// The middle of a row, counted from 0.
pub fn row(index: usize) -> Point<Pixels> {
    point(px(60.), px(31. + (index as f32 + 0.5) * table::ROW_HEIGHT))
}

pub fn press(at: Point<Pixels>, button: MouseButton, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(at, button, Modifiers::default());
    cx.simulate_mouse_up(at, button, Modifiers::default());
    cx.run_until_parked();
}

/// Presses what has this name for tests, such as `menu: Copy Name`.
pub fn choose(name: &'static str, cx: &mut VisualTestContext) {
    let Some(bounds) = cx.debug_bounds(name) else {
        panic!("{name} is not there");
    };
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    press(bounds.center(), MouseButton::Left, cx);
}

/// Answers the question that is asked now, which has to say `text`.
pub fn answer(text: &str, with: &str, cx: &mut VisualTestContext) {
    let (question, more) = cx.pending_prompt().expect("a question");
    let all = format!("{question} {more}");
    assert!(all.contains(text), "{all}");
    cx.simulate_prompt_answer(with);
    cx.run_until_parked();
}

/// The work of the page that began last, once it is over, in a line: it failed, as there
/// is no engine.
pub fn failed<K: Kind>(trial: &Entity<Trial<K>>, cx: &mut VisualTestContext) -> Option<String> {
    let store = trial.read_with(cx, |trial, _| trial.store.clone());
    let work = store.read_with(cx, |store, _| store.works(K::NAME).last().cloned())?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !work.read_with(cx, |work, _| work.is_over()) {
        assert!(Instant::now() < deadline, "it never ended");
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
    let line = work.read_with(cx, |work, _| work.line().map(|(line, _)| line));
    work.update(cx, |work, cx| work.dismiss(cx));
    cx.run_until_parked();
    line
}
