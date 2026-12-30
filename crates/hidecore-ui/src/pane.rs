//! What the panes beside the lists are made of: a header with what can be
//! done, tabs, facts in pairs, and lines of output.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter, FontWeight,
    IntoElement, ListHorizontalSizingBehavior, Render, Role, SharedString, Subscription,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use hidecore_client::files::Place;
use hidecore_client::live::{Action, Logs, Snapshot};
use hidecore_client::show::{self, Mood};
use hidecore_client::time::Time;

use crate::chrome;
use crate::engine;
use crate::extra::Edit;
use crate::files::Browser;
use crate::icons::Icon;
use crate::list::{self, Kind, Verb};
use crate::scroll_bar::{self, Scrolling};
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{button, caption, dot, icon_button, late, pressable, problem_bar};

pub const LINE_HEIGHT: f32 = 18.;

#[derive(Clone)]
pub enum PaneEvent {
    Close,
    /// Something to do to the item the pane shows.
    Do(Verb),
    /// A container to show in its own section.
    ShowContainer(String),
    /// A form about the item, to show in the pane's place.
    Edit(Edit),
}

/// One item up close.
pub trait Pane: Render + EventEmitter<PaneEvent> + Sized {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self;
    /// Shows another item.
    fn show(&mut self, id: String, cx: &mut Context<Self>);
    /// Turns to the tab of this title, if it has that one.
    fn look(&mut self, _tab: &'static str, _: &mut Context<Self>) {}
}

/// What can be done to an item now, and where it is.
pub struct Can {
    verbs: Vec<Verb>,
    /// What is being done to it, instead.
    doing: Option<&'static str>,
    /// The other computer that it is on, and whether there is a connection. Without one, it
    /// is as it was last seen.
    far: Option<(String, bool)>,
}

impl Can {
    /// For an item of a kind, to which `verbs` could be done.
    pub fn of(store: &Store, kind: &'static str, id: &str, verbs: Vec<Verb>) -> Self {
        let doing = store.doing(kind, id);
        let can = store.can_act() && doing.is_none();
        let far = store.elsewhere();
        Self {
            verbs: if can { verbs } else { Vec::new() },
            doing,
            far: far.map(|far| (far.name.clone(), store.can_act())),
        }
    }
}

/// The name of another computer, beside what is of it.
pub fn elsewhere(name: &str, colors: Colors) -> Div {
    div()
        .flex_none()
        .max_w(px(180.))
        .truncate()
        .px_1p5()
        .rounded_sm()
        .bg(colors.far.opacity(0.14))
        .text_xs()
        .text_color(colors.far)
        .child(format!("on {name}"))
}

/// The item's name, a line about it, what can be done or is being done, and the way out: the
/// window's top bar over the pane.
pub fn header<P: Pane>(
    name: String,
    state: Option<(String, Mood)>,
    about: String,
    can: Can,
    window: &Window,
    cx: &mut Context<P>,
) -> impl IntoElement + use<P> {
    let colors = Colors::get(cx);
    let is_old = matches!(can.far, Some((_, false)));
    let far = can.far.map(|(computer, _)| computer);
    let state = match can.doing {
        // It stands for the state.
        Some(doing) => Some((doing.to_owned(), Mood::Going)),
        None => state,
    };
    let on = far.as_ref().map(|computer| format!(" on {computer}"));
    let on = on.unwrap_or_default();
    let buttons: Vec<_> = (can.verbs)
        .into_iter()
        .map(|verb| {
            let label = format!("{} {name}{on}", verb.name());
            icon_button(verb.name(), verb.icon(), label, colors)
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(PaneEvent::Do(verb))))
        })
        .collect();
    let (state, mood) = state.unzip();
    chrome::bar("pane-bar", colors)
        .justify_between()
        .gap_3()
        .pl_4()
        .pr(px(8. + chrome::captions_width(window)))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .id("name")
                        .role(Role::Heading)
                        .aria_level(2)
                        .aria_label(name.clone())
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(colors.muted)
                        .children(far.map(|name| elsewhere(&name, colors)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .whitespace_nowrap()
                                .when(is_old, |words| words.opacity(0.5))
                                .children(mood.map(|mood| dot(mood, colors)))
                                .children(state.map(|state| div().flex_none().child(state)))
                                .child(div().min_w_0().truncate().child(about)),
                        ),
                ),
        )
        .child(
            chrome::controls().children(buttons).child(
                icon_button("close", Icon::Close, "Close", colors)
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(PaneEvent::Close))),
            ),
        )
}

