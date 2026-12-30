//! What a list does to its items: from the buttons of a row, its menu, the keys, and the
//! line under the table while several are chosen. All of them come through
//! [`List::ask`].

use std::collections::BTreeMap;

use hidecore_client::live::MOST_ITEMS;

use super::*;
use crate::extra::{Asked, Does, Offer};
use crate::menu::{self, MenuItem};
use crate::pane;

/// The most that is said of what went wrong with several.
const MOST_PROBLEMS: usize = 4;

pub(super) struct OpenMenu {
    /// The items it is about, whose rows are marked meanwhile. None for that of the page.
    pub of: Vec<String>,
    pub view: Entity<Menu>,
    _closed: Subscription,
}

/// One thing to do, to one item.
struct Task {
    id: String,
    doing: &'static str,
    /// What could not be done, if it cannot, such as `stop web`.
    what: String,
    deed: Deed,
}

impl<K: Kind> List<K> {
    /// The items of these IDs that are still there.
    fn items(&self, ids: &[String], cx: &App) -> Vec<K::Item> {
        let snapshot = self.store.read(cx).snapshot();
        let mut all = K::find(snapshot, "", K::COLUMNS[0].0, false);
        all.retain(|item| ids.iter().any(|id| id == K::id(item)));
        all
    }

    /// Whether `verb` can be done to an item now.
    fn can(&self, verb: Verb, item: &K::Item, cx: &App) -> bool {
        let store = self.store.read(cx);
        store.doing(K::NAME, K::id(item)).is_none()
            && (self.verbs(item, cx).contains(&verb)
                || extra::offered(&self.extras(item, cx), verb))
    }

