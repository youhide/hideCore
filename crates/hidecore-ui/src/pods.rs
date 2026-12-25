//! The Pods section, which is there while Kubernetes is on (ADR 0038).

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window, div,
    prelude::*,
};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::pods::{self, PodColumn as Column};
use hidecore_client::shell::Place;
use hidecore_client::show;
use hidecore_core::kubernetes::{Pod, PodContainer};

use crate::engine;
use crate::extra::{Does, Extra, Offer};
use crate::form::NoForm;
use crate::icons::Icon;
use crate::list::{Cell, Kind, Verb};
use crate::pane::{self, LogView, Pane, PaneEvent, group, now, pair};
use crate::store::{Deed, Store};
use crate::table::Width;
use crate::theme::Colors;

pub struct Pods;

/// What Kubernetes brings for itself is only looked at.
pub const KUBERNETES_OWN: &str = "Kubernetes' own";

/// Opens a shell in a container of the pod, in the user's terminal.
fn shell(pod: &Pod, container: Option<&PodContainer>) -> Action {
    let id = container.and_then(|one| one.id.clone());
    Action::OpenShell(Place::Pod {
        id: id.unwrap_or_default(),
        name: pod.name.clone(),
    })
}

impl Kind for Pods {
    type Item = Pod;
    type Column = Column;
    type Pane = PodPane;
    type Form = NoForm;

    const NAME: &'static str = "pods";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(170.)),
        (Column::Namespace, "Namespace", Width::Fixed(130.)),
        (Column::Restarts, "Restarts", Width::Fixed(80.)),
        (Column::Created, "Created", Width::Fixed(120.)),
    ];
    const VERBS: usize = 2;
    const SHELL: bool = true;
    const HINT: &'static str = "Try: kubectl create deployment web --image nginx";

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Pod> {
        pods::pods(snapshot, filter, column, descending)
    }

    fn is_known(snapshot: &Snapshot) -> bool {
        snapshot.cluster.known
    }

    fn instead(store: &Entity<Store>, cx: &App) -> Option<AnyElement> {
        engine::instead_of_cluster(store, cx)
    }

    fn id(pod: &Pod) -> &str {
        &pod.id
    }

    fn name(pod: &Pod) -> String {
        pod.name.clone()
    }

    fn cell(pod: &Pod, column: Column, _: &Snapshot, now: i64) -> Cell {
        match column {
            Column::Name if pod.system => Cell::Muted(pod.name.clone()),
            Column::Name => Cell::Text(pod.name.clone()),
            Column::State => Cell::State(pod.state.clone(), pods::mood(pod)),
            Column::Namespace => Cell::Muted(pod.namespace.clone()),
            Column::Restarts => Cell::Muted(match pod.restarts {
                0 => String::new(),
                times => times.to_string(),
            }),
            Column::Created => Cell::Muted(show::ago(pod.created, now)),
        }
    }

    fn verbs(pod: &Pod) -> Vec<Verb> {
        let shell = pods::main_container(pod).map(|_| Verb::Shell);
        let delete = (!pod.system).then_some(Verb::Delete);
        shell.into_iter().chain(delete).collect()
    }

    fn refused(pod: &Pod) -> Vec<(Verb, &'static str)> {
        let own = pod.system.then_some((Verb::Delete, KUBERNETES_OWN));
        own.into_iter().collect()
    }

    fn extras(pod: &Pod, _: &Snapshot) -> Vec<Extra> {
        let up = pod.containers.iter();
        let up: Vec<_> = up.filter(|one| one.running && one.id.is_some()).collect();
        let mut offers = Vec::new();
        if up.len() > 1 {
            let each = up.into_iter().map(|one| {
                let (pod, of) = (pod.clone(), one.clone());
                let what = format!("open a shell in {}", one.name);
                let ask = move || shell(&pod, Some(&of)).into();
                Offer::ask(one.name.clone(), Verb::Shell.doing(), what, ask).into()
            });
            let shells = Offer::open("Open a Shell In", each.collect(), "none runs");
            offers.push(shells.icon(Icon::Terminal).into());
        }
        let logs = Offer::new(LOGS, Does::Look(LOGS)).icon(Icon::File);
        offers.push(logs.into());
        offers
    }

    fn action(verb: Verb, pod: &Pod) -> Deed {
        match verb {
            Verb::Delete => Action::DeletePod {
                namespace: pod.namespace.clone(),
                name: pod.name.clone(),
                id: pod.id.clone(),
            },
            _ => shell(pod, pods::main_container(pod)),
        }
        .into()
    }

    fn question(_: Verb, pod: &Pod) -> (String, String) {
        (
            format!("Delete the pod {}?", pod.name),
            pods::before_delete(pod),
        )
    }

    fn lost(_: Verb, _: &[Pod]) -> String {
        "What made a pod makes a new one in its place; nothing does for one that you made by \
         itself. What they wrote outside their volumes is lost."
            .to_owned()
    }
}