/// The tabs under the header.
pub fn tabs<P: Pane, T: Copy + PartialEq + 'static>(
    all: &[(T, &'static str)],
    current: T,
    select: fn(&mut P, T, &mut Context<P>),
    cx: &mut Context<P>,
) -> impl IntoElement + use<P, T> {
    let colors = Colors::get(cx);
    let tabs: Vec<_> = all
        .iter()
        .map(|&(tab, title)| {
            let selected = tab == current;
            pressable(title, title, colors)
                .role(Role::Tab)
                .aria_selected(selected)
                .px_2()
                .h(px(26.))
                .flex()
                .items_center()
                .rounded_md()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .when(selected, |tab| {
                    tab.bg(colors.accent.opacity(0.18)).text_color(colors.text)
                })
                .when(!selected, |tab| {
                    tab.text_color(colors.muted)
                        .hover(|tab| tab.bg(colors.hover))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| select(this, tab, cx)))
                .child(title)
        })
        .collect();
    div()
        .id("tabs")
        .role(Role::TabList)
        .aria_label("Details")
        .flex()
        .flex_none()
        .gap_1()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(colors.border)
        .children(tabs)
}

/// Groups one under the other, scrolling when they do not fit. They are about `item`:
/// those of another one start at the top.
pub fn scrolling(tab: &'static str, item: &str, groups: Vec<Div>) -> Scrolling {
    let groups = div().flex().flex_col().gap_5().p_4().children(groups);
    scroll_bar::page(format!("{tab} {item}"), "Details", groups)
}

pub fn group(title: &'static str, colors: Colors) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .text_sm()
        .child(caption(title, colors))
}

/// A name and its value, each wrapped where it must. Without a name, the value
/// has all the width.
pub fn pair(name: impl Into<SharedString>, value: impl Into<SharedString>, colors: Colors) -> Div {
    let name = name.into();
    div()
        .flex()
        .gap_3()
        .text_xs()
        .when(!name.is_empty(), |pair| {
            pair.child(
                div()
                    .flex_none()
                    .w(gpui::relative(0.34))
                    .text_color(colors.muted)
                    .child(name),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(crate::MONOSPACE)
                .child(value.into()),
        )
}

/// Something to open in the browser, with what it says.
pub fn link(text: impl Into<SharedString>, url: String, colors: Colors) -> AnyElement {
    let text = text.into();
    pressable(text.clone(), format!("Open {url}"), colors)
        .role(Role::Link)
        .rounded_sm()
        .text_color(colors.accent)
        .hover(|link| link.underline())
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(text)
        .into_any_element()
}

/// The group with the address of its pages, and the one over HTTPS where that is on.
pub fn address(url: String, snapshot: &Snapshot, colors: Colors) -> Div {
    let secure = show::over_https(&url, snapshot);
    let secure = secure.map(|url| div().flex().child(link(url.clone(), url, colors)));
    let text = url.trim_start_matches("http://").to_owned();
    let label = format!("Copy {text}");
    let link = link(text, url.clone(), colors);
    let copy = icon_button("copy-address", Icon::Copy, label, colors)
        .flex_none()
        .on_click(move |_: &ClickEvent, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
        });
    group("Address", colors)
        .child(div().flex().items_center().gap_2().child(link).child(copy))
        .children(secure)
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |now| now.as_secs() as i64)
}

/// How long ago one of Docker's times was; empty for never.
pub fn moment(text: &str) -> String {
    Time::parse(text)
        .filter(|time| time.secs > 0)
        .map(|time| show::ago(time.secs, now()))
        .unwrap_or_default()
}

/// A line of code or output, as wide as it is.
pub fn code_line(text: impl Into<SharedString>) -> Div {
    div()
        .px_4()
        .h(px(LINE_HEIGHT))
        .flex_none()
        .font_family(crate::MONOSPACE)
        .text_xs()
        .line_height(px(LINE_HEIGHT))
        .whitespace_nowrap()
        .child(text.into())
}

/// The line under a list of lines.
pub fn bar(colors: Colors) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .h(px(40.))
        .px_4()
        .border_t_1()
        .border_color(colors.border)
        .text_xs()
        .text_color(colors.muted)
}

