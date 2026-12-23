//! Starting a project from its Compose file, or from the folder with one.

use std::sync::{Arc, Mutex};

use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, Global, IntoElement, PathPromptOptions,
    PromptButton, PromptLevel, Render, SharedString, Subscription, Window, div, prelude::*, px,
};
use hidecore_client::compose::{Compose, Found};

use crate::form::{self, Content, Form, FormEvent};
use crate::list::Kind;
use crate::projects::Projects;
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{button, main_button, spinner};
use crate::work::Job;

/// What the user filled in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Asked {
    path: String,
    name: String,
    build: bool,
}

/// What could not be started while its form was closed: the next one begins with it.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Option<Asked>>>);

impl Global for Kept {}

pub struct NewProject {
    store: Entity<Store>,
    path: Entity<TextField>,
    name: Entity<TextField>,
    build: bool,
    /// Compose reads the file now.
    looking: bool,
    problem: Option<SharedString>,
    _fields: [Subscription; 2],
}

impl EventEmitter<FormEvent> for NewProject {}

impl Form for NewProject {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kept = cx.default_global::<Kept>().0.lock();
        let kept = kept.expect("never poisoned").take().unwrap_or_default();
        let path = cx.new(|cx| TextField::new(&kept.path, "Its whole path", window, cx));
        let name = cx.new(|cx| TextField::new(&kept.name, "As its file says", window, cx));
        Self {
            _fields: [&path, &name].map(|field| shown::subscribe(field, cx, Self::heard)),
            store,
            path,
            name,
            build: kept.build,
            looking: false,
            problem: None,
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.path.update(cx, |path, cx| path.focus(window, cx));
    }
}

impl NewProject {
    #[cfg(test)]
    pub fn problem(&self) -> Option<SharedString> {
        self.problem.clone()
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
            TextFieldEvent::Confirmed if field.read(cx).has_keyboard(window) => self.look(cx),
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    /// Asks for the file, or for its folder: no system has one dialog for both.
    fn choose(&mut self, folder: bool, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            let _ = this.update(cx, |this, cx| {
                match picked {
                    Ok(paths) => {
                        if let Some(path) = paths.unwrap_or_default().first() {
                            let path = path.to_string_lossy().into_owned();
                            this.path.update(cx, |field, cx| field.set_text(&path, cx));
                            this.problem = None;
                        }
                    }
                    Err(error) => {
                        this.problem = Some(format!("Could not ask for it: {error}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn asked(&self, cx: &App) -> Asked {
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_owned();
        Asked {
            path: text(&self.path),
            name: text(&self.name),
            build: self.build,
        }
    }

    /// Has Compose read the file before anything is started.
    fn look(&mut self, cx: &mut Context<Self>) {
        if self.looking {
            return;
        }
        let asked = self.asked(cx);
        let compose = match Compose::at(&asked.path, &asked.name) {
            Ok(compose) => compose,
            Err(problem) => return self.fail(format!("{problem}."), cx),
        };
        let Some(live) = self.store.read(cx).live() else {
            return self.fail("hideCore has no place on this system.".to_owned(), cx);
        };
        let socket = live.sockets().docker.clone();
        let look = compose.clone();
        let found = cx.background_spawn(async move { look.look(&socket) });
        (self.looking, self.problem) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = found.await;
            cx.update(|cx| {
                shown::in_window(cx, move |window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.looking = false;
                        match found {
                            Ok(found) => this.found(found, compose, asked, window, cx),
                            Err(error) => {
                                this.fail(format!("Could not start it: {error}"), cx);
                            }
                        }
                        cx.notify();
                    });
                });
            });
        })
        .detach();
    }

    fn fail(&mut self, problem: String, cx: &mut Context<Self>) {
        self.problem = Some(problem.into());
        cx.emit(FormEvent::Failed);
        cx.notify();
    }

    /// Starts it, after a question where it is there already.
    fn found(
        &mut self,
        found: Found,
        compose: Compose,
        asked: Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if found.services.is_empty() {
            return self.fail("Its file has no services to start.".to_owned(), cx);
        }
        if Projects::get(self.store.read(cx).snapshot(), &found.name).is_none() {
            return self.start(&found.name, compose, asked, cx);
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Start the project {} again?", found.name),
            Some(
                "It is there already. Containers that its file has otherwise by now are made \
                 again: what those wrote outside their volumes is lost. The volumes stay.",
            ),
            &[PromptButton::ok("Start"), PromptButton::cancel("Cancel")],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.start(&found.name, compose, asked, cx));
            }
        })
        .detach();
    }

    fn start(&mut self, name: &str, compose: Compose, asked: Asked, cx: &mut Context<Self>) {
        let kept = cx.default_global::<Kept>().clone();
        let job = Job::new(
            format!("Starting {name}"),
            format!("start {name}"),
            move |sockets, worker| {
                let result = compose.up(&sockets.docker, asked.build, worker);
                if result.is_err() {
                    *kept.0.lock().expect("never poisoned") = Some(asked);
                }
                result
            },
        );
        let work = self
            .store
            .update(cx, |store, cx| store.begin(Projects::NAME, job, cx));
        cx.emit(FormEvent::Began(work));
    }
}

/// The switch both forms that start a project have.
pub fn build_switch(
    on: bool,
    colors: Colors,
    press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Div {
    form::switch(
        "build",
        "Build its images again",
        "Those that the file says how to build. Off, only the missing ones are built.",
        on,
        colors,
        |toggle| toggle.debug_selector(|| "build".into()).on_click(press),
    )
}

impl Render for NewProject {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let choose = |id: &'static str, label: &'static str, folder: bool| {
            button(id, label, colors)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.choose(folder, cx)))
        };
        let buttons = div()
            .flex()
            .gap_2()
            .child(choose("choose-folder", "Choose Folder…", true))
            .child(choose("choose-file", "Choose File…", false));
        let build = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.build = !this.build;
            cx.notify();
        });
        let groups = vec![
            form::field(
                "Compose file, or its folder",
                &self.path,
                "In a folder it is compose.yaml, with compose.override.yaml if there is one.",
                colors,
            )
            .child(buttons),
            form::field(
                "Name",
                &self.name,
                "Without one, it is that of the file or of its folder.",
                colors,
            ),
            build_switch(self.build, colors, build),
        ];
        let foot = if self.looking {
            let turning = spinner(px(16.), colors.accent);
            div().h(px(32.)).flex().items_center().child(turning)
        } else {
            let start = cx.listener(|this, _: &ClickEvent, _, cx| this.look(cx));
            div().child(main_button("start-project", "Start Project", colors).on_click(start))
        };
        form::frame(
            "Open a Compose file".into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(foot),
            window,
            cx,
        )
    }
}
