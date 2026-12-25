//! The Projects section: each Compose project as one item, with its
//! services and their output together.

use std::path::Path;
use std::rc::Rc;

use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, IntoElement, Render, Role, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use hidecore_client::compose::{self, Compose};
use hidecore_client::live::{Action, Snapshot};
use hidecore_client::model::{Container, Project};
use hidecore_client::show::{self, ProjectColumn as Column};

use crate::containers::open_page;
use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, Verb};
use crate::new_project::NewProject;
use crate::pane::{self, LogView, Pane, PaneEvent};
use crate::project_forms::{DeleteAll, Update};
use crate::store::{Deed, Store};
use crate::table::Width;
use crate::theme::Colors;
use crate::widgets::{dot, pressable};

pub struct Projects;

impl Kind for Projects {
    type Item = Project;
    type Column = Column;
    type Pane = ProjectPane;
    type Form = NewProject;

    const NAME: &'static str = "projects";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(140.)),
        (Column::Services, "Services", Width::Fixed(90.)),
        (Column::Ports, "Ports", Width::Share),
    ];
    const MAKES: &'static str = "Open a Compose File";
    const VERBS: usize = 3;
    const HINT: &'static str =
        "A project is the services of a Compose file, started and stopped together.";

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Project> {
        show::projects(snapshot, filter, column, descending)
    }

    fn id(item: &Project) -> &str {
        &item.name
    }

    fn name(item: &Project) -> String {
        item.name.clone()
    }

    fn cell(item: &Project, column: Column, snapshot: &Snapshot, _: i64) -> Cell {
        match column {
            Column::Name => Cell::Text(item.name.clone()),
            Column::State => {
                let (text, mood) = show::project_state(item);
                Cell::State(text, mood)
            }
            Column::Services => Cell::Muted(show::services(item).count().to_string()),
            Column::Ports => Cell::Muted(show::project_ports(item, &snapshot.lost_ports)),
        }
    }

    fn verbs(item: &Project) -> Vec<Verb> {
        let all = show::services(item).count();
        match item.running() {
            0 => vec![Verb::Start, Verb::Delete],
            // Starting it starts those that do not run.
            up if up < all => vec![Verb::Start, Verb::Stop, Verb::Delete],
            _ => vec![Verb::Stop, Verb::Restart, Verb::Delete],
        }
    }

    fn extras(item: &Project, snapshot: &Snapshot) -> Vec<Extra> {
        let pages = show::services(item).flat_map(|service| {
            let name = service_name(service, &item.name);
            let pages = show::pages(service, snapshot).into_iter().enumerate();
            pages.map(move |(at, url)| {
                // The first is by its name, and says enough.
                let label = match at {
                    0 => name.clone(),
                    _ => format!("{name}, {}", url.trim_start_matches("http://")),
                };
                Extra::from(open_page(label, url))
            })
        });
        let nothing = match item.running() {
            0 => "it does not run",
            _ => "it has no pages",
        };
        let pages = Offer::open("Open in the Browser", pages.collect(), nothing);
        let logs = Offer::new("Logs", Does::Look("Logs")).icon(Icon::File);

        let folder = item
            .folder
            .iter()
            .map(|folder| open_here("Open Folder", folder));
        let folder = folder.map(|offer| offer.icon(Icon::Folder).into());
        let files = item.files.iter().map(|file| match &item.files[..] {
            [_] => open_here("Open Compose File", file),
            _ => {
                let name = Path::new(file).file_name().unwrap_or_default();
                open_here(name.to_string_lossy().into_owned(), file)
            }
        });
        let files: Vec<_> = files.collect();
        let files = match &files[..] {
            [file] => file.clone(),
            _ => {
                let files = files.into_iter().map(Extra::Item).collect();
                Offer::open("Open Compose File", files, "it is unknown")
            }
        };

        let again = Compose::of(item);
        let off = again.clone().err().map(SharedString::from);
        let name = item.name.clone();
        let again = again.unwrap_or_default();
        let update = Offer::edit("Pull and Recreate…", move |store, window, cx| {
            Update::new(store, name.clone(), again.clone(), window, cx)
        });
        let update = Offer { off, ..update }.icon(Icon::ArrowDown);

        let volumes = compose::volumes(item, snapshot);
        let project = item.clone();
        let delete = Offer::edit("Delete with Volumes…", move |store, window, cx| {
            DeleteAll::new(store, project.clone(), window, cx)
        });
        let off = volumes.is_empty().then(|| "it has none".into());
        let delete = Offer { off, ..delete }.icon(Icon::Trash).losing();

        let mut extras = vec![pages.icon(Icon::Link).into(), logs.into(), Extra::Rule];
        extras.extend(folder);
        extras.extend([files.icon(Icon::File).into(), Extra::Rule]);
        extras.extend([update.into(), delete.into()]);
        extras
    }

    fn action(verb: Verb, item: &Project) -> Deed {
        let name = item.name.clone();
        let action = match verb {
            // It has none of its own: each service has one.
            Verb::Start | Verb::Resume | Verb::Shell | Verb::Screen => Action::StartProject(name),
            Verb::Stop => Action::StopProject(name),
            Verb::Restart => Action::RestartProject(name),
            Verb::Delete => Action::RemoveProject(name),
            Verb::Give | Verb::TakeBack => unreachable!("only devices are given"),
        };
        action.into()
    }

    fn question(_: Verb, item: &Project) -> (String, String) {
        let containers = match item.containers.len() {
            1 => "Its container".to_owned(),
            count => format!("Its {count} containers"),
        };
        (
            format!("Delete the project {}?", item.name),
            format!(
                "{containers} and its networks go, as with docker compose down. Its volumes, \
                 images and files stay, and docker compose up brings it back."
            ),
        )
    }

    fn lost(_: Verb, _: &[Project]) -> String {
        "Their containers and networks go, as with docker compose down. Their volumes, images \
         and files stay, and docker compose up brings them back."
            .to_owned()
    }
}