    /// Does what was asked to those of the items it can be done to, after a question when
    /// it cannot be undone.
    pub(super) fn ask(
        &mut self,
        verb: Verb,
        ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut items = self.items(ids, cx);
        items.retain(|item| self.can(verb, item, cx));
        if items.is_empty() {
            return;
        }
        if !verb.asks() {
            return self.act(verb, &items, cx);
        }
        if let [item] = &items[..]
            && let Some(Offer {
                does: Does::Edit(edit),
                ..
            }) = K::asks_in(verb, item)
        {
            let form = edit(&self.store, window, cx);
            return self.show_edit(form, cx);
        }
        let (question, lost) = match &items[..] {
            [item] => K::question(verb, item),
            items => {
                let all: Vec<_> = items.iter().map(K::name).collect();
                let all: Vec<_> = all.iter().map(String::as_str).collect();
                (
                    format!("{} {}?", verb.name(), count(K::NAME, items.len())),
                    format!("{}. {}", names(&all), K::lost(verb, items)),
                )
            }
        };
        let store = self.store.read(cx);
        let (question, yes) = (store.on_it(&question), store.on_it(verb.name()));
        let answer = window.prompt(
            PromptLevel::Warning,
            &question,
            Some(&lost),
            &[PromptButton::ok(yes), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.act(verb, &items, cx));
            }
        })
        .detach();
    }

    fn act(&mut self, verb: Verb, items: &[K::Item], cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let tasks = items.iter().map(|item| Task {
            id: K::id(item).to_owned(),
            doing: verb.doing(),
            what: store.on_it(&format!("{} {}", verb.name().to_lowercase(), K::name(item))),
            deed: K::action(verb, item),
        });
        let tasks = tasks.collect();
        self.begin(tasks, cx);
    }

    /// Does all of it at once, and says what could not be done.
    fn begin(&mut self, tasks: Vec<Task>, cx: &mut Context<Self>) {
        let done = tasks.into_iter().map(|task| {
            let done = self.store.update(cx, |store, cx| {
                store.act_on(K::NAME, task.id, task.doing, task.deed, cx)
            });
            (task.what, done)
        });
        let done: Vec<_> = done.collect();
        self.problem = None;
        self.begun += 1;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut problems = Vec::new();
            for (what, done) in done {
                if let Err(error) = done.await {
                    problems.push(format!("Could not {what}: {error}"));
                }
            }
            let more = problems.len().saturating_sub(MOST_PROBLEMS);
            if more > 0 {
                problems.truncate(MOST_PROBLEMS);
                problems.push(format!("And {more} more."));
            }
            let _ = this.update(cx, |this, cx| {
                this.begun -= 1;
                if !problems.is_empty() {
                    this.problem = Some(problems.join("\n").into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_asked(&mut self, id: &str, asked: &Asked, cx: &mut Context<Self>) {
        if self.store.read(cx).doing(K::NAME, id).is_none() {
            let task = Task {
                id: id.to_owned(),
                doing: asked.doing,
                what: self.store.read(cx).on_it(&asked.what),
                deed: asked.deed(),
            };
            self.begin(vec![task], cx);
        }
    }

    /// Opens the menu of items at a point of the window, or without any that of the page.
    pub(super) fn open_menu(
        &mut self,
        ids: Vec<String>,
        at: Point<Pixels>,
        by_key: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = match &ids[..] {
            [] => self.menu_of_page(cx),
            [id] => self.menu_of(id, cx),
            ids => self.menu_of_several(ids, cx),
        };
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
            of: ids,
            view,
            _closed: closed,
        });
        cx.notify();
    }

    /// Under the row the keyboard is at, as nothing points anywhere.
    pub(super) fn open_menu_by_key(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut shown = self.shown.iter();
        let index = shown.position(|item| self.chosen.at() == Some(K::id(item)));
        let at = table::under(&self.scroll, index.unwrap_or_default());
        self.open_menu(ids, at + point(px(24.), px(0.)), true, window, cx);
    }

    /// Everything that can be done to an item: its verbs as its buttons have them, what
    /// else its kind offers, and what can be copied.
    fn menu_of(&self, id: &String, cx: &mut Context<Self>) -> Vec<menu::Entry> {
        let store = self.store.read(cx);
        let Some(item) = K::get(store.snapshot(), id) else {
            return Vec::new();
        };
        let busy = store.doing(K::NAME, id).map(SharedString::from);
        let refused = match store.can_act() {
            true => K::refused(&item),
            false => Vec::new(),
        };
        let refused = refused.into_iter();
        let refused = refused.map(|(verb, why)| (verb, Some(why.into())));
        let verbs = self.verbs(&item, cx).into_iter().map(|verb| (verb, None));
        let verbs = verbs.chain(refused).map(|(verb, off)| Offer {
            off,
            ..Offer::verb(verb)
        });
        // What loses something is the last, away from where the menu opens.
        let (mut losing, verbs) = losing_apart(verbs);
        let extras = self.extras(&item, cx).into_iter();
        let (more, extras): (Vec<_>, Vec<_>) =
            extras.partition(|extra| matches!(extra, Extra::Item(offer) if offer.loses()));
        losing.extend(more);
        let copies = copies(&[K::name(&item)], std::slice::from_ref(id));
        let mut groups = vec![&verbs[..]];
        groups.extend(extras.split(|extra| matches!(extra, Extra::Rule)));
        groups.extend([&copies[..], &losing]);
        let entries = in_groups(groups);
        self.menu_entries(std::slice::from_ref(id), &entries, busy.as_ref(), cx)
    }

    /// The verbs that can be done to some of these items, and to how many.
    fn verbs_of_several(&self, ids: &[String], cx: &App) -> Vec<(Verb, usize)> {
        let store = self.store.read(cx);
        let mut verbs = BTreeMap::new();
        for item in self.items(ids, cx) {
            if store.doing(K::NAME, K::id(&item)).is_some() {
                continue;
            }
            for verb in self.verbs(&item, cx) {
                *verbs.entry(verb).or_default() += 1;
            }
        }
        verbs.retain(|verb, _| verb.is_for_several());
        verbs.into_iter().collect()
    }

    fn menu_of_several(&self, ids: &[String], cx: &mut Context<Self>) -> Vec<menu::Entry> {
        let verbs = self.verbs_of_several(ids, cx);
        let verbs = verbs.into_iter().map(|(verb, count)| Offer {
            label: of_several(verb, count).into(),
            ..Offer::verb(verb)
        });
        let (losing, verbs) = losing_apart(verbs);
        let items = self.items(ids, cx);
        let ids: Vec<_> = items.iter().map(|item| K::id(item).to_owned()).collect();
        let copies = copies(&items.iter().map(K::name).collect::<Vec<_>>(), &ids);
        let entries = in_groups(vec![&verbs, &copies, &losing]);
        self.menu_entries(&ids, &entries, None, cx)
    }

    /// Where no row is: what the page makes, and what can be done to all.
    fn menu_of_page(&self, cx: &mut Context<Self>) -> Vec<menu::Entry> {
        let this = cx.weak_entity();
        let item = |label: &'static str, act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            menu::Entry::Item(MenuItem::new(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| act(this, window, cx));
            }))
        };
        let mut entries = Vec::new();
        if self.can_make(cx) {
            entries.push(item(K::MAKES, |this, window, cx| {
                this.make(window, cx);
            }));
        }
        for offer in self.of_page(cx) {
            entries.push(menu::Entry::Item(self.menu_item(&[], &offer, None, cx)));
        }
        if let Some(label) = self.delete_unused(cx) {
            let this = this.clone();
            entries.push(menu::Entry::Item(MenuItem::new(label, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.show_unused(cx));
            })));
        }
        if !self.shown.is_empty() {
            entries.push(item("Select All", |this, _, cx| this.choose_all(cx)));
        }
        entries
    }

    /// `busy` is what is being done to the item: nothing else can be asked of it then.
    fn menu_entries(
        &self,
        ids: &[String],
        extras: &[Extra],
        busy: Option<&SharedString>,
        cx: &mut Context<Self>,
    ) -> Vec<menu::Entry> {
        let mut entries = Vec::new();
        for extra in extras {
            entries.push(match extra {
                Extra::Rule => menu::Entry::Rule,
                Extra::Item(offer) => menu::Entry::Item(self.menu_item(ids, offer, busy, cx)),
            });
        }
        entries
    }

    fn menu_item(
        &self,
        ids: &[String],
        offer: &Offer,
        busy: Option<&SharedString>,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        let label = match offer.loses() {
            true => self.store.read(cx).on_it(&offer.label).into(),
            false => offer.label.clone(),
        };
        let (this, ids) = (cx.weak_entity(), ids.to_vec());
        let asks = matches!(offer.does, Does::Verb(_) | Does::Ask(_));
        let busy_with = busy.filter(|_| asks).cloned();
        let item = match offer.does.clone() {
            Does::Verb(verb) => MenuItem::new(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.ask(verb, &ids, window, cx));
            }),
            Does::Ask(asked) => MenuItem::new(label, move |_, cx| {
                let _ = this.update(cx, |this, cx| {
                    for id in &ids {
                        this.begin_asked(id, &asked, cx);
                    }
                });
            }),
            Does::Look(tab) => MenuItem::new(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(id) = ids.first() {
                        this.look(id, tab, window, cx);
                    }
                });
            }),
            Does::Edit(edit) => {
                let store = self.store.clone();
                MenuItem::new(label, move |window, cx| {
                    let form = edit(&store, window, cx);
                    let _ = this.update(cx, |this, cx| this.show_edit(form, cx));
                })
            }
            Does::Tell(event) => MenuItem::new(label, move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(event.clone()));
            }),
            Does::Call(call) => {
                let store = self.store.clone();
                MenuItem::new(label, move |window, cx| call(&store, window, cx))
            }
            Does::Open(extras) => {
                MenuItem::submenu(label, self.menu_entries(&ids, &extras, busy, cx))
            }
        };
        item.icon(offer.icon)
            .keys(offer.keys)
            .danger(offer.loses())
            .off(offer.off.clone().or(busy_with))
    }

    pub(super) fn copy_names(&mut self, _: &crate::Copy, _: &mut Window, cx: &mut Context<Self>) {
        let items = self.items(self.chosen.ids(), cx);
        if !items.is_empty() {
            let names: Vec<_> = items.iter().map(K::name).collect();
            cx.write_to_clipboard(ClipboardItem::new_string(names.join("\n")));
        }
    }

    /// The line under the table: what can be done to the several that are chosen, and
    /// otherwise how many there are and what can be done to all.
    pub(super) fn render_foot(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let colors = Colors::get(cx);
        if self.chosen.is_several() {
            let ids = self.chosen.ids();
            let verbs = self.verbs_of_several(ids, cx).into_iter();
            let buttons = verbs.map(|(verb, count)| {
                let ask = cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let ids = this.chosen.ids().to_vec();
                    this.ask(verb, &ids, window, cx);
                });
                let label = of_several(verb, count);
                let label = match verb.asks() {
                    true => self.store.read(cx).on_it(&label),
                    false => label,
                };
                button(verb.name(), label, colors)
                    .debug_selector(|| format!("several: {}", verb.name()))
                    .on_click(ask)
            });
            let buttons: Vec<_> = buttons.collect();
            let none = cx.listener(|this, _: &ClickEvent, window, cx| this.choose_none(window, cx));
            let none = icon_button("none", Icon::Close, "Choose none", colors).on_click(none);
            let count = format!("{} chosen", self.chosen.ids().len());
            return Some(
                pane::bar(colors).gap_3().pr_2().child(count).child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(buttons)
                        .child(none),
                ),
            );
        }
        let offers = self.of_page(cx).into_iter().map(|offer| {
            let name = offer.label.clone();
            button(name.clone(), name.clone(), colors)
                .debug_selector(|| format!("page: {name}"))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.do_on_page(&offer.does, window, cx);
                }))
        });
        let mut buttons: Vec<_> = offers.collect();
        buttons.extend(self.delete_unused(cx).map(|label| {
            button("unused", label, colors)
                .debug_selector(|| "unused".into())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.show_unused(cx)))
        }));
        if buttons.is_empty() && !self.is_far(cx) {
            return None;
        }
        let count = div().min_w_0().truncate().child(self.counted(cx));
        let buttons = div().flex().flex_none().gap_2().children(buttons);
        Some(pane::bar(colors).gap_3().child(count).child(buttons))
    }

    /// How many are shown, and that there are more, if there are.
    pub(super) fn counted(&self, cx: &gpui::App) -> String {
        let shown = count(K::NAME, self.shown.len());
        match K::all(self.store.read(cx).snapshot()) {
            Some(all) => format!("{shown}. Only the first {MOST_ITEMS} of {all} are listed"),
            None => shown,
        }
    }

    /// What the menu of some items offers, or that of the page.
    #[cfg(test)]
    pub fn menu_for_a_test(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        self.open_menu(ids, gpui::Point::default(), false, window, cx);
        let menu = self.menu.take().expect("a menu");
        menu.view.read(cx).labels()
    }

    /// The words for deleting what nothing uses, where that can be done.
    fn delete_unused(&self, cx: &gpui::App) -> Option<String> {
        let store = self.store.read(cx);
        let can = K::UNUSED.is_some() && store.can_act();
        can.then(|| store.on_it(DELETE_UNUSED))
    }

    /// As the menu does it, once that has closed.
    fn do_on_page(&mut self, does: &Does, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        match does.clone() {
            Does::Call(call) => window.defer(cx, move |window, cx| call(&store, window, cx)),
            Does::Edit(edit) => {
                let form = edit(&store, window, cx);
                self.show_edit(form, cx);
            }
            // The others are about an item.
            _ => {}
        }
    }
}

