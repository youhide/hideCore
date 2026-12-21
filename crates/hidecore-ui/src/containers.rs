//! The Containers section: the table, what can be done to each container,
//! and the pane with one of them up close.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    ClickEvent, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, PromptButton, PromptLevel,
    Render, SharedString, Subscription, UniformListScrollHandle, Window, div, prelude::*,
    uniform_list,
};
use hidecore_client::live::Action;
use hidecore_client::model::{Container, ContainerState};
use hidecore_client::show::{self, ContainerColumn};

use crate::container::{ContainerPane, PaneEvent};
use crate::engine;
use crate::icons::Icon;
use crate::store::Store;
use crate::table::{self, Width};
use crate::theme::Colors;
use crate::widgets::{dot, icon_button, problem_bar};

const COLUMNS: [(ContainerColumn, &str, Width); 5] = [
    (ContainerColumn::Name, "Name", Width::Share),
    (ContainerColumn::State, "State", Width::Fixed(110.)),
    (ContainerColumn::Image, "Image", Width::Share),
    (ContainerColumn::Ports, "Ports", Width::Fixed(130.)),
    (ContainerColumn::Created, "Created", Width::Fixed(120.)),
];
const ACTIONS: Width = Width::Fixed(100.);

/// What the user can do to a container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Start,
    Resume,
    Stop,
    Restart,
    Delete,
}

impl Verb {
    /// What makes sense for a container in `state`, but for deleting, which
    /// always does.
    pub fn of(state: ContainerState) -> &'static [Self] {
        match state {
            ContainerState::Paused => &[Self::Resume, Self::Stop],
            state if state.is_up() => &[Self::Stop, Self::Restart],
            ContainerState::Dead => &[],
            _ => &[Self::Start],
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Resume => "Resume",
            Self::Stop => "Stop",
            Self::Restart => "Restart",
            Self::Delete => "Delete",
        }
    }

    /// While it is being done.
    fn doing(self) -> &'static str {
        match self {
            Self::Start => "Starting",
            Self::Resume => "Resuming",
            Self::Stop => "Stopping",
            Self::Restart => "Restarting",
            Self::Delete => "Deleting",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Start | Self::Resume => Icon::Play,
            Self::Stop => Icon::Stop,
            Self::Restart => Icon::Restart,
            Self::Delete => Icon::Trash,
        }
    }

    fn action(self, id: String) -> Action {
        match self {
            Self::Start => Action::StartContainer(id),
            Self::Resume => Action::UnpauseContainer(id),
            Self::Stop => Action::StopContainer(id),
            Self::Restart => Action::RestartContainer(id),
            Self::Delete => Action::RemoveContainer(id),
        }
    }
}

pub struct Containers {
    store: Entity<Store>,
    filter: String,
    sort: (ContainerColumn, bool),
    /// What the table shows: found by the filter, in order.
    shown: Vec<Container>,
    selected: Option<String>,
    pane: Option<(Entity<ContainerPane>, Subscription)>,
    /// What is being done, by container.
    busy: HashMap<String, Verb>,
    problem: Option<SharedString>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _news: Subscription,
}

