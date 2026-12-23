//! The view of every section that lists what Docker holds: a table that
//! sorts, filters and moves with the keyboard, what can be done to each
//! item, and a pane with one of them up close, which the window puts beside
//! it. A [`Kind`] says what is its own about containers, images and the others.
//!
//! What can be done to an item is one list, [`Kind::verbs`]: the buttons of its
//! row and its pane, its menu and the keyboard all take it from there.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyView, App, ClickEvent, ClipboardItem, Context, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable, IntoElement, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Point, PromptButton, PromptLevel, Render, SharedString, Subscription, Task,
    UniformListScrollHandle, Window, div, point, prelude::*, px, uniform_list,
};
use hidecore_client::live::Snapshot;
use hidecore_client::show::Mood;

use crate::engine;
use crate::extra::{self, Asked, Does, Extra, Offer};
use crate::form::{Form, FormEvent};
use crate::icons::Icon;
use crate::menu::{self, Menu, MenuItem};
use crate::pane::{self, Pane, PaneEvent};
use crate::scroll_bar;
use crate::shown;
use crate::store::{Deed, Store};
use crate::table::{self, Width};
use crate::theme::Colors;
use crate::unused::{Leftovers, UnusedPane};
use crate::widgets::{Tone, button, dot, icon_button, main_button, problem_bar};
use crate::work::{Job, Work, WorkEvent};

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
        cx.bind_keys([KeyBinding::new("cmd-c", crate::Copy, list)]);
    } else {
        cx.bind_keys([KeyBinding::new("ctrl-c", crate::Copy, list)]);
    }
}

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

    /// In a menu.
    pub fn label(self) -> &'static str {
        match self {
            Self::Shell => "Open a Shell",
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
    /// Makes one: [`NoForm`](crate::form::NoForm) where [`Self::MAKES`] is nothing.
    type Form: Form;

    /// In lower case and plural, such as `containers`.
    const NAME: &'static str;
    const COLUMNS: &'static [(Self::Column, &'static str, Width)];
    /// How many of the columns stay next to the open pane.
    const BESIDE: usize = 2;
    /// What its **+** says, such as `New Network`, for a page that makes something.
    const MAKES: Option<&'static str> = None;
    /// What is said of those that nothing uses, for a page that can delete them together.
    const UNUSED: Option<&'static Leftovers> = None;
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
    fn action(verb: Verb, item: &Self::Item) -> Deed;
    /// What to ask before a verb that [asks](Verb::asks), and what is lost.
    fn question(verb: Verb, item: &Self::Item) -> (String, String);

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
}

pub struct List<K: Kind> {
    store: Entity<Store>,
    filter: String,
    sort: (K::Column, bool),
    /// What the table shows.
    shown: Vec<K::Item>,
    selected: Option<String>,
    beside: Option<Beside<K>>,
    /// What makes one, while it is open or making.
    form: Option<(Entity<K::Form>, [Subscription; 2])>,
    /// What was made, to be opened once Docker has told of it.
    awaited: Option<String>,
    /// Whether its section shows.
    on_screen: bool,
    problem: Option<SharedString>,
    menu: Option<OpenMenu>,
    /// Draws the table again every second, while it moves.
    clock: Option<Task<()>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _news: Subscription,
}

/// What has a part of the width.
enum Beside<K: Kind> {
    /// The selected item, up close.
    Item {
        pane: Entity<K::Pane>,
        _events: Subscription,
    },
    Form,
    /// What nothing uses, before it is deleted.
    Unused {
        pane: Entity<UnusedPane>,
        _events: Subscription,
    },
    /// Work of this page, under way or over.
    Work {
        work: Entity<Work>,
        _events: Subscription,
    },
}

/// Something that goes on, or went wrong, out of sight.
pub struct Line {
    pub text: String,
    pub tone: Tone,
    pub of: Away,
}

#[derive(Clone)]
pub enum Away {
    Form,
    Work(Entity<Work>),
}