/// Output as it comes, of one container or of several together.
pub struct LogView {
    logs: Logs,
    /// Whether each line says whose it is.
    named: bool,
    /// Where the lines ended in the last frame, to tell when there are more.
    end: usize,
    scroll: UniformListScrollHandle,
    _news: Subscription,
}

impl LogView {
    /// Follows containers, each by its ID and what to call it. `None`
    /// without a daemon to ask.
    pub fn open(
        store: &Entity<Store>,
        containers: &[(String, String)],
        cx: &mut gpui::App,
    ) -> Option<Entity<Self>> {
        let logs = store.read(cx).live()?.logs(containers);
        let named = containers.len() > 1;
        let store = store.clone();
        Some(cx.new(|cx| Self {
            logs,
            named,
            end: 0,
            scroll: UniformListScrollHandle::new(),
            _news: cx.observe(&store, |_, _, cx| cx.notify()),
        }))
    }

    fn copy(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mut text = String::new();
        for line in &self.logs.lines().lines {
            if self.named {
                text.push_str(&line.source);
                text.push_str("  ");
            }
            text.push_str(&line.text);
            text.push('\n');
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let (count, widest, problem, end) = {
            let lines = self.logs.lines();
            let widest = (0..lines.lines.len())
                .max_by_key(|&at| lines.lines[at].source.len() + lines.lines[at].text.len());
            let end = lines.lines.len() + lines.dropped;
            (lines.lines.len(), widest, lines.problem.clone(), end)
        };
        if count == 0 {
            let text = problem.unwrap_or_default();
            // It is said at once, and may only be about to come.
            let nothing = engine::message("No output yet", text, colors);
            return late(nothing).into_any_element();
        }
        // New lines pull the view along, unless the user went up to read.
        if end != self.end {
            self.end = end;
            if self.scroll.is_scrolled_to_end().unwrap_or(true) {
                self.scroll.scroll_to_bottom();
            }
        }
        let list = uniform_list(
            "log-lines",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let colors = Colors::get(cx);
                let lines = this.logs.lines();
                range
                    .filter_map(|at| lines.lines.get(at))
                    .map(|line| {
                        let text = code_line(line.text.clone())
                            .when(line.is_error, |row| row.text_color(colors.bad));
                        if !this.named {
                            return text;
                        }
                        let source = SharedString::from(line.source.to_string());
                        div()
                            .flex()
                            .child(
                                code_line(source)
                                    .pr_0()
                                    .w(px(110.))
                                    .overflow_hidden()
                                    .text_color(colors.muted),
                            )
                            .child(text)
                    })
                    .collect()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest)
        .track_scroll(&self.scroll)
        .size_full()
        .pt_2()
        .pb_2();
        let list = scroll_bar::list("logs", "Logs", &self.scroll, list);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(list)
            .child(
                bar(colors).child(list::count("lines", count)).child(
                    button("copy-logs", "Copy All", colors).on_click(cx.listener(Self::copy)),
                ),
            )
            .into_any_element()
    }
}

/// The longest line drawn whole: a file may be a single one.
const WIDEST: usize = 2000;

/// Text that does not change, line by line.
pub fn lines(lines: Arc<Vec<SharedString>>, scroll: &UniformListScrollHandle) -> Scrolling {
    let widest = (0..lines.len()).max_by_key(|&at| lines[at].len().min(WIDEST));
    let list = uniform_list("code-lines", lines.len(), move |range, _, _| {
        range
            .filter_map(|at| lines.get(at))
            .map(|line| {
                let end = line.floor_char_boundary(WIDEST);
                if end == line.len() && !line.contains('\t') {
                    return code_line(line.clone());
                }
                code_line(line[..end].replace('\t', "    "))
            })
            .collect::<Vec<_>>()
    })
    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
    .with_width_from_item(widest)
    .track_scroll(scroll)
    .size_full()
    .pt_2()
    .pb_2();
    scroll_bar::list("code", "Text", scroll, list)
}

/// Text that does not change, line by line, with a button to copy it.
pub fn code(
    title: &'static str,
    lines: Arc<Vec<SharedString>>,
    scroll: &UniformListScrollHandle,
    colors: Colors,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(self::lines(lines.clone(), scroll)),
        )
        .child(
            bar(colors)
                .child(title)
                .child(
                    button("copy-code", "Copy All", colors).on_click(move |_, _, cx| {
                        let text = lines.join("\n");
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }),
                ),
        )
        .into_any_element()
}