/// Opens a file or a folder of this computer in the program the user has for it.
fn open_here(label: impl Into<SharedString>, path: &str) -> Offer {
    let path = Path::new(path).to_owned();
    let off = (!path.exists()).then(|| "it is gone".into());
    let open = move |_: &Entity<Store>, _: &mut Window, cx: &mut App| cx.open_with_system(&path);
    Offer {
        off,
        ..Offer::new(label, Does::Call(Rc::new(open)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Services,
    Logs,
}

const TABS: [(Tab, &str); 2] = [(Tab::Services, "Services"), (Tab::Logs, "Logs")];

/// Containers by their ID, each with what to call it.
type Sources = Vec<(String, String)>;

pub struct ProjectPane {
    store: Entity<Store>,
    name: String,
    project: Option<Project>,
    tab: Tab,
    /// The output, and the containers it is of.
    logs: Option<(Sources, Entity<LogView>)>,
    _news: Subscription,
}

impl EventEmitter<PaneEvent> for ProjectPane {}

impl Pane for ProjectPane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx));
        let mut pane = Self {
            store,
            name: id,
            project: None,
            tab: Tab::Services,
            logs: None,
            _news: news,
        };
        pane.refresh(cx);
        pane
    }

    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.name = id;
        self.logs = None;
        self.refresh(cx);
    }

    fn look(&mut self, tab: &'static str, cx: &mut Context<Self>) {
        if let Some((tab, _)) = TABS.iter().find(|(_, title)| *title == tab) {
            self.select(*tab, cx);
        }
    }
}

impl ProjectPane {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.project = Projects::get(self.store.read(cx).snapshot(), &self.name);
        self.follow_logs(cx);
        cx.notify();
    }

    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.follow_logs(cx);
        cx.notify();
    }

    /// Follows the output once it is looked at, and again when the project
    /// has other containers.
    fn follow_logs(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref().filter(|_| self.tab == Tab::Logs) else {
            return;
        };
        let containers: Vec<_> = project
            .containers
            .iter()
            .map(|one| (one.id.clone(), service_name(one, &project.name)))
            .collect();
        if self.logs.as_ref().map(|(of, _)| of) != Some(&containers) {
            self.logs = LogView::open(&self.store, &containers, cx).map(|view| (containers, view));
        }
    }

    fn service(&self, container: &Container, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let (state, mood) = show::state(container);
        let name = service_name(container, &self.name);
        let ports = show::published(container, &self.store.read(cx).snapshot().lost_ports);
        let id = container.id.clone();
        let label = format!("{name}, {state}. Show the container");
        pressable(SharedString::from(id.clone()), label, colors)
            .role(Role::Link)
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(40.))
            .rounded_md()
            .hover(|row| row.bg(colors.hover))
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(PaneEvent::ShowContainer(id.clone()));
            }))
            .child(dot(mood, colors))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(div().text_xs().text_color(colors.muted).child(ports))
            .child(
                div()
                    .w(px(80.))
                    .text_xs()
                    .text_color(colors.muted)
                    .child(state),
            )
    }
}

/// `web`, or `web-2` for one of several.
fn service_name(container: &Container, project: &str) -> String {
    let name = container
        .name
        .strip_prefix(project)
        .and_then(|rest| rest.strip_prefix('-'))
        .unwrap_or(&container.name);
    match container.service() {
        Some(service) if name == format!("{service}-1") => service.to_owned(),
        _ => name.to_owned(),
    }
}

impl Render for ProjectPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let Some(project) = self.project.clone() else {
            return div().size_full().into_any_element();
        };
        let content = match (self.tab, &self.logs) {
            (Tab::Logs, Some((_, logs))) => logs.clone().into_any_element(),
            (Tab::Logs, None) => div().into_any_element(),
            (Tab::Services, _) => {
                let services: Vec<_> = project
                    .containers
                    .iter()
                    .map(|container| self.service(container, cx))
                    .collect();
                let snapshot = self.store.read(cx).snapshot();
                let address = show::project_address(&project.name, snapshot);
                let mut groups: Vec<_> = address
                    .map(|url| pane::address(url, snapshot, colors))
                    .into_iter()
                    .collect();
                groups.push(
                    div()
                        .flex()
                        .flex_col()
                        .mx(px(-12.))
                        .text_sm()
                        .children(services),
                );
                if let Some(folder) = project.folder.clone() {
                    let name = match &snapshot.far {
                        Some(far) => format!("Folder on {}", far.name),
                        None => "Folder".to_owned(),
                    };
                    let folder = pane::pair(name, folder, colors);
                    groups.push(pane::group("Project", colors).child(folder));
                }
                pane::scrolling("services", &project.name, groups).into_any_element()
            }
        };
        let state = show::project_state(&project);
        let verbs = Projects::verbs(&project);
        let can = pane::Can::of(self.store.read(cx), Projects::NAME, &self.name, verbs);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane::header(
                project.name,
                Some(state),
                String::new(),
                can,
                window,
                cx,
            ))
            .child(pane::tabs(&TABS, self.tab, Self::select, cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}
