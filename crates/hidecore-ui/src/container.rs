//! One container up close: what it is made of, its output as it comes, its files,
//! and everything Docker says about it.

use std::sync::Arc;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Subscription,
    Task, UniformListScrollHandle, Window, div, prelude::*,
};
use hidecore_client::files::Place;
use hidecore_client::live::Watching;
use hidecore_client::model::{Container, Details, Usage};
use hidecore_client::show::{self, Size};
use hidecore_core::model::EngineState;

use crate::containers::Containers;
use crate::engine;
use crate::files::Browser;
use crate::list::Kind;
use crate::pane::{self, LogView, Pane, PaneEvent, group, moment, pair};
use crate::store::Store;
use crate::theme::Colors;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Overview,
    Logs,
    Files,
    Environment,
    Labels,
    Inspect,
}

const TABS: [(Tab, &str); 6] = [
    (Tab::Overview, "Overview"),
    (Tab::Logs, "Logs"),
    (Tab::Files, "Files"),
    (Tab::Environment, "Environment"),
    (Tab::Labels, "Labels"),
    (Tab::Inspect, "Inspect"),
];

pub struct ContainerPane {
    store: Entity<Store>,
    id: String,
    /// As the list last had it: the details are read again when it changes.
    container: Option<Container>,
    tab: Tab,
    details: Option<Result<Arc<Details>, SharedString>>,
    /// The lines of [`Details::inspect`].
    inspect: Arc<Vec<SharedString>>,
    logs: Option<Entity<LogView>>,
    files: Option<Entity<Browser>>,
    inspect_scroll: UniformListScrollHandle,
    usage: Option<Usage>,
    watching: Option<(Watching, Task<()>)>,
    reading: Option<Task<()>>,
    _news: Subscription,
}

impl EventEmitter<PaneEvent> for ContainerPane {}

impl Pane for ContainerPane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx));
        let mut pane = Self {
            store,
            id: String::new(),
            container: None,
            tab: Tab::Overview,
            details: None,
            inspect: Arc::default(),
            logs: None,
            files: None,
            inspect_scroll: UniformListScrollHandle::new(),
            usage: None,
            watching: None,
            reading: None,
            _news: news,
        };
        pane.show(id, cx);
        pane
    }

    /// Shows another container, in the same tab.
    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.id = id;
        self.container = None;
        self.details = None;
        self.inspect = Arc::default();
        self.logs = None;
        self.files = None;
        self.usage = None;
        self.watching = None;
        self.refresh(cx);
        self.select(self.tab, cx);
    }

    fn look(&mut self, tab: &'static str, cx: &mut Context<Self>) {
        if let Some((tab, _)) = TABS.iter().find(|(_, title)| *title == tab) {
            self.select(*tab, cx);
        }
    }
}

impl ContainerPane {
    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Logs && self.logs.is_none() {
            let container = [(self.id.clone(), String::new())];
            self.logs = LogView::open(&self.store, &container, cx);
        }
        if tab == Tab::Files
            && self.files.is_none()
            && let Some(container) = &self.container
        {
            let id = container.id.clone();
            let (store, name) = (self.store.clone(), container.name.clone());
            let files = cx.new(|cx| Browser::new(store, Place::Container { id }, name, cx));
            self.files = Some(files);
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.store.read(cx).snapshot();
        let running = snapshot.engine == Some(EngineState::Running);
        // Asked for the first time, it has a paused engine go on.
        let answers = snapshot.engine.is_some_and(EngineState::is_up);
        let container = snapshot.container(&self.id).cloned();
        let up = container.as_ref().is_some_and(|one| one.state.is_up());
        let changed = container != self.container;
        self.container = container;
        let first = answers && self.details.is_none() && self.reading.is_none();
        if (first || (running && changed)) && self.container.is_some() {
            self.read_details(cx);
        }
        if !(running && up) {
            self.watching = None;
            self.usage = None;
        } else if self.watching.is_none() {
            self.watch_usage(cx);
        }
        cx.notify();
    }