/// Facts about an item, by group: what a [`FactsPane`] shows.
pub type Facts = Vec<(&'static str, Vec<(String, String)>)>;

/// Commands that do what the app does not.
pub struct ToCopy {
    pub title: &'static str,
    pub about: String,
    pub texts: Vec<String>,
}

impl ToCopy {
    fn render(self, colors: Colors) -> Div {
        let texts = self.texts.into_iter().enumerate().map(|(at, text)| {
            let copied = text.clone();
            let copy = icon_button(("copy", at), Icon::Copy, format!("Copy {text}"), colors)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                });
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(crate::MONOSPACE)
                        .text_xs()
                        .child(text),
                )
                .child(copy)
        });
        let about = div().text_xs().text_color(colors.muted).child(self.about);
        group(self.title, colors).child(about).children(texts)
    }
}

/// Where something answers on this computer.
pub struct Here {
    /// Each with the page that a browser finds there, if any.
    pub at: Vec<(String, Option<String>)>,
    /// Why it does not on others, in a sentence each.
    pub not: Vec<String>,
}

impl Here {
    fn render(self, colors: Colors) -> Div {
        let at = self.at.into_iter().map(|(text, url)| match url {
            Some(url) => link(text, url, colors),
            None => div().child(text).into_any_element(),
        });
        let not = self.not.into_iter();
        let not = not.map(|why| div().text_xs().text_color(colors.bad).child(why));
        group("On this computer", colors)
            .child(div().flex().flex_wrap().gap_4().children(at))
            .children(not)
    }
}

/// A kind whose items have nothing more to show than facts.
pub trait HasFacts: Kind {
    /// A line about it, under its name.
    fn about(item: &Self::Item, snapshot: &Snapshot) -> String;
    fn facts(item: &Self::Item, snapshot: &Snapshot) -> Facts;
    /// What there is to copy, for use in a terminal.
    fn to_copy(_: &Self::Item, _: &Snapshot) -> Option<ToCopy> {
        None
    }
    /// Where its pages are by its name, for what has any.
    fn address(_: &Self::Item, _: &Snapshot) -> Option<String> {
        None
    }
    /// Where it answers on this computer, for what does.
    fn here(_: &Self::Item, _: &Snapshot) -> Option<Here> {
        None
    }
    /// Where its files are, for what has any.
    fn place(_: &Self::Item) -> Option<Place> {
        None
    }
    /// What can be done with it here besides, under all else. On this computer only.
    fn more(_: &Self::Item, _: &mut Context<FactsPane<Self>>) -> Option<Div> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Overview,
    Files,
}

/// The tab with the files of an item that has any.
pub const FILES: &str = "Files";
const TABS: [(Tab, &str); 2] = [(Tab::Overview, "Overview"), (Tab::Files, FILES)];

pub struct FactsPane<K: HasFacts> {
    store: Entity<Store>,
    id: String,
    tab: Tab,
    files: Option<Entity<Browser>>,
    /// Why something that it was asked for did not work.
    problem: Option<SharedString>,
    _kind: std::marker::PhantomData<K>,
    _news: Subscription,
}

