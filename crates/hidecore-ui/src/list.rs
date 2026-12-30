//! The view of every section that lists what Docker holds: a table that
//! sorts, filters and moves with the keyboard, what can be done to each
//! item, and a pane with one of them up close, which the window puts beside
//! it. A [`Kind`] says what is its own about containers, images and the others.
//!
//! What can be done to an item is one list, [`Kind::verbs`]: the buttons of its
//! row and its pane, its menu and the keyboard all take it from there.

mod beside;
mod doing;
#[cfg(test)]
mod tests;

use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyView, App, ClickEvent, ClipboardItem, Context, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable, IntoElement, KeyBinding, KeyDownEvent, Modifiers, MouseButton,
    MouseDownEvent, Pixels, Point, PromptButton, PromptLevel, Render, SharedString, Subscription,
    Task, UniformListScrollHandle, Window, div, point, prelude::*, px, uniform_list,
};
use hidecore_client::live::Snapshot;
use hidecore_client::show::Mood;

use self::beside::Beside;
pub use self::beside::{Line, Page};
use self::doing::OpenMenu;
use crate::SelectAll;
use crate::chosen::Chosen;
use crate::engine;
use crate::extra::{self, Extra, Offer};
use crate::form::{Form, FormEvent};
use crate::icons::Icon;
use crate::menu::Menu;
use crate::pane::{Pane, PaneEvent};
use crate::scroll_bar;
use crate::shown;
use crate::store::{Deed, InSight, Store};
use crate::table::{self, Width};
use crate::theme::Colors;
use crate::unused::{Leftovers, UnusedPane};
use crate::widgets::{Tone, button, dot, icon_button, main_button, problem_bar};
use crate::work::{Work, WorkEvent};

const KEY_CONTEXT: &str = "List";

/// The keys that do the same as an entry of the menu, as it shows them.
const COPY_KEYS: &str = if cfg!(target_os = "macos") {
    "⌘C"
} else {
    "Ctrl+C"
};
const DELETE_KEYS: &str = if cfg!(target_os = "macos") {
    "⌫"
} else {
    "Del"
};

/// The ones the app's own menu shows too.
pub fn bind_keys(cx: &mut App) {
    let list = Some(KEY_CONTEXT);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-c", crate::Copy, list),
            KeyBinding::new("cmd-a", SelectAll, list),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-c", crate::Copy, list),
            KeyBinding::new("ctrl-a", SelectAll, list),
        ]);
    }
}

/// What the user can do to an item. With several chosen they are in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verb {
    Shell,
    /// Opens the window that has the screen of a whole computer.
    Screen,
    Start,
    Resume,
    Stop,
    Restart,
    /// A device that is plugged in goes to Linux.
    Give,
    TakeBack,
    Delete,
}