const LOGS: &str = "Logs";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Overview,
    Logs,
}

const TABS: [(Tab, &str); 2] = [(Tab::Overview, "Overview"), (Tab::Logs, LOGS)];

/// One pod up close.
pub struct PodPane {
    store: Entity<Store>,
    id: String,
    tab: Tab,
    logs: Option<Entity<LogView>>,
    /// The containers that those are of, by ID and name.
    followed: Vec<(String, String)>,
    _news: Subscription,
}

impl EventEmitter<PaneEvent> for PodPane {}

impl Pane for PodPane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        Self {
            _news: cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx)),
            store,
            id,
            tab: Tab::Overview,
            logs: None,
            followed: Vec::new(),
        }
    }

    /// Shows another one, in the same tab.
    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.id = id;
        self.logs = None;
        self.refresh(cx);
    }

    fn look(&mut self, tab: &'static str, cx: &mut Context<Self>) {
        if let Some((tab, _)) = TABS.iter().find(|(_, title)| *title == tab) {
            self.select(*tab, cx);
        }
    }
}

impl PodPane {
    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.refresh(cx);
    }

    fn pod(&self, cx: &App) -> Option<Pod> {
        Pods::get(self.store.read(cx).snapshot(), &self.id)
    }

    /// A container that starts again is another one for Docker.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.tab == Tab::Logs
            && let Some(pod) = self.pod(cx)
        {
            let containers = pod.containers.into_iter();
            let containers: Vec<_> = containers
                .filter_map(|one| Some((one.id?, one.name)))
                .collect();
            if self.logs.is_none() || containers != self.followed {
                let any = !containers.is_empty();
                self.logs = any
                    .then(|| LogView::open(&self.store, &containers, cx))
                    .flatten();
                self.followed = containers;
            }
        }
        cx.notify();
    }

    fn render_overview(&self, pod: &Pod, colors: Colors) -> AnyElement {
        let why = pod.why.clone().map(|why| {
            let color = match pods::mood(pod) {
                show::Mood::Bad => colors.bad,
                _ => colors.muted,
            };
            div().text_sm().text_color(color).child(why)
        });
        let containers = pod.containers.iter().map(|one| {
            let state = pods::container_state(one);
            pair(one.name.clone(), format!("{}, {state}", one.image), colors)
        });
        let made = pod.owner.as_ref();
        let made = made.map(|owner| format!("the {} {}", pods::spaced(&owner.kind), owner.name));
        let restarts = match pod.restarts {
            0 => String::new(),
            times => times.to_string(),
        };
        let own = if pod.system { KUBERNETES_OWN } else { "" };
        let facts = [
            ("Namespace", pod.namespace.clone()),
            ("Made by", made.unwrap_or_default()),
            ("Restarts", restarts),
            ("Created", show::ago(pod.created, now())),
            ("Whose", own.to_owned()),
            ("ID", pod.id.clone()),
        ];
        let facts = facts.into_iter().filter(|(_, value)| !value.is_empty());
        let facts = facts.map(|(name, value)| pair(name, value, colors));
        let groups = why.into_iter().chain([
            group("Containers", colors).children(containers),
            group("Pod", colors).children(facts),
        ]);
        pane::scrolling("overview", &pod.id, groups.collect()).into_any_element()
    }
}

impl Render for PodPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let Some(pod) = self.pod(cx) else {
            return div().size_full().into_any_element();
        };
        let content = match (self.tab, &self.logs) {
            (Tab::Overview, _) => self.render_overview(&pod, colors),
            (Tab::Logs, Some(logs)) => logs.clone().into_any_element(),
            (Tab::Logs, None) => engine::message(
                "Nothing yet",
                "No container of this pod has started.",
                colors,
            )
            .into_any_element(),
        };
        let can = pane::Can::of(self.store.read(cx), Pods::NAME, &pod.id, Pods::verbs(&pod));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane::header(
                pod.name.clone(),
                Some((pod.state.clone(), pods::mood(&pod))),
                pod.namespace.clone(),
                can,
                window,
                cx,
            ))
            .child(pane::tabs(&TABS, self.tab, Self::select, cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