const DELETE_UNUSED: &str = "Delete Unused…";

/// `Stop 2`, or `Delete 3…`.
fn of_several(verb: Verb, count: usize) -> String {
    let more = if verb.asks() { "…" } else { "" };
    format!("{} {count}{more}", verb.name())
}

/// What can be copied: the names, and the IDs where those are something else. Of
/// several, each on a line.
fn copies(names: &[String], ids: &[String]) -> Vec<Extra> {
    let several = names.len() > 1;
    let (name, id) = if several {
        ("Copy Names", "Copy IDs")
    } else {
        ("Copy Name", "Copy ID")
    };
    let mut copies = vec![Extra::Item(Offer {
        keys: Some(COPY_KEYS),
        ..Offer::copy(name, names.join("\n"))
    })];
    if names != ids {
        copies.push(Offer::copy(id, ids.join("\n")).into());
    }
    copies
}

/// What loses something, and the rest.
fn losing_apart(offers: impl Iterator<Item = Offer>) -> (Vec<Extra>, Vec<Extra>) {
    let (losing, rest): (Vec<_>, Vec<_>) = offers.partition(Offer::loses);
    let entries = |offers: Vec<_>| offers.into_iter().map(Extra::Item).collect();
    (entries(losing), entries(rest))
}

/// With a line between those that have something.
fn in_groups(mut groups: Vec<&[Extra]>) -> Vec<Extra> {
    groups.retain(|group| !group.is_empty());
    groups.join(&Extra::Rule)
}
