//! The view of every section that lists what Docker holds: a table that
//! sorts, filters and moves with the keyboard, what can be done to each
//! item, and a pane with one of them up close, which the window puts beside
//! it. A [`Kind`] says what is its
//! own about containers, images and the others.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyView, ClickEvent, Context, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent,
    PromptButton, PromptLevel, Render, SharedString, Subscription, Task, UniformListScrollHandle,
    Window, div, prelude::*, uniform_list,
};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::show::Mood;

use crate::engine;
use crate::icons::Icon;
use crate::pane::{Pane, PaneEvent};
use crate::scroll_bar;
use crate::shown;
use crate::store::Store;
use crate::table::{self, Width};
use crate::theme::Colors;
use crate::widgets::{dot, icon_button, problem_bar};

/// What the user can do to an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Shell,
    Start,
    Resume,
    Stop,
    Restart,
    Delete,
}

impl Verb {
    pub fn name(self) -> &'static str {
        match self {
            Self::Shell => "Open a shell in",
            Self::Start => "Start",
            Self::Resume => "Resume",
            Self::Stop => "Stop",
            Self::Restart => "Restart",
            Self::Delete => "Delete",
        }
    }

    /// While it is being done.
    pub fn doing(self) -> &'static str {
        match self {
            Self::Shell => "Opening a shell",
            Self::Start => "Starting",
            Self::Resume => "Resuming",
            Self::Stop => "Stopping",
            Self::Restart => "Restarting",
            Self::Delete => "Deleting",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Shell => Icon::Terminal,
            Self::Start | Self::Resume => Icon::Play,
            Self::Stop => Icon::Stop,
            Self::Restart => Icon::Restart,
            Self::Delete => Icon::Trash,
        }
    }
}

/// What a table shows in one place.
pub enum Cell {
    Text(String),
    /// Less important.
    Muted(String),
    /// The same, with the end the part to keep when it is cut.
    MutedEnd(String),
    State(String, Mood),
}

/// What is its own about one kind of item.
pub trait Kind: Sized + 'static {
    type Item: Clone + 'static;
    type Column: Copy + PartialEq + 'static;
    type Pane: Pane;

    /// In lower case and plural, such as `containers`.
    const NAME: &'static str;
    const COLUMNS: &'static [(Self::Column, &'static str, Width)];
    /// How many of the columns stay next to the open pane.
    const BESIDE: usize = 2;
    /// The most verbs an item can have at once.
    const VERBS: usize;
    /// Whether a shell is one of them. Beside the open pane, which has it
    /// too, the rows leave it out to make room for the names.
    const SHELL: bool = false;
    /// What to try when there are none.
    const HINT: &'static str;

    /// The items `filter` finds, in order.
    fn find(
        snapshot: &Snapshot,
        filter: &str,
        column: Self::Column,
        descending: bool,
    ) -> Vec<Self::Item>;
    fn id(item: &Self::Item) -> &str;
    fn name(item: &Self::Item) -> String;
    fn cell(item: &Self::Item, column: Self::Column, snapshot: &Snapshot, now: i64) -> Cell;
    fn verbs(item: &Self::Item) -> Vec<Verb>;
    fn action(verb: Verb, item: &Self::Item) -> Action;
    /// What to ask before deleting, and what is lost.
    fn question(item: &Self::Item) -> (String, String);

    /// Whether the list can be told, now. Those of Docker once it was asked.
    fn is_known(snapshot: &Snapshot) -> bool {
        snapshot.loaded
    }

    /// The user turned to the section.
    fn opened(_: &Store) {}

    /// The order at first, and whether it is turned around.
    fn order() -> (Self::Column, bool) {
        (Self::COLUMNS[0].0, false)
    }

    /// Whether what the table says changes with time alone, now.
    fn moves(_: &Snapshot) -> bool {
        false
    }

    fn get(snapshot: &Snapshot, id: &str) -> Option<Self::Item> {
        Self::find(snapshot, "", Self::COLUMNS[0].0, false)
            .into_iter()
            .find(|item| Self::id(item) == id)
    }
}