impl<K: HasFacts> EventEmitter<PaneEvent> for FactsPane<K> {}

impl<K: HasFacts> Pane for FactsPane<K> {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        Self {
            _news: cx.observe(&store, |_, _, cx| cx.notify()),
            _kind: std::marker::PhantomData,
            store,
            id,
            tab: Tab::Overview,
            files: None,
            problem: None,
        }
    }

    /// Shows another item, in the same tab.
    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.id = id;
        self.files = None;
        self.problem = None;
        self.select(self.tab, cx);
    }

    fn look(&mut self, tab: &'static str, cx: &mut Context<Self>) {
        if let Some((tab, _)) = TABS.iter().find(|(_, title)| *title == tab) {
            self.select(*tab, cx);
        }
    }
}

impl<K: HasFacts> FactsPane<K> {
    #[cfg(test)]
    pub fn shows_files(&self) -> bool {
        self.tab == Tab::Files && self.files.is_some()
    }

    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Files && self.files.is_none() {
            let item = K::get(self.store.read(cx).snapshot(), &self.id);
            self.files = item.and_then(|item| {
                let (place, name) = (K::place(&item)?, K::name(&item));
                let store = self.store.clone();
                Some(cx.new(|cx| Browser::new(store, place, name, cx)))
            });
        }
        cx.notify();
    }

    /// Asks for something about its item. `what` is what could not be done, if it cannot.
    pub fn act(&mut self, action: Action, what: &str, cx: &mut Context<Self>) {
        let done = self.store.read(cx).act(action);
        let (what, id) = (what.to_owned(), self.id.clone());
        self.problem = None;
        cx.spawn(async move |this, cx| {
            if let Err(error) = done.await {
                let _ = this.update(cx, |this, cx| {
                    // Another one may show by now.
                    if this.id == id {
                        this.problem = Some(format!("Could not {what}: {error}").into());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }
}

impl<K: HasFacts> Render for FactsPane<K> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let snapshot = self.store.read(cx).snapshot();
        let Some(item) = K::get(snapshot, &self.id) else {
            return div().size_full().into_any_element();
        };
        let about = K::about(&item, snapshot);
        let groups = K::facts(&item, snapshot)
            .into_iter()
            .map(|(title, facts)| {
                let facts = facts.into_iter().filter(|(_, value)| !value.is_empty());
                (title, facts.collect::<Vec<_>>())
            })
            .filter(|(_, facts)| !facts.is_empty())
            .map(|(title, facts)| {
                let pairs = facts
                    .into_iter()
                    .map(|(name, value)| pair(name, value, colors));
                group(title, colors).children(pairs)
            });
        let named = K::address(&item, snapshot).map(|url| address(url, snapshot, colors));
        let here = K::here(&item, snapshot).map(|here| here.render(colors));
        let copies = K::to_copy(&item, snapshot).map(|copies| copies.render(colors));
        let first = named.into_iter().chain(here).chain(copies);
        let mut groups: Vec<_> = first.chain(groups).collect();
        let is_here = self.store.read(cx).elsewhere().is_none();
        // Files are read by the agent, which is only in our own engine.
        let place = K::place(&item).filter(|_| is_here);
        let tabs = place.map(|_| self::tabs(&TABS, self.tab, Self::select, cx));
        groups.extend(is_here.then(|| K::more(&item, cx)).flatten());
        let content = match (self.tab, &self.files) {
            (Tab::Files, Some(files)) => files.clone().into_any_element(),
            _ => scrolling("facts", &self.id, groups).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header(
                K::name(&item),
                None,
                about,
                Can::of(self.store.read(cx), K::NAME, &self.id, K::verbs(&item)),
                window,
                cx,
            ))
            .children(self.problem.clone().map(|problem| {
                problem_bar(problem, colors).child(
                    icon_button("dismiss", Icon::Close, "Dismiss", colors).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.problem = None;
                            cx.notify();
                        },
                    )),
                )
            }))
            .children(tabs)
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}
