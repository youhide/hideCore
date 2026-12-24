//! Running an image, and making a container again with other settings: its name, ports,
//! folders and volumes, variables, network, and when Docker starts it again.

use std::io;
use std::sync::{Arc, Mutex};

use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, Global, IntoElement, PathPromptOptions,
    PromptButton, PromptLevel, Render, SharedString, Subscription, Window, div, prelude::*, px,
};
use hidecore_client::config;
use hidecore_client::containers::{
    self, Mount, NewContainer as Asked, Published, Restart, Settings, Variable,
};
use hidecore_client::docker::Engine;
use hidecore_client::model::Container;
use hidecore_core::config::Config;
use hidecore_core::paths::Paths;
use hidecore_core::shared::Shared;

use crate::containers::Containers;
use crate::engine;
use crate::form::{self, Content, Form, FormEvent};
use crate::icons::Icon;
use crate::list::Kind;
use crate::pane::group;
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{button, icon_button, main_button, segmented, spinner};
use crate::work::Job;

/// What was asked for last, if it could not be done while its form was closed: the next
/// one begins with it.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Option<Failed>>>);

/// Which container was to be made again or run, and what it was to be.
type Failed = (Which, Asked);

/// What a form is for.
#[derive(Clone, Default, PartialEq, Eq)]
struct Which {
    /// The other computer it is on.
    computer: Option<String>,
    /// The ID of the one that is made again. `None` for a new one.
    id: Option<String>,
}

impl Global for Kept {}

impl Kept {
    fn get(cx: &mut App) -> Self {
        cx.default_global::<Self>().clone()
    }

    fn take(&self, of: &Which) -> Option<Asked> {
        let mut kept = self.0.lock().expect("never poisoned");
        let kept = kept.take_if(|(kept, _)| kept == of);
        kept.map(|(_, asked)| asked)
    }

    fn put(&self, of: Which, asked: Asked) {
        *self.0.lock().expect("never poisoned") = Some((of, asked));
    }
}

const RESTARTS: [(Restart, &str); 4] = [
    (Restart::Never, "Never"),
    (Restart::OnFailure, "If it fails"),
    (Restart::UnlessStopped, "Unless stopped"),
    (Restart::Always, "Always"),
];

/// Two fields that belong together, one of several such rows.
struct Row {
    /// Tells it from the others, which come and go.
    number: usize,
    fields: [Entity<TextField>; 2],
    read_only: bool,
    _events: [Subscription; 2],
}

impl Row {
    fn texts(&self, cx: &App) -> [String; 2] {
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_owned();
        [text(&self.fields[0]), text(&self.fields[1])]
    }
}

/// What rows are of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rows {
    Ports,
    Mounts,
    Variables,
}

impl Rows {
    /// What the two fields are.
    fn hints(self, is_here: bool) -> [&'static str; 2] {
        match self {
            Self::Ports if is_here => ["Here: chosen by Docker", "In the container: 80"],
            Self::Ports => ["There: chosen by Docker", "In the container: 80"],
            Self::Mounts if is_here => [
                "Folder here, or name of a volume",
                "In the container: /data",
            ],
            Self::Mounts => ["Name of a volume", "In the container: /data"],
            Self::Variables => ["Name", "Value"],
        }
    }
}

/// The container that is made again.
struct Again {
    id: String,
    name: String,
    project: Option<String>,
    /// What keeps it from being changed, or `None` while Docker is asked.
    read: Option<Result<(), SharedString>>,
}

pub struct NewContainer {
    store: Entity<Store>,
    again: Option<Again>,
    image: Entity<TextField>,
    name: Entity<TextField>,
    ports: Vec<Row>,
    mounts: Vec<Row>,
    variables: Vec<Row>,
    rows: usize,
    network: Option<String>,
    restart: Restart,
    /// Docker is asked for it now.
    creating: bool,
    problem: Option<SharedString>,
    _fields: [Subscription; 2],
}

impl EventEmitter<FormEvent> for NewContainer {}

impl Form for NewContainer {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut form = Self::empty(store, None, window, cx);
        if let Some(asked) = Kept::get(cx).take(&form.which(cx)) {
            form.fill(&asked, window, cx);
        }
        form
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.image.update(cx, |image, cx| image.focus(window, cx));
    }
}