#[derive(Clone)]
pub enum ListEvent {
    /// To show a container in its own section.
    Container(String),
    /// To show a machine, by name.
    Machine(String),
    /// To show what is being made.
    New,
}

pub struct List<K: Kind> {
    store: Entity<Store>,
    filter: String,
    sort: (K::Column, bool),
    /// What the table shows.
    shown: Vec<K::Item>,
    selected: Option<String>,
    pane: Option<(Entity<K::Pane>, Subscription)>,
    /// Whether the window has something of its own beside the list.
    beside: bool,
    /// What is being made, by name: an item once it is there.
    new: Option<SharedString>,
    problem: Option<SharedString>,
    /// Draws the table again every second, while it moves.
    clock: Option<Task<()>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _news: Subscription,
}

impl<K: Kind> EventEmitter<ListEvent> for List<K> {}

impl<K: Kind> List<K> {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx));
        Self {
            store,
            filter: String::new(),
            sort: K::order(),
            shown: Vec::new(),
            selected: None,
            pane: None,
            beside: false,
            new: None,
            problem: None,
            clock: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            _news: news,
        }
    }

    /// The open item up close, for the window to put beside the list. `None`
    /// also while there is no list to show.
    pub fn pane(&self, cx: &gpui::App) -> Option<AnyView> {
        let (pane, _) = self.pane.as_ref()?;
        self.instead(cx).is_none().then(|| pane.clone().into())
    }

    /// What shows while there is no list to show.
    fn instead(&self, cx: &gpui::App) -> Option<gpui::AnyElement> {
        if K::is_known(self.store.read(cx).snapshot()) {
            return None;
        }
        engine::instead_of_list(&self.store, cx)
    }

    /// Makes room for something of the window's beside the list, in the place
    /// of the open item, or takes it back.
    pub fn make_room(&mut self, room: bool, cx: &mut Context<Self>) {
        self.beside = room;
        if room {
            self.selected = None;
            self.pane = None;
        }
        cx.notify();
    }

    /// What is being made has its own row until it is there.
    pub fn set_new(&mut self, name: Option<SharedString>, cx: &mut Context<Self>) {
        if self.new != name {
            self.new = name;
            cx.notify();
        }
    }

    /// Whether the list has only part of the width.
    fn is_narrow(&self) -> bool {
        self.beside || self.pane.is_some()
    }

    pub fn opened(&mut self, cx: &mut Context<Self>) {
        K::opened(self.store.read(cx));
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.filter = filter.to_owned();
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.store.read(cx).snapshot();
        let (column, descending) = self.sort;
        self.shown = K::find(snapshot, &self.filter, column, descending);
        // The pane stays while its item exists, found or not.
        if let Some(id) = &self.selected
            && K::is_known(snapshot)
            && K::get(snapshot, id).is_none()
        {
            self.selected = None;
            self.pane = None;
        }
        if !K::moves(snapshot) {
            self.clock = None;
        } else if self.clock.is_none() {
            self.clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            }));
        }
        cx.notify();
    }

    fn sort_by(&mut self, column: K::Column, cx: &mut Context<Self>) {
        let again = self.sort == (column, false);
        self.sort = (column, again);
        self.refresh(cx);
    }

    /// Shows an item up close.
    pub fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&id) {
            return;
        }
        match &self.pane {
            Some((pane, _)) => pane.update(cx, |pane, cx| pane.show(id.clone(), cx)),
            None => {
                let store = self.store.clone();
                let pane = cx.new(|cx| K::Pane::new(store, id.clone(), cx));
                let events = shown::subscribe(&pane, cx, Self::pane_asked);
                self.pane = Some((pane, events));
            }
        }
        if let Some(index) = self.shown.iter().position(|item| K::id(item) == id) {
            table::reveal(&self.scroll, index);
        }
        self.selected = Some(id);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn pane_asked(
        &mut self,
        _: &Entity<K::Pane>,
        event: &PaneEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PaneEvent::Close => self.close_pane(window, cx),
            PaneEvent::Do(verb) => {
                if let Some(id) = self.selected.clone() {
                    self.ask(*verb, &id, window, cx);
                }
            }
            PaneEvent::ShowContainer(id) => cx.emit(ListEvent::Container(id.clone())),
        }
    }

    fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        self.pane = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let index = self
            .shown
            .iter()
            .position(|item| self.selected.as_deref() == Some(K::id(item)));
        if let Some(index) = table::moved(event, index, self.shown.len()) {
            self.select(K::id(&self.shown[index]).to_owned(), window, cx);
        } else {
            match (event.keystroke.key.as_str(), self.selected.clone()) {
                ("escape", Some(_)) => self.close_pane(window, cx),
                ("delete" | "backspace", Some(id)) => self.ask(Verb::Delete, &id, window, cx),
                _ => return,
            }
        }
        cx.stop_propagation();
    }

    /// Does what was asked, after a question when it cannot be undone.
    fn ask(&mut self, verb: Verb, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = K::get(self.store.read(cx).snapshot(), id) else {
            return;
        };
        if self.store.read(cx).doing(K::NAME, id).is_some() || !K::verbs(&item).contains(&verb) {
            return;
        }
        if verb != Verb::Delete {
            self.act(verb, &item, cx);
            return;
        }
        let (question, lost) = K::question(&item);
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(&lost),
            &[PromptButton::ok("Delete"), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.act(Verb::Delete, &item, cx));
            }
        })
        .detach();
    }

    fn act(&mut self, verb: Verb, item: &K::Item, cx: &mut Context<Self>) {
        let (id, name) = (K::id(item).to_owned(), K::name(item));
        let done = self.store.update(cx, |store, cx| {
            store.act_on(K::NAME, id, verb, K::action(verb, item), cx)
        });
        self.problem = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    let verb = verb.name().to_lowercase();
                    this.problem = Some(format!("Could not {verb} {name}: {error}").into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn row(
        &self,
        index: usize,
        columns: &[(K::Column, &'static str, Width)],
        now: i64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<K> {
        let colors = Colors::get(cx);
        let snapshot = self.store.read(cx).snapshot();
        let item = &self.shown[index];
        let name = K::name(item);
        let id = K::id(item).to_owned();
        let busy = self.store.read(cx).doing(K::NAME, &id);
        let selected = self.selected.as_ref() == Some(&id);
        // What a screen reader says: the whole row.
        let mut label = Vec::new();
        let cells: Vec<_> = columns
            .iter()
            .enumerate()
            .map(|(place, &(column, _, width))| {
                let cell = table::cell(width);
                let mut content = K::cell(item, column, snapshot, now);
                // In the place of the state, or after the name.
                if let (Some(verb), Cell::State(..)) = (busy, &content) {
                    content = Cell::State(verb.doing().to_owned(), Mood::Going);
                } else if let (Some(verb), 0, Cell::Text(name)) = (busy, place, &content)
                    && !K::has_state()
                {
                    let text = format!("{name} ({})", verb.doing().to_lowercase());
                    content = Cell::State(text, Mood::Going);
                }
                match content {
                    Cell::Text(text) => {
                        label.push(text.clone());
                        cell.child(text)
                    }
                    Cell::Muted(text) => {
                        label.push(text.clone());
                        cell.text_color(colors.muted).child(text)
                    }
                    Cell::MutedEnd(text) => {
                        label.push(text.clone());
                        cell.text_ellipsis_start()
                            .text_color(colors.muted)
                            .child(text)
                    }
                    Cell::State(text, mood) => {
                        label.push(text.clone());
                        cell.flex()
                            .items_center()
                            .gap_2()
                            .child(dot(mood, colors))
                            .child(text)
                    }
                }
            })
            .collect();
        label.retain(|part| !part.is_empty());
        let verbs = if busy.is_some() {
            Vec::new()
        } else {
            let mut verbs = K::verbs(item);
            verbs.retain(|verb| *verb != Verb::Shell || !self.is_narrow());
            verbs
        };
        let buttons: Vec<_> = verbs
            .into_iter()
            .map(|verb| {
                let id = id.clone();
                let label = format!("{} {name}", verb.name());
                icon_button(verb.name(), verb.icon(), label, colors)
                    // The arrows reach the row, and its pane has them too.
                    .tab_stop(false)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.ask(verb, &id, window, cx);
                    }))
            })
            .collect();
        table::row(index, self.shown.len(), label.join(", "), selected, colors)
            .children(cells)
            .child(
                table::cell(K::actions(self.is_narrow()))
                    .pr_0()
                    .flex()
                    .justify_end()
                    .children(buttons),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.select(id.clone(), window, cx);
                window.focus(&this.focus, cx);
            }))
    }

    /// The row of what is being made, which opens how that goes.
    fn new_row(
        &self,
        name: &SharedString,
        columns: &[(K::Column, &'static str, Width)],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<K> {
        const DOING: &str = "Creating";
        let colors = Colors::get(cx);
        let count = self.shown.len();
        // Every cell of a row, for the columns to stay under their titles.
        let cells = columns.iter().enumerate().map(|(place, (_, _, width))| {
            let cell = table::cell(*width);
            match place {
                0 => cell.child(name.clone()),
                1 => cell
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(dot(Mood::Going, colors))
                    .child(DOING),
                _ => cell,
            }
        });
        table::row(count, count + 1, format!("{name}, {DOING}"), false, colors)
            .flex_none()
            .children(cells)
            .child(table::cell(K::actions(self.is_narrow())).pr_0())
            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ListEvent::New)))
    }

    fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement + use<K> {
        let colors = Colors::get(cx);
        // Next to the pane there is room for the essential.
        let columns: &'static [_] = if self.is_narrow() {
            &K::COLUMNS[..K::BESIDE]
        } else {
            K::COLUMNS
        };
        let headers: Vec<_> = columns
            .iter()
            .map(|&(column, title, width)| {
                let sorted = (self.sort.0 == column).then_some(self.sort.1);
                let press = cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.sort_by(column, cx);
                });
                table::header(title, width, sorted, colors, press)
            })
            .collect();
        let count = self.shown.len();
        let rows = uniform_list(
            K::NAME,
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |now| now.as_secs() as i64);
                range
                    // The list may have shrunk since it was laid out.
                    .filter(|index| *index < this.shown.len())
                    .map(|index| this.row(index, columns, now, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let rows = scroll_bar::list("rows", "Rows", &self.scroll, rows).without_keys();
        let empty = (count == 0 && self.new.is_none()).then(|| {
            if self.filter.trim().is_empty() {
                engine::message(format!("No {} yet", K::NAME), K::HINT, colors)
            } else {
                engine::message("Nothing found", "Nothing here matches the search.", colors)
            }
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                table::header_row(colors)
                    .children(headers)
                    .child(table::cell(K::actions(self.is_narrow())).pr_0()),
            )
            .children(
                self.new
                    .as_ref()
                    .map(|name| self.new_row(name, columns, cx)),
            )
            .child(
                table::body("table", K::NAME, count, &self.focus, colors)
                    .on_key_down(cx.listener(Self::on_key))
                    .map(|body| match empty {
                        Some(empty) => body.child(empty),
                        None => body.child(rows),
                    }),
            )
    }
}

/// What follows from the rest of a [`Kind`].
trait Derived: Kind {
    /// The width of the buttons.
    fn actions(beside_pane: bool) -> Width {
        let verbs = Self::VERBS - usize::from(Self::SHELL && beside_pane);
        Width::Fixed(verbs as f32 * 28. + 8.)
    }

    /// Whether a column tells its state, and so what is being done to it.
    fn has_state() -> bool {
        Self::VERBS > 1
    }
}

impl<K: Kind> Derived for K {}

impl<K: Kind> Render for List<K> {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let content = match self.instead(cx) {
            Some(instead) => instead,
            None => self.render_table(cx).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.problem.clone().map(|problem| {
                problem_bar(problem, colors).child(
                    icon_button("dismiss", Icon::Close, "Dismiss", colors).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.problem = None;
                            cx.notify();
                        },
                    )),
                )
            }))
            .child(div().flex_1().min_h_0().child(content))
    }
}