    fn read_details(&mut self, cx: &mut Context<Self>) {
        let (tell, told) = oneshot::channel();
        let Some(live) = self.store.read(cx).live() else {
            return;
        };
        live.details(&self.id, move |details| {
            let _ = tell.send(details);
        });
        // One reading at a time: a newer one takes the place of this one.
        self.reading = Some(cx.spawn(async move |this, cx| {
            let Ok(details) = told.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.details = Some(match details {
                    Ok(details) => {
                        let lines = details.inspect.lines();
                        this.inspect = Arc::new(
                            lines
                                .map(|line| SharedString::from(line.to_owned()))
                                .collect(),
                        );
                        Ok(Arc::new(details))
                    }
                    Err(error) => Err(error.to_string().into()),
                });
                cx.notify();
            });
        }));
    }

    fn watch_usage(&mut self, cx: &mut Context<Self>) {
        let Some(live) = self.store.read(cx).live() else {
            return;
        };
        let (tell, mut told) = mpsc::unbounded();
        let watching = live.usage(&self.id, move |usage| {
            let _ = tell.unbounded_send(usage);
        });
        let follow = cx.spawn(async move |this, cx| {
            while let Some(usage) = told.next().await {
                let updated = this.update(cx, |this: &mut Self, cx| {
                    this.usage = Some(usage);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        self.watching = Some((watching, follow));
    }

    fn render_overview(&self, container: &Container, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let snapshot = self.store.read(cx).snapshot();
        let address = show::address(container, snapshot);
        let mut groups: Vec<_> = address
            .map(|url| pane::address(url, snapshot, colors))
            .into_iter()
            .collect();
        if !container.ports.is_empty() {
            let lost = |port| show::lost(port, &snapshot.lost_ports);
            let ports = container.ports.iter().map(|port| {
                let text = show::port(port);
                // Something else answers on this computer's.
                let here = snapshot.far.is_none();
                let url = show::port_address(port, &snapshot.lost_ports);
                match url.filter(|_| here) {
                    Some(url) => pane::link(text, url, colors),
                    None => div().child(text).into_any_element(),
                }
            });
            let why = container.ports.iter().filter_map(lost).map(|lost| {
                let why = show::why_lost(lost);
                div().text_xs().text_color(colors.bad).child(why)
            });
            groups.push(
                group("Ports", colors)
                    .child(div().flex().flex_wrap().gap_4().children(ports))
                    .children(why),
            );
        }
        let details = self
            .details
            .as_ref()
            .and_then(|details| details.as_ref().ok());
        if let Some(details) = details {
            if !details.mounts.is_empty() {
                let mounts = details.mounts.iter().map(|mount| {
                    let writable = if mount.writable { "" } else { ", read-only" };
                    pair(
                        mount.target.clone(),
                        format!("{} ({}{writable})", mount.source, mount.kind),
                        colors,
                    )
                });
                groups.push(group("Mounts", colors).children(mounts));
            }
            if !details.addresses.is_empty() {
                let networks = details
                    .addresses
                    .iter()
                    .map(|(name, address)| pair(name.clone(), address.clone(), colors));
                groups.push(group("Networks", colors).children(networks));
            }
        }
        let mut facts = vec![("Image", container.image.clone())];
        if let Some(project) = container.project() {
            let service = container.service().unwrap_or_default();
            facts.push(("Project", format!("{project}, service {service}")));
        }
        if let Some(details) = details {
            facts.push(("Command", details.command.clone()));
            facts.push(("Working folder", details.working_dir.clone()));
            facts.push(("Restart policy", details.restart_policy.clone()));
            facts.push(("Started", moment(&details.started)));
            if !container.state.is_up() {
                facts.push(("Ended", moment(&details.finished)));
            }
        }
        facts.push(("ID", container.id.chars().take(12).collect()));
        let facts = facts
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| pair(name, value, colors));
        groups.push(group("Container", colors).children(facts));
        pane::scrolling("overview", &container.id, groups).into_any_element()
    }

    fn render_pairs(
        &self,
        id: &'static str,
        pairs: Vec<(String, String)>,
        nothing: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::get(cx);
        if pairs.is_empty() {
            return engine::message(nothing, "", colors).into_any_element();
        }
        let rows = pairs
            .into_iter()
            .map(|(name, value)| pair(name, value, colors));
        let rows = vec![div().flex().flex_col().gap_1p5().children(rows)];
        pane::scrolling(id, &self.id, rows).into_any_element()
    }
}

impl Render for ContainerPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let Some(container) = self.container.clone() else {
            return div().size_full().into_any_element();
        };
        let details = match &self.details {
            Some(Ok(details)) => Some(details.clone()),
            _ => None,
        };
        let content = match (self.tab, details) {
            (Tab::Overview, _) => self.render_overview(&container, cx),
            (Tab::Logs, _) => match self.logs.clone() {
                Some(logs) => logs.into_any_element(),
                None => div().into_any_element(),
            },
            (Tab::Files, _) => match self.files.clone() {
                Some(files) => files.into_any_element(),
                None => div().into_any_element(),
            },
            (Tab::Labels, _) => {
                let labels = container.labels.clone().into_iter().collect();
                self.render_pairs("labels", labels, "It has no labels", cx)
            }
            (Tab::Environment, Some(details)) => {
                let environment = details.environment.clone();
                self.render_pairs("environment", environment, "Its environment is empty", cx)
            }
            (Tab::Inspect, Some(_)) => pane::code(
                "docker inspect",
                self.inspect.clone(),
                &self.inspect_scroll,
                colors,
            ),
            (Tab::Environment | Tab::Inspect, None) => match &self.details {
                Some(Err(error)) => {
                    engine::message("Docker did not say", error.clone(), colors).into_any_element()
                }
                _ => engine::waiting("Asking Docker", "", colors),
            },
        };
        let usage = self
            .usage
            .map(|usage| format!("{} CPU · {}", show::percent(usage.cpus), Size(usage.memory)));
        let usage = usage.unwrap_or_default();
        // Files are read by the agent, which is only in our own engine.
        let is_far = self.store.read(cx).elsewhere().is_some();
        let tabs = TABS.into_iter();
        let tabs = tabs.filter(|(tab, _)| !(is_far && *tab == Tab::Files));
        let tabs: Vec<_> = tabs.collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane::header(
                container.name.clone(),
                Some(show::state(&container)),
                usage,
                pane::Can::of(
                    self.store.read(cx),
                    Containers::NAME,
                    &container.id,
                    Containers::verbs(&container),
                ),
                window,
                cx,
            ))
            .child(pane::tabs(&tabs, self.tab, Self::select, cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}