impl Containers {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx));
        Self {
            store,
            filter: String::new(),
            sort: (ContainerColumn::Name, false),
            shown: Vec::new(),
            selected: None,
            pane: None,
            busy: HashMap::new(),
            problem: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            _news: news,
        }
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.filter = filter.to_owned();
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.store.read(cx).snapshot();
        let (column, descending) = self.sort;
        self.shown = show::containers(&snapshot.containers, &self.filter, column, descending);
        // The pane stays while its container exists, found or not.
        if let Some(id) = &self.selected
            && snapshot.loaded
            && snapshot.container(id).is_none()
        {
            self.selected = None;
            self.pane = None;
        }
        cx.notify();
    }

    fn sort_by(&mut self, column: ContainerColumn, cx: &mut Context<Self>) {
        let again = self.sort == (column, false);
        self.sort = (column, again);
        self.refresh(cx);
    }

    fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&id) {
            return;
        }
        match &self.pane {
            Some((pane, _)) => pane.update(cx, |pane, cx| pane.show(id.clone(), cx)),
            None => {
                let store = self.store.clone();
                let pane = cx.new(|cx| ContainerPane::new(store, id.clone(), cx));
                let events = cx.subscribe_in(&pane, window, Self::pane_asked);
                self.pane = Some((pane, events));
            }
        }
        self.selected = Some(id);
        cx.notify();
    }

    fn pane_asked(
        &mut self,
        _: &Entity<ContainerPane>,
        event: &PaneEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PaneEvent::Close => self.close_pane(window, cx),
            PaneEvent::Do(verb) => {
                if let Some(id) = self.selected.clone() {
                    self.ask(*verb, id, window, cx);
                }
            }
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
            .position(|one| Some(&one.id) == self.selected.as_ref());
        if let Some(index) = table::moved(event, index, self.shown.len()) {
            self.select(self.shown[index].id.clone(), window, cx);
            table::reveal(&self.scroll, index);
        } else {
            match (event.keystroke.key.as_str(), self.selected.clone()) {
                ("escape", Some(_)) => self.close_pane(window, cx),
                ("delete" | "backspace", Some(id)) => self.ask(Verb::Delete, id, window, cx),
                _ => return,
            }
        }
        cx.stop_propagation();
    }

    /// Does what was asked, after a question when it cannot be undone.
    fn ask(&mut self, verb: Verb, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.contains_key(&id) {
            return;
        }
        let snapshot = self.store.read(cx).snapshot();
        let Some(container) = snapshot.container(&id) else {
            return;
        };
        if verb != Verb::Delete {
            self.act(verb, id, cx);
            return;
        }
        let running = if container.state.is_up() {
            "It runs now, and will be killed. "
        } else {
            ""
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete the container {}?", container.name),
            Some(&format!(
                "{running}What it wrote outside its volumes is lost. The volumes and the image stay."
            )),
            &[PromptButton::ok("Delete"), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.act(Verb::Delete, id, cx));
            }
        })
        .detach();
    }

    fn act(&mut self, verb: Verb, id: String, cx: &mut Context<Self>) {
        let name = self
            .store
            .read(cx)
            .snapshot()
            .container(&id)
            .map(|one| one.name.clone())
            .unwrap_or_default();
        let done = self.store.read(cx).act(verb.action(id.clone()));
        self.busy.insert(id.clone(), verb);
        self.problem = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&id);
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
        columns: &[(ContainerColumn, &'static str, Width)],
        now: i64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let container = &self.shown[index];
        let id = container.id.clone();
        let busy = self.busy.get(&id).copied();
        let (mut state, mut mood) = show::state(container);
        if let Some(verb) = busy {
            (state, mood) = (verb.doing().to_owned(), show::Mood::Waiting);
        }
        let label = format!("{}, {state}, {}", container.name, container.image);
        let selected = self.selected.as_ref() == Some(&id);
        let cells = columns.iter().map(|(column, _, width)| {
            let cell = table::cell(*width);
            match column {
                ContainerColumn::Name => cell.child(container.name.clone()),
                ContainerColumn::State => cell
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(dot(mood, colors))
                    .child(state.clone()),
                ContainerColumn::Image => cell
                    .text_ellipsis_start()
                    .text_color(colors.muted)
                    .child(show::image(&container.image).to_owned()),
                ContainerColumn::Ports => cell
                    .text_color(colors.muted)
                    .child(show::published(container)),
                ContainerColumn::Created => cell
                    .text_color(colors.muted)
                    .child(show::ago(container.created, now)),
            }
        });
        let verbs = Verb::of(container.state).iter().chain(&[Verb::Delete]);
        let buttons: Vec<_> = verbs
            .filter(|_| busy.is_none())
            .map(|&verb| {
                let id = id.clone();
                let label = format!("{} {}", verb.name(), container.name);
                icon_button(verb.name(), verb.icon(), label, colors)
                    // The arrows reach the row, and its pane has them too.
                    .tab_stop(false)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.ask(verb, id.clone(), window, cx);
                    }))
            })
            .collect();
        table::row(index, self.shown.len(), label, selected, colors)
            .children(cells)
            .child(
                table::cell(ACTIONS)
                    .pr_0()
                    .flex()
                    .justify_end()
                    .children(buttons),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(id.clone(), window, cx);
            }))
    }

    fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        // Next to the pane there is room for the essential.
        let columns: Vec<_> = COLUMNS
            .into_iter()
            .take(if self.pane.is_some() {
                2
            } else {
                COLUMNS.len()
            })
            .collect();
        let headers = columns.iter().map(|&(column, title, width)| {
            let sorted = (self.sort.0 == column).then_some(self.sort.1);
            table::header(
                title,
                width,
                sorted,
                colors,
                cx.listener(move |this, _: &ClickEvent, _, cx| this.sort_by(column, cx)),
            )
        });
        let count = self.shown.len();
        let headers: Vec<_> = headers.collect();
        let rows = uniform_list(
            "containers",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |now| now.as_secs() as i64);
                range
                    // The list may have shrunk since it was laid out.
                    .filter(|index| *index < this.shown.len())
                    .map(|index| this.row(index, &columns, now, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let empty = count == 0;
        let (title, text) = if self.filter.trim().is_empty() {
            ("No containers yet", "Try: docker run -d -p 8080:80 nginx")
        } else {
            ("Nothing found", "No container matches the search.")
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                table::header_row(colors)
                    .children(headers)
                    .child(table::cell(ACTIONS)),
            )
            .child(
                table::body("table", "Containers", count, &self.focus, colors)
                    .on_key_down(cx.listener(Self::on_key))
                    .when(!empty, |body| body.child(rows))
                    .when(empty, |body| {
                        body.child(engine::message(title, text, colors))
                    }),
            )
    }
}

impl Render for Containers {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let instead = engine::instead_of_list(&self.store, cx);
        let content = match instead {
            Some(instead) => instead,
            None => div()
                .flex()
                .size_full()
                .child(self.render_table(cx))
                .children(self.pane.as_ref().map(|(pane, _)| {
                    div()
                        .flex_none()
                        .w(gpui::relative(0.56))
                        .h_full()
                        .border_l_1()
                        .border_color(colors.border)
                        .child(pane.clone())
                }))
                .into_any_element(),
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
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(content),
            )
    }
}