impl Verb {
    pub fn name(self) -> &'static str {
        match self {
            Self::Shell => "Open a shell in",
            Self::Screen => "Open the screen of",
            Self::Start => "Start",
            Self::Resume => "Resume",
            Self::Stop => "Stop",
            Self::Restart => "Restart",
            Self::Give => "Give Linux",
            Self::TakeBack => "Take back",
            Self::Delete => "Delete",
        }
    }

    /// In a menu.
    pub fn label(self) -> &'static str {
        match self {
            Self::Shell => "Open a Shell",
            Self::Screen => "Open Its Screen",
            Self::Give => "Give to Linux",
            Self::TakeBack => "Take Back",
            Self::Delete => "Delete…",
            _ => self.name(),
        }
    }

    /// The keys for it while an item is chosen.
    pub fn keys(self) -> Option<&'static str> {
        (self == Self::Delete).then_some(DELETE_KEYS)
    }

    /// Whether it loses something, so that [`Kind::question`] comes first.
    pub fn asks(self) -> bool {
        self == Self::Delete
    }

    /// Whether it makes sense for several items at once.
    pub fn is_for_several(self) -> bool {
        !matches!(self, Self::Shell | Self::Screen)
    }

    /// While it is being done.
    pub fn doing(self) -> &'static str {
        match self {
            Self::Shell => "Opening a shell",
            Self::Screen => "Opening its screen",
            Self::Start => "Starting",
            Self::Resume => "Resuming",
            Self::Stop => "Stopping",
            Self::Restart => "Restarting",
            Self::Give => "Giving",
            Self::TakeBack => "Taking back",
            Self::Delete => "Deleting",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Shell => Icon::Terminal,
            Self::Screen => Icon::Screen,
            Self::Start | Self::Resume => Icon::Play,
            Self::Stop => Icon::Stop,
            Self::Restart => Icon::Restart,
            Self::Give => Icon::Plus,
            Self::TakeBack => Icon::Minus,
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
    /// Makes one.
    type Form: Form;

    /// In lower case and plural, such as `containers`.
    const NAME: &'static str;
    const COLUMNS: &'static [(Self::Column, &'static str, Width)];
    /// The one that is not read from another computer, where that would cost too much.
    const ONLY_HERE: Option<Self::Column> = None;
    /// How many of the columns stay next to the open pane.
    const BESIDE: usize = 2;
    /// What its **+** says, such as `New Network`. Nothing for a page that makes none.
    const MAKES: &'static str = "";
    /// Whether one can be made on another computer, with nothing of this one.
    const ELSEWHERE: bool = false;
    /// What is said of those that nothing uses, for a page that can delete them together.
    const UNUSED: Option<&'static Leftovers> = None;
    /// The most verbs an item can have at once.
    const VERBS: usize;
    /// Whether a shell is one of them. Beside the open pane, which has it
    /// too, the rows leave it out to make room for the names.
    const SHELL: bool = false;
    /// What to try when there are none.
    const HINT: &'static str;

    /// Why the engine of another computer does not tell of any, if it never does.
    fn untold(_: &Snapshot) -> Option<&'static str> {
        None
    }

    /// Why some of them may be missing, if something is wrong.
    fn missing(_: &Snapshot) -> Option<String> {
        None
    }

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
    /// What can be done to it now: a button each, and a line of its menu.
    fn verbs(item: &Self::Item) -> Vec<Verb>;
    /// What cannot be done to it now, and why, such as `it runs`. The menu says so
    /// where it would be.
    fn refused(_: &Self::Item) -> Vec<(Verb, &'static str)> {
        Vec::new()
    }
    /// What its menu has after the verbs. Copying the name and the ID comes by itself.
    fn extras(_: &Self::Item, _: &Snapshot) -> Vec<Extra> {
        Vec::new()
    }
    /// What can be done on the page besides, to none of its items: a button each under the
    /// table, and a line of the menu beside the rows.
    fn of_page() -> Vec<Offer> {
        Vec::new()
    }
    fn action(verb: Verb, item: &Self::Item) -> Deed;
    /// What to ask before a verb that [asks](Verb::asks), and what is lost.
    fn question(verb: Verb, item: &Self::Item) -> (String, String);
    /// The form that takes the place of the question about one item, where there is more to
    /// say than yes.
    fn asks_in(_: Verb, _: &Self::Item) -> Option<Offer> {
        None
    }
    /// What is lost with several at once, after their names.
    fn lost(verb: Verb, items: &[Self::Item]) -> String;

    /// Whether the list can be told, now. Those of Docker once it was asked.
    fn is_known(snapshot: &Snapshot) -> bool {
        snapshot.loaded
    }
    /// What shows while there is no list to show.
    fn instead(store: &Entity<Store>, cx: &App) -> Option<gpui::AnyElement> {
        engine::instead_of_list(store, cx)
    }
    /// How many there are, when that is more than the list has.
    fn all(_: &Snapshot) -> Option<usize> {
        None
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
    /// To show a pod of this computer's cluster, by its ID.
    Pod(String),
    /// To show a machine, by name.
    Machine(String),
    /// To show an image, by its ID.
    Image(String),
    /// To run an image, by its name: the form for it.
    Run(String),
    /// To show a project, by name.
    Project(String),
}

pub struct List<K: Kind> {
    pub store: Entity<Store>,
    filter: String,
    sort: (K::Column, bool),
    /// What the table shows.
    shown: Vec<K::Item>,
    /// The rows that are chosen. One alone is up close beside the list.
    chosen: Chosen,
    beside: Option<Beside<K>>,
    /// The item that is up close.
    open: Option<String>,
    /// What makes one, while it is open or making.
    form: Option<(Entity<K::Form>, [Subscription; 2])>,
    /// What was made, to be opened once Docker has told of it.
    awaited: Option<String>,
    /// Whether its section shows.
    on_screen: bool,
    problem: Option<SharedString>,
    /// How many of those things are being done that a problem may come of.
    begun: usize,
    menu: Option<OpenMenu>,
    /// Draws the table again every second, while it moves.
    clock: Option<Task<()>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _news: [Subscription; 2],
}

impl<K: Kind> EventEmitter<ListEvent> for List<K> {}