struct OpenMenu {
    /// The item it is about, whose row is marked meanwhile.
    of: String,
    view: Entity<Menu>,
    _closed: Subscription,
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
            beside: None,
            form: None,
            awaited: None,
            on_screen: false,
            problem: None,
            menu: None,
            clock: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            _news: news,
        }
    }

    /// What is open beside the list, for the window to put there. An item only while
    /// there is a list to show.
    pub fn pane(&self, cx: &gpui::App) -> Option<AnyView> {
        match self.beside.as_ref()? {
            Beside::Item { pane, .. } => self.instead(cx).is_none().then(|| pane.clone().into()),
            Beside::Form => self.form.as_ref().map(|(form, _)| form.clone().into()),
            Beside::Unused { pane, .. } => Some(pane.clone().into()),
            Beside::Work { work, .. } => Some(work.clone().into()),
        }
    }

    /// What shows while there is no list to show.
    fn instead(&self, cx: &gpui::App) -> Option<gpui::AnyElement> {
        if K::is_known(self.store.read(cx).snapshot()) {
            return None;
        }
        engine::instead_of_list(&self.store, cx)
    }

    /// Whether the list has only part of the width.
    fn is_narrow(&self) -> bool {
        self.beside.is_some()
    }

    /// Its section shows, or does no longer.
    pub fn set_on_screen(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        self.on_screen = on_screen;
        if on_screen {
            K::opened(self.store.read(cx));
        } else {
            self.menu = None;
        }
    }

    /// Shows the form that makes an item, or how the one it makes goes, and returns it to
    /// be filled in by who asked.
    pub fn make(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<K::Form> {
        let form = match &self.form {
            Some((form, _)) => form.clone(),
            None => {
                let store = self.store.clone();
                let form = cx.new(|cx| K::Form::new(store, window, cx));
                let events = shown::subscribe(&form, cx, Self::form_asked);
                let news = cx.observe(&form, |_, _, cx| cx.notify());
                self.form = Some((form.clone(), [events, news]));
                form
            }
        };
        self.put_beside(Some(Beside::Form), cx);
        form.update(cx, |form, cx| form.focus(window, cx));
        form
    }

    /// Puts something beside the list that is no item, or nothing.
    fn put_beside(&mut self, what: Option<Beside<K>>, cx: &mut Context<Self>) {
        self.selected = None;
        self.beside = what;
        cx.notify();
    }

    fn form_asked(
        &mut self,
        form: &Entity<K::Form>,
        event: &FormEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An item may have been opened meanwhile.
        let in_its_place = matches!(self.beside, Some(Beside::Item { .. }));
        match event {
            FormEvent::Failed if in_its_place => return cx.notify(),
            FormEvent::Failed => return self.put_beside(Some(Beside::Form), cx),
            // What is being made goes on, and + shows it again.
            FormEvent::Close if form.read(cx).making().is_some() => {}
            FormEvent::Began(work) => {
                self.form = None;
                if !in_its_place {
                    self.show_work(work.clone(), cx);
                }
                return cx.notify();
            }
            FormEvent::Close | FormEvent::Made(_) => self.form = None,
        }
        if in_its_place {
            return cx.notify();
        }
        self.put_beside(None, cx);
        if self.on_screen {
            window.focus(&self.focus, cx);
            if let FormEvent::Made(id) = event {
                self.awaited = Some(id.clone());
                self.open_awaited(cx);
            }
        }
    }

    /// Opens what was made, if it is in the list by now.
    fn open_awaited(&mut self, cx: &mut Context<Self>) {
        let is_there = |id: &String| K::get(self.store.read(cx).snapshot(), id).is_some();
        if let Some(id) = self.awaited.take_if(|id| is_there(id)) {
            let this = cx.weak_entity();
            shown::in_window(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.select(id, window, cx));
            });
        }
    }

    /// Asks Docker what nothing uses, and shows it.
    fn show_unused(&mut self, cx: &mut Context<Self>) {
        let Some(of) = K::UNUSED else {
            return;
        };
        let store = self.store.clone();
        let pane = cx.new(|cx| UnusedPane::new(store, K::NAME, of, cx));
        let events = shown::subscribe(&pane, cx, Self::unused_asked);
        self.put_beside(
            Some(Beside::Unused {
                pane,
                _events: events,
            }),
            cx,
        );
    }

    fn unused_asked(
        &mut self,
        _: &Entity<UnusedPane>,
        event: &FormEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FormEvent::Began(work) => self.show_work(work.clone(), cx),
            _ => {
                self.put_beside(None, cx);
                window.focus(&self.focus, cx);
            }
        }
    }

    /// Begins work that takes time, and shows how it goes.
    pub fn begin_work(&mut self, job: Job, cx: &mut Context<Self>) {
        let work = self
            .store
            .update(cx, |store, cx| store.begin(K::NAME, job, cx));
        self.show_work(work, cx);
    }

    /// Shows how work of this page goes, or went.
    pub fn show_work(&mut self, work: Entity<Work>, cx: &mut Context<Self>) {
        let events = shown::subscribe(&work, cx, Self::work_asked);
        self.put_beside(
            Some(Beside::Work {
                work,
                _events: events,
            }),
            cx,
        );
    }

    fn work_asked(
        &mut self,
        work: &Entity<Work>,
        event: &WorkEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let WorkEvent::Close = event;
        // Why it failed was in sight.
        work.update(cx, |work, cx| work.dismiss(cx));
        self.put_beside(None, cx);
        window.focus(&self.focus, cx);
    }

    /// What goes on or went wrong while it is out of sight, each in a line.
    fn lines(&self, cx: &gpui::App) -> Vec<Line> {
        let beside = self.beside.as_ref().filter(|_| self.on_screen);
        let form = self.form.as_ref();
        let form = form.filter(|_| !matches!(beside, Some(Beside::Form)));
        let form = form.and_then(|(form, _)| Some((form.read(cx).line()?, Away::Form)));
        let in_sight = match beside {
            Some(Beside::Work { work, .. }) => Some(work),
            _ => None,
        };
        let works = self.store.read(cx).works(K::NAME);
        let works = works.filter(|work| in_sight != Some(*work));
        let works =
            works.filter_map(|work| Some((work.read(cx).line()?, Away::Work(work.clone()))));
        form.into_iter()
            .chain(works)
            .map(|((text, tone), of)| Line { text, tone, of })
            .collect()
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

    /// Shows an item up close.
    pub fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&id) {
            return;
        }
        self.awaited = None;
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
        self.put_beside(None, cx);
        window.focus(&self.focus, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let index = self
            .shown
            .iter()
            .position(|item| self.selected.as_deref() == Some(K::id(item)));
        if let Some(index) = table::moved(event, index, self.shown.len()) {
            self.select(K::id(&self.shown[index]).to_owned(), window, cx);
        } else {
            let shift = event.keystroke.modifiers.shift;
            match (event.keystroke.key.as_str(), self.selected.clone()) {
                ("menu", Some(id)) => self.open_menu_by_key(id, window, cx),
                ("f10", Some(id)) if shift => self.open_menu_by_key(id, window, cx),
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
        let offered = K::verbs(&item).contains(&verb)
            || extra::offered(&K::extras(&item, self.store.read(cx).snapshot()), verb);
        if self.store.read(cx).doing(K::NAME, id).is_some() || !offered {
            return;
        }
        if !verb.asks() {
            self.act(verb, &item, cx);
            return;
        }
        let (question, lost) = K::question(verb, &item);
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(&lost),
            &[
                PromptButton::ok(verb.name()),
                PromptButton::cancel("Cancel"),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.act(verb, &item, cx));
            }
        })
        .detach();
    }

    fn act(&mut self, verb: Verb, item: &K::Item, cx: &mut Context<Self>) {
        let what = format!("{} {}", verb.name().to_lowercase(), K::name(item));
        let id = K::id(item).to_owned();
        self.begin(id, verb.doing(), what, K::action(verb, item), cx);
    }

    /// Does `deed` to an item, and says what could not be done.
    fn begin(
        &mut self,
        id: String,
        doing: &'static str,
        what: String,
        deed: Deed,
        cx: &mut Context<Self>,
    ) {
        let done = self
            .store
            .update(cx, |store, cx| store.act_on(K::NAME, id, doing, deed, cx));
        self.problem = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.problem = Some(format!("Could not {what}: {error}").into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the menu of an item at a point of the window.
    fn open_menu(
        &mut self,
        id: String,
        at: Point<Pixels>,
        by_key: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.menu_of(&id, cx);
        if entries.is_empty() {
            return;
        }
        let view = Menu::open(entries, at, by_key, window, cx);
        let closed = cx.subscribe_in(&view, window, |this, view, _: &DismissEvent, window, cx| {
            // Not from what took the keyboard, such as the search that was pressed.
            if view.focus_handle(cx).contains_focused(window, cx) {
                window.focus(&this.focus, cx);
            }
            this.menu = None;
            cx.notify();
        });
        self.menu = Some(OpenMenu {
            of: id,
            view,
            _closed: closed,
        });
        cx.notify();
    }

    /// Under the row of the item, as nothing points anywhere.
    fn open_menu_by_key(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.shown.iter().position(|item| K::id(item) == id);
        let at = table::under(&self.scroll, index.unwrap_or_default());
        self.open_menu(id, at + point(px(24.), px(0.)), true, window, cx);
    }

    /// Everything that can be done to an item: its verbs as its buttons have them, what
    /// else its kind offers, what can be copied, and at the end what loses something.
    fn menu_of(&self, id: &str, cx: &mut Context<Self>) -> Vec<menu::Entry> {
        let store = self.store.read(cx);
        let Some(item) = K::get(store.snapshot(), id) else {
            return Vec::new();
        };
        let busy = store.doing(K::NAME, id).map(SharedString::from);
        let refused = K::refused(&item).into_iter();
        let refused = refused.map(|(verb, why)| (verb, Some(why.into())));
        let verbs = K::verbs(&item).into_iter().map(|verb| (verb, None));
        let verbs = verbs.chain(refused).map(|(verb, off)| Offer {
            off,
            ..Offer::verb(verb)
        });
        // What loses something is the last, away from where the menu opens.
        let (losing, verbs): (Vec<_>, Vec<_>) = verbs.partition(Offer::loses);
        let as_extras = |offers: Vec<_>| offers.into_iter().map(Extra::Item).collect::<Vec<_>>();
        let (losing, verbs) = (as_extras(losing), as_extras(verbs));
        let name = K::name(&item);
        let mut copies = vec![Extra::Item(Offer {
            keys: Some(COPY_KEYS),
            ..Offer::copy("Copy Name", name.clone())
        })];
        if id != name {
            copies.push(Offer::copy("Copy ID", id.to_owned()).into());
        }
        let extras = K::extras(&item, store.snapshot());
        let mut groups = vec![&verbs[..]];
        groups.extend(extras.split(|extra| matches!(extra, Extra::Rule)));
        groups.extend([&copies[..], &losing]);
        groups.retain(|group| !group.is_empty());
        let entries = groups.join(&Extra::Rule);
        self.menu_entries(id, &entries, busy.as_ref(), cx)
    }

    /// `busy` is what is being done to the item: nothing else can be asked of it then.
    fn menu_entries(
        &self,
        id: &str,
        extras: &[Extra],
        busy: Option<&SharedString>,
        cx: &mut Context<Self>,
    ) -> Vec<menu::Entry> {
        let mut entries = Vec::new();
        for extra in extras {
            entries.push(match extra {
                Extra::Rule => menu::Entry::Rule,
                Extra::Item(offer) => menu::Entry::Item(self.menu_item(id, offer, busy, cx)),
            });
        }
        entries
    }

    fn menu_item(
        &self,
        id: &str,
        offer: &Offer,
        busy: Option<&SharedString>,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        let label = offer.label.clone();
        let (this, id) = (cx.weak_entity(), id.to_owned());
        let asks = matches!(offer.does, Does::Verb(_) | Does::Ask(_));
        let busy_with = busy.filter(|_| asks).cloned();
        let item = match offer.does.clone() {
            Does::Verb(verb) => MenuItem::new(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.ask(verb, &id, window, cx));
            }),
            Does::Ask(asked) => MenuItem::new(label, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.begin_asked(&id, &asked, cx));
            }),
            Does::Work(job) => MenuItem::new(label, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.begin_work(job(), cx));
            }),
            Does::Tell(event) => MenuItem::new(label, move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(event.clone()));
            }),
            Does::Call(call) => {
                let store = self.store.clone();
                MenuItem::new(label, move |window, cx| call(&store, window, cx))
            }
            Does::Open(extras) => {
                MenuItem::submenu(label, self.menu_entries(&id, &extras, busy, cx))
            }
        };
        item.icon(offer.icon)
            .keys(offer.keys)
            .danger(offer.loses())
            .off(offer.off.clone().or(busy_with))
    }

    fn begin_asked(&mut self, id: &str, asked: &Asked, cx: &mut Context<Self>) {
        if self.store.read(cx).doing(K::NAME, id).is_none() {
            let (what, deed) = (asked.what.clone(), asked.deed());
            self.begin(id.to_owned(), asked.doing, what, deed, cx);
        }
    }

    fn copy_name(&mut self, _: &crate::Copy, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected.as_deref();
        let item = id.and_then(|id| K::get(self.store.read(cx).snapshot(), id));
        if let Some(item) = item {
            cx.write_to_clipboard(ClipboardItem::new_string(K::name(&item)));
        }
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
            .when(
                self.menu.as_ref().is_some_and(|menu| menu.of == id),
                // It may be another one than the chosen.
                |row| row.bg(colors.hover),
            )
            .on_mouse_down(MouseButton::Right, {
                let id = id.clone();
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(id.clone(), event.position, false, window, cx);
                })
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.select(id.clone(), window, cx);
                window.focus(&this.focus, cx);
            }))
    }

    /// What an empty page says, and the button that makes the first one.
    fn render_nothing(&self, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Colors::get(cx);
        let message = engine::message(format!("No {} yet", K::NAME), K::HINT, colors);
        message.children(K::MAKES.map(|label| {
            let make = cx.listener(|this, _: &ClickEvent, window, cx| {
                this.make(window, cx);
            });
            main_button("make-first", label, colors)
                .mt_2()
                .on_click(make)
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
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.make(window, cx);
            }))
    }

    /// The line under the table: how many there are, and what can be done to all.
    fn render_foot(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        K::UNUSED?;
        let colors = Colors::get(cx);
        let clean = button("unused", "Delete Unused…", colors)
            .debug_selector(|| "unused".into())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.show_unused(cx)));
        let count = count(K::NAME, self.shown.len());
        Some(pane::bar(colors).child(count).child(clean))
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
        let new = self.form.as_ref();
        let new = new.and_then(|(form, _)| form.read(cx).making());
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
            .children(new.as_ref().map(|name| self.new_row(name, columns, cx)))
            .child(
                table::body("table", K::NAME, count, &self.focus, colors)
                    .key_context(KEY_CONTEXT)
                    .on_action(cx.listener(Self::copy_name))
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

/// What the window asks of a list, whatever is in it.
pub trait Page {
    /// The list, and what is open beside it.
    fn views(&self, cx: &App) -> (AnyView, Option<AnyView>);
    /// What its **+** says.
    fn makes(&self) -> Option<&'static str>;
    fn make(&self, window: &mut Window, cx: &mut App);
    fn lines(&self, cx: &App) -> Vec<Line>;
    /// Shows what a line is of.
    fn show(&self, away: Away, window: &mut Window, cx: &mut App);
    fn set_on_screen(&self, on_screen: bool, cx: &mut App);
    fn set_filter(&self, filter: &str, cx: &mut App);
}

impl<K: Kind> Page for Entity<List<K>> {
    fn views(&self, cx: &App) -> (AnyView, Option<AnyView>) {
        (self.clone().into(), self.read(cx).pane(cx))
    }

    fn makes(&self) -> Option<&'static str> {
        K::MAKES
    }

    fn make(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |list, cx| {
            list.make(window, cx);
        });
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        self.read(cx).lines(cx)
    }

    fn show(&self, away: Away, window: &mut Window, cx: &mut App) {
        match away {
            Away::Form => self.make(window, cx),
            Away::Work(work) => self.update(cx, |list, cx| list.show_work(work, cx)),
        }
    }

    fn set_on_screen(&self, on_screen: bool, cx: &mut App) {
        self.update(cx, |list, cx| list.set_on_screen(on_screen, cx));
    }

    fn set_filter(&self, filter: &str, cx: &mut App) {
        self.update(cx, |list, cx| list.set_filter(filter, cx));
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
            .children(self.menu.as_ref().map(|menu| menu.view.clone()))
    }
}

#[cfg(test)]
mod tests;