impl NewContainer {
    fn empty(
        store: Entity<Store>,
        again: Option<Again>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let image = cx.new(|cx| TextField::new("", "Such as nginx or postgres:18", window, cx));
        let name = cx.new(|cx| TextField::new("", "Chosen by Docker", window, cx));
        Self {
            _fields: [&image, &name].map(|field| shown::subscribe(field, cx, Self::heard)),
            store,
            again,
            image,
            name,
            ports: Vec::new(),
            mounts: Vec::new(),
            variables: Vec::new(),
            rows: 0,
            network: None,
            restart: Restart::default(),
            creating: false,
            problem: None,
        }
    }

    /// The form that makes a container again: it begins with what it was made with.
    pub fn again(
        store: Entity<Store>,
        container: &Container,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let id = container.id.clone();
        let read = store
            .read(cx)
            .docker(move |engine| containers::settings(engine, &id));
        cx.spawn(async move |this, cx| {
            let settings = read.await;
            cx.update(|cx| {
                shown::in_window(cx, move |window, cx| {
                    let _ = this.update(cx, |this, cx| this.read(settings, window, cx));
                });
            });
        })
        .detach();
        let again = Again {
            id: container.id.clone(),
            name: container.name.clone(),
            project: container.project().map(str::to_owned),
            read: None,
        };
        Self::empty(store, Some(again), window, cx)
    }

    /// Begins with an image that was chosen elsewhere.
    pub fn run_image(&mut self, name: &str, cx: &mut Context<Self>) {
        self.image.update(cx, |image, cx| image.set_text(name, cx));
        self.problem = None;
        cx.notify();
    }

