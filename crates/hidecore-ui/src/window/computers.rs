//! Whose Docker the window shows: this computer's, or one on another computer, which has
//! lists of its own. So what is chosen, open or searched for in one is never taken for
//! something of the other.

use std::time::Duration;

use hidecore_client::remote::Address;

use super::*;
use crate::engines::Engines;

/// How long the connection to another computer stays while nobody looks at it.
const UNSEEN: Duration = Duration::from_secs(5 * 60);

/// The pages about one Docker.
pub(super) struct Docker {
    pub store: Entity<Store>,
    pub projects: Entity<List<Projects>>,
    pub containers: Entity<List<Containers>>,
    pub images: Entity<List<Images>>,
    pub volumes: Entity<List<Volumes>>,
    pub networks: Entity<List<Networks>>,
    pub builds: Entity<List<Builds>>,
    _subscriptions: Vec<Subscription>,
}

impl Docker {
    pub fn new(store: Entity<Store>, cx: &mut Context<MainWindow>) -> Self {
        let projects = cx.new(|cx| List::new(store.clone(), cx));
        let containers = cx.new(|cx| List::new(store.clone(), cx));
        let images = cx.new(|cx| List::new(store.clone(), cx));
        let volumes = cx.new(|cx| List::new(store.clone(), cx));
        let networks = cx.new(|cx| List::new(store.clone(), cx));
        let builds = cx.new(|cx| List::new(store.clone(), cx));
        let mut subscriptions: Vec<_> = [
            MainWindow::follow(&projects, cx),
            MainWindow::follow(&containers, cx),
            MainWindow::follow(&images, cx),
            MainWindow::follow(&volumes, cx),
            MainWindow::follow(&networks, cx),
            MainWindow::follow(&builds, cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        // The lines at the foot tell how work goes that is out of sight.
        subscriptions.push(cx.subscribe(&store, |_, _, _: &WorkNews, cx| cx.notify()));
        // The foot of the sidebar tells the engine's state.
        subscriptions.push(cx.observe(&store, |_, _, cx| cx.notify()));
        Self {
            store,
            projects,
            containers,
            images,
            volumes,
            networks,
            builds,
            _subscriptions: subscriptions,
        }
    }

    pub fn page(&self, section: Section) -> Option<&dyn Page> {
        Some(match section {
            Section::Projects => &self.projects,
            Section::Containers => &self.containers,
            Section::Images => &self.images,
            Section::Volumes => &self.volumes,
            Section::Networks => &self.networks,
            Section::Builds => &self.builds,
            Section::Machines | Section::Activity | Section::Settings => return None,
        })
    }
}

/// The Docker of another computer, while there is a connection to it.
pub(super) struct Elsewhere {
    name: String,
    address: Address,
    docker: Docker,
    /// Whether the window shows it, and not this computer's.
    shows: bool,
    /// Ends it, while nobody looks.
    ending: Option<Task<()>>,
}

impl MainWindow {
    /// The Docker that the window shows.
    pub(super) fn docker(&self) -> &Docker {
        let elsewhere = self.elsewhere.as_ref().filter(|one| one.shows);
        elsewhere.map_or(&self.here, |one| &one.docker)
    }

    /// The name of the other computer that shows, if one does.
    pub(super) fn shown_elsewhere(&self) -> Option<&str> {
        let elsewhere = self.elsewhere.as_ref().filter(|one| one.shows)?;
        Some(&elsewhere.name)
    }

    /// Shows the Docker of another computer, or of this one. Every time the app opens it
    /// is this one's.
    pub(super) fn choose_computer(&mut self, other: Option<&str>, cx: &mut Context<Self>) {
        if self.shown_elsewhere() == other {
            return;
        }
        self.leave_list(cx);
        if let Some(before) = &mut self.elsewhere {
            before.shows = false;
            before.ending = Some(Self::end_unseen(cx));
        }
        if let Some(name) = other {
            let used = self.engines.read(cx).in_use(cx);
            let Some((name, address)) = used.into_iter().find(|(one, _)| one == name) else {
                return;
            };
            let there = self.elsewhere.take();
            let there = there.filter(|one| one.name == name && one.address == address);
            let mut there = there.unwrap_or_else(|| {
                let store = cx.new(|cx| Store::far(&name, address.clone(), cx));
                Elsewhere {
                    docker: Docker::new(store, cx),
                    name,
                    address,
                    shows: true,
                    ending: None,
                }
            });
            (there.shows, there.ending) = (true, None);
            there.docker.store.update(cx, |store, _| store.look());
            self.elsewhere = Some(there);
        }
        let section = match self.section.is_docker() {
            true => self.section,
            false => Section::Containers,
        };
        self.select(section, cx);
    }

    fn end_unseen(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNSEEN).await;
            let _ = this.update(cx, |this, cx| {
                this.forget_elsewhere(cx);
            });
        })
    }

    /// Ends the connection. If the window shows that computer, it goes back to this one.
    fn forget_elsewhere(&mut self, cx: &mut Context<Self>) {
        let was_a_list = self.shown_elsewhere().is_some() && self.section.is_docker();
        if was_a_list {
            self.leave_list(cx);
        }
        self.elsewhere = None;
        if was_a_list {
            self.select(self.section, cx);
        }
        cx.notify();
    }

    /// Whether the user can see the window. Another computer's connection does not stay
    /// for long when nobody does.
    pub(super) fn window_shows(&mut self, shows: bool, cx: &mut Context<Self>) {
        let Some(there) = &mut self.elsewhere else {
            return;
        };
        if !shows {
            there.ending.get_or_insert_with(|| Self::end_unseen(cx));
        } else if there.shows {
            there.ending = None;
            there.docker.store.update(cx, |store, _| store.look());
        }
    }

    /// Leaves one that is no longer offered, or that is somewhere else now.
    pub(super) fn engines_changed(&mut self, engines: &Entity<Engines>, cx: &mut Context<Self>) {
        let used = engines.read(cx).in_use(cx);
        let is_there = |one: &Elsewhere| {
            let mut used = used.iter();
            used.any(|(name, address)| (name, address) == (&one.name, &one.address))
        };
        if self.elsewhere.as_ref().is_some_and(|one| !is_there(one)) {
            self.forget_elsewhere(cx);
        }
        cx.notify();
    }

    /// The computers to choose from. Nothing for who has only this one.
    pub(super) fn render_computers(&self, cx: &mut Context<Self>) -> Option<Div> {
        let used = self.engines.read(cx).in_use(cx);
        if used.is_empty() {
            return None;
        }
        let colors = Colors::get(cx);
        let others = used.into_iter().map(|(name, _)| Some(name));
        let rows = std::iter::once(None).chain(others).enumerate();
        let rows: Vec<_> = rows
            .map(|(at, name)| {
                let chosen = self.shown_elsewhere() == name.as_deref();
                let far = name.is_some();
                let label = name.clone().unwrap_or_else(|| "This computer".to_owned());
                pressable(("computer", at), label.clone(), colors)
                    .debug_selector(|| format!("computer: {label}"))
                    .role(Role::RadioButton)
                    .aria_selected(chosen)
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .px_2p5()
                    .h(px(32.))
                    .rounded_md()
                    .text_sm()
                    .when(chosen, |row| row.bg(colors.hover))
                    .when(chosen && far, |row| row.text_color(colors.far))
                    .when(!chosen, |row| row.hover(|row| row.bg(colors.hover)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.choose_computer(name.as_deref(), cx);
                    }))
                    .child(icon(
                        if far { Icon::Link } else { Icon::Machine },
                        px(14.),
                        if chosen && far {
                            colors.far
                        } else {
                            colors.muted
                        },
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .children(chosen.then(|| icon(Icon::Check, px(12.), colors.muted)))
            })
            .collect();
        Some(
            div()
                .id("computers")
                .role(Role::RadioGroup)
                .aria_label("Computers")
                .flex()
                .flex_col()
                .gap_0p5()
                .child(caption("Docker on", colors).px_2p5().pb_1())
                .children(rows),
        )
        .map(|group| div().child(group))
    }
}