impl<K: Kind> List<K> {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx));
        let begun = cx.subscribe(&store, |this: &mut Self, _, InSight(kind, work), cx| {
            if *kind == K::NAME {
                this.show_work(work.clone(), cx);
            }
        });
        let mut this = Self {
            store,
            filter: String::new(),
            sort: K::order(),
            shown: Vec::new(),
            chosen: Chosen::default(),
            beside: None,
            open: None,
            form: None,
            awaited: None,
            on_screen: false,
            problem: None,
            begun: 0,
            menu: None,
            clock: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            _news: [news, begun],
        };
        // There may be no more news for long: the window of an app that came at login is
        // made when everything is known.
        this.refresh(cx);
        this
    }

    /// What shows while there is no list to show.
    fn instead(&self, cx: &gpui::App) -> Option<gpui::AnyElement> {
        let snapshot = self.store.read(cx).snapshot();
        if snapshot.far.is_none() && K::is_known(snapshot) {
            return None;
        }
        K::instead(&self.store, cx)
    }

    /// Whether it is of another computer.
    fn is_far(&self, cx: &App) -> bool {
        self.store.read(cx).elsewhere().is_some()
    }

    /// Whether the page can make one now.
    fn can_make(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        !K::MAKES.is_empty() && (store.elsewhere().is_none() || K::ELSEWHERE && store.can_act())
    }

    /// What can be done to an item now.
    fn verbs(&self, item: &K::Item, cx: &App) -> Vec<Verb> {
        match self.store.read(cx).can_act() {
            true => K::verbs(item),
            false => Vec::new(),
        }
    }

    /// What else its menu offers.
    fn extras(&self, item: &K::Item, cx: &App) -> Vec<Extra> {
        self.there_is(K::extras(item, self.store.read(cx).snapshot()), cx)
    }

    /// What can be done on the page besides.
    fn of_page(&self, cx: &App) -> Vec<Offer> {
        let offers = K::of_page().into_iter().map(Extra::Item).collect();
        let offers = self.there_is(offers, cx).into_iter();
        let offers = offers.filter_map(|extra| match extra {
            Extra::Item(offer) => Some(offer),
            Extra::Rule => None,
        });
        offers.collect()
    }

    /// Those of `extras` that there are on the computer it is of.
    fn there_is(&self, extras: Vec<Extra>, cx: &App) -> Vec<Extra> {
        match self.is_far(cx) {
            true => extra::elsewhere(extras, self.store.read(cx).can_act()),
            false => extras,
        }
    }

    /// Whether the list has only part of the width.
    fn is_narrow(&self) -> bool {
        self.beside.is_some()
    }

    /// Its section shows, or does no longer.
    pub fn set_on_screen(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        self.on_screen = on_screen;
        if on_screen {
            // Sizes take a server long: Docker reads every file for them.
            if !self.is_far(cx) {
                K::opened(self.store.read(cx));
            }
        } else {
            self.menu = None;
        }
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.filter = filter.to_owned();
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.store.read(cx).snapshot();
        let (column, descending) = self.sort;
        self.shown = K::find(snapshot, &self.filter, column, descending);
        // One stays while it exists, found or not. Of several only those in sight do:
        // what is done to them must not reach one that nobody sees.
        if self.chosen.is_several() {
            let (shown, before) = (&self.shown, self.chosen.ids().len());
            self.chosen
                .keep(|id| shown.iter().any(|item| K::id(item) == id));
            if self.chosen.ids().len() != before {
                self.show_chosen(cx);
            }
        } else if let Some(id) = self.chosen.one()
            && K::is_known(snapshot)
            && K::get(snapshot, id).is_none()
        {
            self.put_beside(None, cx);
        }
        self.open_awaited(cx);
        let snapshot = self.store.read(cx).snapshot();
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

    /// Chooses an item, and shows it up close.
    pub fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.awaited = None;
        self.chosen.only(&id);
        self.show_chosen(cx);
        window.focus(&self.focus, cx);
    }

    /// Goes by what is chosen now: the row in sight, and one alone up close. Several have
    /// their buttons under the table.
    fn show_chosen(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let at = self.chosen.at();
        let at = at.and_then(|id| self.shown.iter().position(|item| K::id(item) == id));
        if let Some(index) = at {
            table::reveal(&self.scroll, index);
        }
        let Some(id) = self.chosen.one().cloned() else {
            // A form or work under way is about none of them.
            self.beside
                .take_if(|beside| matches!(beside, Beside::Item { .. }));
            self.open = None;
            return;
        };
        if self.open.as_ref() == Some(&id) {
            return;
        }
        match &self.beside {
            Some(Beside::Item { pane, .. }) => {
                pane.update(cx, |pane, cx| pane.show(id.clone(), cx))
            }
            _ => {
                let store = self.store.clone();
                let pane = cx.new(|cx| K::Pane::new(store, id.clone(), cx));
                let events = shown::subscribe(&pane, cx, Self::pane_asked);
                self.beside = Some(Beside::Item {
                    pane,
                    _events: events,
                });
            }
        }
        self.open = Some(id);
    }

    /// Chooses a row as it was pressed: alone, one more or one less, or all up to it.
    fn press(&mut self, id: &str, held: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        if held.shift {
            self.choose_through(id);
        } else if held.secondary(cx) {
            self.chosen.toggle(id);
        } else {
            return self.select(id.to_owned(), window, cx);
        }
        self.awaited = None;
        self.show_chosen(cx);
        window.focus(&self.focus, cx);
    }

    fn choose_through(&mut self, id: &str) {
        let rows: Vec<_> = self.shown.iter().map(K::id).collect();
        self.chosen.through(id, &rows);
    }

    fn choose_all(&mut self, cx: &mut Context<Self>) {
        let rows: Vec<_> = self.shown.iter().map(K::id).collect();
        self.chosen.all(&rows);
        self.show_chosen(cx);
    }

    fn choose_none(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen.clear();
        self.show_chosen(cx);
        window.focus(&self.focus, cx);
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
                if let Some(id) = self.chosen.one().cloned() {
                    self.ask(*verb, &[id], window, cx);
                }
            }
            PaneEvent::ShowContainer(id) => cx.emit(ListEvent::Container(id.clone())),
            PaneEvent::Edit(edit) => {
                let form = edit(&self.store, window, cx);
                self.show_edit(form, cx);
            }
        }
    }

    fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.put_beside(None, cx);
        window.focus(&self.focus, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mut shown = self.shown.iter();
        let index = shown.position(|item| self.chosen.at() == Some(K::id(item)));
        // Shift takes along what the keys go over.
        let shift = event.keystroke.modifiers.shift;
        let mut plain = event.clone();
        plain.keystroke.modifiers.shift = false;
        if let Some(index) = table::moved(&plain, index, self.shown.len()) {
            let id = K::id(&self.shown[index]).to_owned();
            if shift {
                self.choose_through(&id);
                self.show_chosen(cx);
            } else {
                self.select(id, window, cx);
            }
        } else if !self.chosen.ids().is_empty() {
            let chosen = self.chosen.ids().to_vec();
            match event.keystroke.key.as_str() {
                "menu" => self.open_menu_by_key(chosen, window, cx),
                "f10" if shift => self.open_menu_by_key(chosen, window, cx),
                "escape" if chosen.len() == 1 => self.close_pane(window, cx),
                "escape" => self.choose_none(window, cx),
                "delete" | "backspace" => self.ask(Verb::Delete, &chosen, window, cx),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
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
        let selected = self.chosen.has(&id);
        // What a screen reader says: the whole row.
        let mut label = Vec::new();
        let cells: Vec<_> = columns
            .iter()
            .enumerate()
            .map(|(place, &(column, _, width))| {
                let cell = table::cell(width);
                // Names of one origin, such as a deployment's pods, differ at the end.
                let cell = match place {
                    0 => cell.text_ellipsis_middle(),
                    _ => cell,
                };
                let mut content = K::cell(item, column, snapshot, now);
                // In the place of the state, or after the name.
                if let (Some(doing), Cell::State(..)) = (busy, &content) {
                    content = Cell::State(doing.to_owned(), Mood::Going);
                } else if let (Some(doing), 0, Cell::Text(name)) = (busy, place, &content)
                    && !K::has_state()
                {
                    let text = format!("{name} ({})", doing.to_lowercase());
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
            let mut verbs = self.verbs(item, cx);
            verbs.retain(|verb| *verb != Verb::Shell || !self.is_narrow());
            verbs
        };
        let buttons: Vec<_> = verbs
            .into_iter()
            .map(|verb| {
                let id = id.clone();
                let label = self
                    .store
                    .read(cx)
                    .on_it(&format!("{} {name}", verb.name()));
                icon_button(verb.name(), verb.icon(), label, colors)
                    // The arrows reach the row, and its pane has them too.
                    .tab_stop(false)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.ask(verb, std::slice::from_ref(&id), window, cx);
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
            .when(
                // It may be another one than the chosen.
                !selected && self.menu.as_ref().is_some_and(|menu| menu.of.contains(&id)),
                |row| row.bg(colors.hover),
            )
            .on_mouse_down(MouseButton::Right, {
                let id = id.clone();
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    // Of all that are chosen, if it is one of them.
                    let of = if this.chosen.has(&id) {
                        this.chosen.ids().to_vec()
                    } else {
                        vec![id.clone()]
                    };
                    this.open_menu(of, event.position, false, window, cx);
                })
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.press(&id, event.modifiers(), window, cx);
            }))
    }

    /// What an empty page says, and the button that makes the first one.
    fn render_nothing(&self, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Colors::get(cx);
        let message = match self.store.read(cx).elsewhere() {
            // The hint is about this computer.
            Some(far) => {
                let text = K::untold(self.store.read(cx).snapshot()).unwrap_or_default();
                engine::message(format!("No {} on {}", K::NAME, far.name), text, colors)
            }
            None => engine::message(format!("No {} yet", K::NAME), K::HINT, colors),
        };
        if !self.can_make(cx) {
            return message;
        }
        let make = cx.listener(|this, _: &ClickEvent, window, cx| {
            this.make(window, cx);
        });
        let button = main_button("make-first", K::MAKES, colors);
        message.child(button.mt_2().on_click(make))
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
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.make(window, cx);
            }))
    }

    fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement + use<K> {
        let colors = Colors::get(cx);
        // Next to the pane there is room for the essential.
        let is_far = self.is_far(cx);
        let most = if self.is_narrow() {
            K::BESIDE
        } else {
            K::COLUMNS.len()
        };
        let columns = K::COLUMNS.iter().copied();
        let columns = columns.filter(|(column, ..)| !is_far || Some(*column) != K::ONLY_HERE);
        let columns: Rc<[_]> = columns.take(most).collect();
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
            cx.processor({
                let columns = columns.clone();
                move |this: &mut Self, range: std::ops::Range<usize>, _, cx| {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |now| now.as_secs() as i64);
                    range
                        // The list may have shrunk since it was laid out.
                        .filter(|index| *index < this.shown.len())
                        .map(|index| this.row(index, &columns, now, cx))
                        .collect::<Vec<_>>()
                }
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let rows = scroll_bar::list("rows", "Rows", &self.scroll, rows).without_keys();
        let new = self.form.as_ref();
        let new = new.and_then(|(form, _)| form.read(cx).making());
        // Some have a row of their own before they are done.
        let new = new.filter(|name| !self.shown.iter().any(|item| K::id(item) == name.as_ref()));
        let empty = (count == 0 && new.is_none()).then(|| {
            if self.filter.trim().is_empty() {
                self.render_nothing(cx)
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
            .children(new.as_ref().map(|name| self.new_row(name, &columns, cx)))
            .child(
                table::body("table", K::NAME, count, &self.focus, colors)
                    .key_context(KEY_CONTEXT)
                    .on_action(cx.listener(Self::copy_names))
                    .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.choose_all(cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.open_menu(Vec::new(), event.position, false, window, cx);
                        }),
                    )
                    .on_key_down(cx.listener(Self::on_key))
                    .map(|body| match empty {
                        Some(empty) => body.child(empty),
                        None => body.child(rows),
                    }),
            )
            .children(self.render_foot(cx))
    }
}

/// `3 networks`, by the name of their [`Kind`].
pub fn count(name: &str, count: usize) -> String {
    match count {
        1 => format!("1 {}", name.trim_end_matches('s')),
        count => format!("{count} {name}"),
    }
}

/// Names one after the other, but no more than a question has room for.
pub fn names(all: &[&str]) -> String {
    const MOST: usize = 8;
    match all.len().checked_sub(MOST) {
        None | Some(0) => all.join(", "),
        Some(more) => format!("{} and {more} more", all[..MOST].join(", ")),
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
        let lost = engine::lost(&self.store, cx);
        let content = match self.instead(cx) {
            Some(instead) => instead,
            None => {
                // What was seen last is no longer what is.
                let is_old = lost.is_some();
                let table = div().size_full().child(self.render_table(cx));
                let table = table.when(is_old, |table| table.opacity(0.55));
                table.into_any_element()
            }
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
            .children(lost)
            .children(
                K::missing(self.store.read(cx).snapshot())
                    .map(|missing| problem_bar(missing.into(), colors)),
            )
            .child(div().flex_1().min_h_0().child(content))
            .children(self.menu.as_ref().map(|menu| menu.view.clone()))
    }
}