    /// Filled in, for a picture of the app.
    #[cfg(feature = "pictures")]
    pub fn show_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let variable = |name: &str, value: &str| Variable {
            name: name.into(),
            value: value.into(),
        };
        let asked = Asked {
            image: "postgres:alpine".into(),
            name: "reports-db".into(),
            ports: vec![Published {
                address: "127.0.0.1".into(),
                host: "5433".into(),
                container: 5432,
                protocol: "tcp".into(),
            }],
            mounts: vec![Mount {
                source: "reports".into(),
                target: "/var/lib/postgresql".into(),
                read_only: false,
                name: None,
            }],
            variables: vec![
                variable("POSTGRES_USER", "reports"),
                variable("POSTGRES_DB", "reports"),
            ],
            restart: Restart::UnlessStopped,
            ..Asked::default()
        };
        self.fill(&asked, window, cx);
    }

    /// Docker said what the container was made with.
    pub fn read(
        &mut self,
        settings: io::Result<Settings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(again) = &mut self.again else {
            return;
        };
        again.read = Some(match &settings {
            Ok(settings) if settings.removes_itself => Err(
                "It was run with --rm, and goes as soon as it stops: another cannot take its place."
                    .into(),
            ),
            Ok(_) => Ok(()),
            Err(error) => Err(error.to_string().into()),
        });
        if let Ok(settings) = settings {
            let kept = Kept::get(cx).take(&self.which(cx));
            self.fill(&kept.unwrap_or(settings.made_with), window, cx);
            self.focus(window, cx);
        }
        cx.notify();
    }

    fn fill(&mut self, asked: &Asked, window: &mut Window, cx: &mut Context<Self>) {
        self.image
            .update(cx, |image, cx| image.set_text(&asked.image, cx));
        self.name
            .update(cx, |name, cx| name.set_text(&asked.name, cx));
        for port in &asked.ports {
            let (host, container) = port.texts();
            self.add(Rows::Ports, [&host, &container], false, window, cx);
        }
        for mount in &asked.mounts {
            let texts = [mount.source.as_str(), mount.target.as_str()];
            self.add(Rows::Mounts, texts, mount.read_only, window, cx);
        }
        for Variable { name, value } in &asked.variables {
            self.add(Rows::Variables, [name, value], false, window, cx);
        }
        (self.network, self.restart) = (asked.network.clone(), asked.restart);
    }

    /// The other computer that it runs on.
    fn computer(&self, cx: &App) -> Option<String> {
        let far = self.store.read(cx).elsewhere();
        far.map(|far| far.name.clone())
    }

    fn which(&self, cx: &App) -> Which {
        Which {
            computer: self.computer(cx),
            id: self.again.as_ref().map(|again| again.id.clone()),
        }
    }

    fn rows(&mut self, of: Rows) -> &mut Vec<Row> {
        match of {
            Rows::Ports => &mut self.ports,
            Rows::Mounts => &mut self.mounts,
            Rows::Variables => &mut self.variables,
        }
    }

    fn add(
        &mut self,
        of: Rows,
        texts: [&str; 2],
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> &Row {
        let [first, second] = texts;
        let [about_first, about_second] = of.hints(self.computer(cx).is_none());
        let fields = [(first, about_first), (second, about_second)]
            .map(|(text, hint)| cx.new(|cx| TextField::new(text, hint, window, cx)));
        self.rows += 1;
        let row = Row {
            number: self.rows,
            _events: [&fields[0], &fields[1]].map(|field| shown::subscribe(field, cx, Self::heard)),
            fields,
            read_only,
        };
        cx.notify();
        self.rows(of).push(row);
        self.rows(of).last().expect("just added")
    }

    /// An empty row, for the user to fill in.
    fn add_empty(&mut self, of: Rows, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.add(of, ["", ""], false, window, cx).fields[0].clone();
        first.update(cx, |first, cx| first.focus(window, cx));
    }

    fn ask_for_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            cx.update(|cx| {
                shown::in_window(cx, move |window, cx| {
                    let _ = this.update(cx, |this, cx| match picked {
                        Ok(paths) => {
                            for path in paths.unwrap_or_default() {
                                this.add_folder(&path.to_string_lossy(), window, cx);
                            }
                        }
                        Err(error) => {
                            let problem = format!("Could not ask for a folder: {error}");
                            this.problem = Some(problem.into());
                            cx.notify();
                        }
                    });
                });
            });
        })
        .detach();
    }

    /// A folder of this computer, for the user to say where the container has it.
    fn add_folder(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.add(Rows::Mounts, [path, ""], false, window, cx).fields[1].clone();
        target.update(cx, |target, cx| target.focus(window, cx));
    }

    fn heard(
        &mut self,
        field: &Entity<TextField>,
        event: &TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Edited => {
                self.problem = None;
                cx.notify();
            }
            // Enter, and not the keyboard that went elsewhere.
            TextFieldEvent::Confirmed if field.read(cx).has_keyboard(window) => {
                self.go_on(cx);
            }
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    /// What the fields say. Rows that nobody filled in are none.
    fn asked(&self, cx: &App) -> Result<Asked, String> {
        let filled = |rows: &[Row]| {
            let rows = rows.iter().map(|row| (row.texts(cx), row.read_only));
            let rows = rows.filter(|(texts, _)| texts.iter().any(|text| !text.is_empty()));
            rows.collect::<Vec<_>>()
        };
        let ports = filled(&self.ports).into_iter();
        let ports = ports.map(|([host, container], _)| Published::parse(&host, &container));
        let mounts = filled(&self.mounts).into_iter();
        let mounts = mounts.map(|([source, target], read)| Mount::parse(&source, &target, read));
        let variables = self.variables.iter().filter_map(|row| {
            let [name, _] = row.texts(cx);
            // Spaces may be part of it.
            let value = row.fields[1].read(cx).text().to_owned();
            (!name.is_empty() || !value.is_empty()).then_some(Variable { name, value })
        });
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_owned();
        let asked = Asked {
            name: text(&self.name),
            image: text(&self.image),
            ports: ports.collect::<Result<_, _>>()?,
            mounts: mounts.collect::<Result<_, _>>()?,
            variables: variables.collect(),
            network: self.network.clone(),
            restart: self.restart,
        };
        asked.check()?;
        if let Some(computer) = self.computer(cx)
            && asked.mounts.iter().any(Mount::is_folder)
        {
            return Err(format!(
                "A folder cannot be given to a container on {computer} from here, only a volume"
            ));
        }
        Ok(asked)
    }

    /// Does what the form is for, if its fields say enough.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        let can = match &self.again {
            Some(again) => matches!(again.read, Some(Ok(()))),
            None => true,
        };
        if self.creating || !can {
            return;
        }
        match self.asked(cx) {
            Err(problem) => {
                self.problem = Some(format!("{problem}.").into());
                cx.notify();
            }
            // It has none.
            Ok(asked) if self.computer(cx).is_some() => self.run(asked, cx),
            Ok(asked) => self.look_at_folders(asked, cx),
        }
    }

    /// The engine has only those that are shared, and Docker's words on another would not
    /// say what to do.
    fn look_at_folders(&mut self, mut asked: Asked, cx: &mut Context<Self>) {
        (self.creating, self.problem) = (true, None);
        cx.notify();
        let engines = self.store.read(cx).snapshot().config.clone();
        let looked = cx.background_spawn(async move {
            if let Some(shared) =
                Paths::current().and_then(|paths| shared(engines.as_deref(), &paths))
            {
                asked.find_folders(&shared)?;
            }
            Ok::<_, String>(asked)
        });
        cx.spawn(async move |this, cx| {
            let looked = looked.await;
            cx.update(|cx| {
                shown::in_window(cx, move |window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.creating = false;
                        cx.notify();
                        match looked {
                            Ok(asked) if this.again.is_some() => {
                                this.ask_to_replace(asked, window, cx);
                            }
                            Ok(asked) => this.run(asked, cx),
                            Err(problem) => this.problem = Some(format!("{problem}.").into()),
                        }
                    });
                });
            });
        })
        .detach();
    }

    fn run(&mut self, asked: Asked, cx: &mut Context<Self>) {
        let new = asked.clone();
        let ran = self.store.read(cx).docker(move |engine| {
            if !containers::has_image(engine, &new.image)? {
                return Ok(None);
            }
            containers::run(engine, &new).map(Some)
        });
        (self.creating, self.problem) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ran = ran.await;
            let _ = this.update(cx, |this, cx| {
                this.creating = false;
                match ran {
                    Ok(Some(id)) => cx.emit(FormEvent::Made(id)),
                    Ok(None) => this.pull_and_run(asked, cx),
                    Err(error) => {
                        this.problem = Some(format!("Could not run it: {error}").into());
                        cx.emit(FormEvent::Failed);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The image is not here, and may take long to come.
    fn pull_and_run(&mut self, asked: Asked, cx: &mut Context<Self>) {
        let image = asked.image.clone();
        let (kept, which) = (Kept::get(cx), self.which(cx));
        let job = Job::new(
            format!("Running {image}"),
            format!("run {image}"),
            move |sockets, worker| {
                let run = || {
                    let engine = Engine::connect(&sockets.docker)?;
                    containers::pull(&engine, &sockets.docker, &asked.image, None, worker)?;
                    worker.step("Starting");
                    containers::run(&engine, &asked).map(drop)
                };
                let result = run();
                if result.is_err() {
                    kept.put(which, asked);
                }
                result
            },
        );
        self.begin(job, cx);
    }

    fn begin(&mut self, job: Job, cx: &mut Context<Self>) {
        let work = self
            .store
            .update(cx, |store, cx| store.begin(Containers::NAME, job, cx));
        cx.emit(FormEvent::Began(work));
    }

    fn ask_to_replace(&mut self, asked: Asked, window: &mut Window, cx: &mut Context<Self>) {
        let Some(again) = &self.again else { return };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Make {} again?", again.name),
            Some(
                "Another container takes its place, and starts. What this one wrote outside its \
                 folders and volumes is lost, and so are its logs. The folders and volumes stay. \
                 If the new one does not start, this one comes back as it was.",
            ),
            &[
                PromptButton::ok("Make Again"),
                PromptButton::cancel("Cancel"),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.replace(asked, cx));
            }
        })
        .detach();
    }

    fn replace(&mut self, asked: Asked, cx: &mut Context<Self>) {
        let Some(again) = &self.again else { return };
        let (id, name) = (again.id.clone(), again.name.clone());
        let (kept, which) = (Kept::get(cx), self.which(cx));
        let job = Job::new(
            format!("Making {name} again"),
            format!("make {name} again"),
            move |sockets, worker| {
                let engine = Engine::connect(&sockets.docker);
                let result = engine.and_then(|engine| {
                    containers::make_again(&engine, &sockets.docker, &id, &asked, worker)
                });
                if result.is_err() {
                    kept.put(which, asked);
                }
                result
            },
        );
        self.begin(job, cx);
    }

    fn render_rows(
        &self,
        of: Rows,
        title: &'static str,
        about: SharedString,
        buttons: Vec<gpui::Stateful<Div>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = Colors::get(cx);
        let rows = match of {
            Rows::Ports => &self.ports,
            Rows::Mounts => &self.mounts,
            Rows::Variables => &self.variables,
        };
        let rows: Vec<_> = rows
            .iter()
            .map(|row| self.render_row(of, row, cx))
            .collect();
        group(title, colors)
            .children(rows)
            .child(div().flex().gap_2().children(buttons))
            .child(div().text_xs().text_color(colors.muted).child(about))
    }

    fn render_row(&self, of: Rows, row: &Row, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let number = row.number;
        let [first, second] = row.fields.clone();
        let field = |field: Entity<TextField>| div().flex_1().min_w_0().child(field);
        let drop = icon_button(("drop", number), Icon::Trash, "Take it out", colors)
            .debug_selector(move || format!("drop {of:?}"))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.rows(of).retain(|row| row.number != number);
                this.problem = None;
                cx.notify();
            }));
        let line = || div().flex().items_center().gap_2();
        let between = |text| div().flex_none().text_color(colors.muted).child(text);
        match of {
            Rows::Ports => line()
                .child(field(first))
                .child(between("→"))
                .child(field(second))
                .child(drop),
            Rows::Variables => line()
                .child(field(first))
                .child(between("="))
                .child(field(second))
                .child(drop),
            // A path takes all the width there is.
            Rows::Mounts => {
                let access = if row.read_only {
                    "Only to read"
                } else {
                    "Read and write"
                };
                let access = button(("access", number), access, colors)
                    .aria_label(format!("{access}. Press to change"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let rows = this.mounts.iter_mut();
                        for row in rows.filter(|row| row.number == number) {
                            row.read_only = !row.read_only;
                        }
                        cx.notify();
                    }));
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .pb_2()
                    .child(line().child(field(first)).child(drop))
                    .child(
                        line()
                            .child(between("→"))
                            .child(field(second))
                            .child(access),
                    )
            }
        }
    }

    /// The button that adds an empty row.
    fn adds(
        &self,
        id: &'static str,
        label: &'static str,
        of: Rows,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let add = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.add_empty(of, window, cx);
        });
        button(id, label, Colors::get(cx))
            .debug_selector(|| id.into())
            .on_click(add)
    }

    fn render_network(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let networks = self.store.read(cx).snapshot().networks.clone();
        let names = networks.iter().map(|network| network.name.as_str());
        let (closed, open): (Vec<_>, Vec<_>) = names
            .filter(|name| *name != "bridge")
            .partition(|name| matches!(*name, "host" | "none"));
        let mut choices = vec![(None, SharedString::from("Docker's default"))];
        let mut add = |name: &str| choices.push((Some(name.to_owned()), name.to_owned().into()));
        open.into_iter().chain(closed).for_each(&mut add);
        // Such as that of another container.
        if let Some(own) = &self.network
            && networks.iter().all(|network| network.name != *own)
        {
            add(own);
        }
        let this = cx.weak_entity();
        let choose = move |network: Option<String>, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.network = network;
                cx.notify();
            });
        };
        let chosen = self.network.clone();
        let about = match chosen.as_deref() {
            None => "In this one containers do not find each other by name.",
            Some("host") => "It has all ports of the engine, and publishes none.",
            Some("none") => "It reaches nothing, and nothing reaches it.",
            Some(_) => "Others in the same network find it by its name.",
        };
        group("Network", colors)
            .child(
                div()
                    .flex()
                    .child(segmented("Network", &choices, chosen, choose, colors)),
            )
            .child(div().text_xs().text_color(colors.muted).child(about))
    }

    fn render_restart(&self, cx: &mut Context<Self>) -> Div {
        const TITLE: &str = "Start it again when it ends";
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        let choose = move |restart: Restart, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.restart = restart;
                cx.notify();
            });
        };
        let is_here = self.computer(cx).is_none();
        let about = match self.restart {
            Restart::Never => "It stays as it ended.",
            Restart::OnFailure => "Only if it ended with an error.",
            Restart::UnlessStopped if is_here => {
                "Also when hideCore starts, unless you stopped it before."
            }
            Restart::Always if is_here => {
                "Also when hideCore starts, even if you stopped it before."
            }
            Restart::UnlessStopped => {
                "Also when Docker starts there, unless it was stopped before."
            }
            Restart::Always => "Also when Docker starts there, even if it was stopped before.",
        };
        group(TITLE, colors)
            .child(
                div()
                    .flex()
                    .child(segmented(TITLE, &RESTARTS, self.restart, choose, colors)),
            )
            .child(div().text_xs().text_color(colors.muted).child(about))
    }

    fn render_groups(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let colors = Colors::get(cx);
        let folder = button("add-folder", "Add Folder…", colors)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.ask_for_folder(cx)));
        let volume = self.adds("add-volume", "Add Volume", Rows::Mounts, cx);
        let computer = self.computer(cx);
        let about_ports = match &computer {
            None => "A port of this computer, and the one of the container it leads to.".to_owned(),
            Some(computer) => format!(
                "A port of {computer}, and the one of the container it leads to. Whoever reaches \
                 {computer} can use it, unless an address is before it, as in 127.0.0.1:8080."
            ),
        };
        let (mounts, add_mounts) = match &computer {
            None => ("Folders and volumes", vec![folder, volume]),
            Some(_) => ("Volumes", vec![volume]),
        };
        let port = self.adds("add-port", "Add Port", Rows::Ports, cx);
        let variable = self.adds("add-variable", "Add Variable", Rows::Variables, cx);
        let project = self.again.as_ref().and_then(|again| again.project.as_ref());
        let project = project.map(|project| {
            let text = format!(
                "It is of the project {project}, whose Compose file does not change. The next \
                 time Compose makes it again, it is as the file says."
            );
            div().text_xs().text_color(colors.muted).child(text)
        });
        let mut groups = Vec::from_iter(project);
        groups.extend([
            form::field(
                "Image",
                &self.image,
                if computer.is_none() {
                    "One that is not here is pulled first."
                } else {
                    "One that is not there is pulled first."
                },
                colors,
            ),
            form::field(
                "Name",
                &self.name,
                "Letters, digits, dashes, dots and underscores.",
                colors,
            ),
            self.render_rows(Rows::Ports, "Ports", about_ports.into(), vec![port], cx),
            self.render_rows(
                Rows::Mounts,
                mounts,
                "What it writes there stays when the container goes.".into(),
                add_mounts,
                cx,
            ),
            self.render_rows(
                Rows::Variables,
                "Variables",
                "Besides those that its image has.".into(),
                vec![variable],
                cx,
            ),
            self.render_network(cx),
            self.render_restart(cx),
        ]);
        groups
    }
}

/// The shared folders, by the settings that the engine began with, and by the file. Without
/// an answer from it, by the file alone. What is wrong with that, Settings says.
fn shared(engines: Option<&str>, paths: &Paths) -> Option<Shared> {
    let engines = engines.and_then(Config::of_engine);
    let file = config::read(paths).ok();
    match (engines, file) {
        (Some(engines), Some(file)) => Some(Shared::of(&engines, paths).soon(&file, paths)),
        (one, other) => Some(Shared::of(&one.or(other)?, paths)),
    }
}

impl Render for NewContainer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let title = match &self.again {
            Some(again) => format!("Make {} again", again.name),
            None => self.store.read(cx).on_it("Run an image"),
        };
        let instead = match self.again.as_ref().map(|again| &again.read) {
            None | Some(Some(Ok(()))) => None,
            Some(None) => Some(engine::waiting("Asking Docker", "", colors)),
            Some(Some(Err(why))) => {
                let why = engine::message("It cannot be made again", why.clone(), colors);
                Some(why.into_any_element())
            }
        };
        let (content, foot) = match instead {
            Some(instead) => (Content::Whole(instead), None),
            None => {
                let foot = if self.creating {
                    let turning = spinner(px(16.), colors.accent);
                    div().h(px(32.)).flex().items_center().child(turning)
                } else {
                    let label = if self.again.is_some() {
                        "Make Again…"
                    } else {
                        "Run"
                    };
                    let go_on = cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.go_on(cx);
                    });
                    div().child(main_button("run", label, colors).on_click(go_on))
                };
                (Content::Groups(self.render_groups(cx)), Some(foot))
            }
        };
        form::frame(
            title.into(),
            self.problem.clone(),
            content,
            foot,
            window,
            cx,
        )
    }
}

#[cfg(test)]
mod tests;
