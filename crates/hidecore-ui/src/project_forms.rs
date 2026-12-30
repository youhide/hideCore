//! What is asked about a project beside the list, before much of it changes or goes:
//! pulling its images and making its containers again, and deleting it with its volumes.

use gpui::{
    ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent,
    PromptButton, PromptLevel, Render, SharedString, Window, div, prelude::*,
};
use hidecore_client::compose::{self, Compose};
use hidecore_client::model::Project;
use hidecore_client::show::Size;

use crate::form::{self, Content, FormEvent};
use crate::list::{Kind, count, names};
use crate::new_project::build_switch;
use crate::pane::{group, pair};
use crate::projects::Projects;
use crate::store::Store;
use crate::theme::Colors;
use crate::volume_snapshots;
use crate::widgets::{danger_button, main_button};
use crate::work::Job;

fn text(text: impl Into<SharedString>) -> Div {
    div().text_sm().child(text.into())
}

/// A form without a field: the keyboard is on all of it, and Escape closes it.
fn held<F: EventEmitter<FormEvent>>(
    frame: impl IntoElement,
    focus: &FocusHandle,
    cx: &mut Context<F>,
) -> Div {
    let close = cx.listener(|_, event: &KeyDownEvent, _, cx| {
        if event.keystroke.key == "escape" {
            cx.emit(FormEvent::Close);
            cx.stop_propagation();
        }
    });
    div()
        .size_full()
        .child(frame)
        .track_focus(focus)
        .on_key_down(close)
}

/// Begins work on a project in the place of a form about it.
fn begin<F: EventEmitter<FormEvent>>(store: &Entity<Store>, job: Job, cx: &mut Context<F>) {
    let work = store.update(cx, |store, cx| store.begin(Projects::NAME, job, cx));
    cx.emit(FormEvent::Began(work));
}

/// Pulls a project's images, and makes again the containers that have others by then.
pub struct Update {
    store: Entity<Store>,
    name: String,
    compose: Compose,
    build: bool,
    focus: FocusHandle,
}

impl EventEmitter<FormEvent> for Update {}

impl Update {
    pub fn new(
        store: Entity<Store>,
        name: String,
        compose: Compose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            store,
            name,
            compose,
            build: false,
            focus,
        }
    }

    fn go_on(&mut self, cx: &mut Context<Self>) {
        let (compose, build) = (self.compose.clone(), self.build);
        let job = Job::new(
            format!("Pulling and recreating {}", self.name),
            format!("pull and recreate {}", self.name),
            move |sockets, worker| {
                compose.pull(&sockets.docker, worker)?;
                compose.up(&sockets.docker, build, worker)
            },
        );
        begin(&self.store, job, cx);
    }
}

impl Render for Update {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let build = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.build = !this.build;
            cx.notify();
        });
        let groups = vec![
            text(
                "The images of its services are pulled. Then the project is started, and the \
                 containers whose image or part of the Compose file changed are made again.",
            ),
            group("What is lost", colors).child(text(
                "What those containers wrote outside their volumes, and their logs. The volumes \
                 stay.",
            )),
            build_switch(self.build, colors, build),
        ];
        let go_on = cx.listener(|this, _: &ClickEvent, _, cx| this.go_on(cx));
        let foot = div().child(main_button("update", "Pull and Recreate", colors).on_click(go_on));
        let title = format!("Pull and recreate {}", self.name);
        let content = Content::Groups(groups);
        let frame = form::frame(title.into(), None, content, Some(foot), window, cx);
        held(frame, &self.focus, cx)
    }
}

/// Deletes a project, and its volumes with all that is in them.
pub struct DeleteAll {
    store: Entity<Store>,
    project: Project,
    /// Those that were shown: no other goes.
    volumes: Vec<String>,
    focus: FocusHandle,
}

impl EventEmitter<FormEvent> for DeleteAll {}

impl DeleteAll {
    pub fn new(
        store: Entity<Store>,
        project: Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // For how large they are.
        if let Some(live) = store.read(cx).live() {
            live.read_volume_sizes();
        }
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            volumes: compose::volumes(&project, store.read(cx).snapshot()),
            store,
            project,
            focus,
        }
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let volumes: Vec<_> = self.volumes.iter().map(String::as_str).collect();
        let snapshot = self.store.read(cx).snapshot();
        let kept = volume_snapshots::they_stay(volumes.iter().copied(), snapshot);
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!(
                "Delete {} and {}?",
                self.project.name,
                count("volumes", volumes.len())
            ),
            Some(&format!(
                "{}. What is in there is lost, and cannot be brought back.{}",
                names(&volumes),
                kept.map(|kept| format!(" {kept}")).unwrap_or_default()
            )),
            &[
                PromptButton::ok("Delete All"),
                PromptButton::cancel("Cancel"),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.delete(cx));
            }
        })
        .detach();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let (name, volumes) = (self.project.name.clone(), self.volumes.clone());
        let job = Job::new(
            format!("Deleting {name}"),
            format!("delete {name}"),
            move |sockets, worker| {
                let engine = sockets.engine()?;
                compose::delete(&engine, &sockets.docker, &name, &volumes, worker)
            },
        );
        begin(&self.store, job, cx);
    }
}

impl Render for DeleteAll {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let sizes = &self.store.read(cx).snapshot().volume_sizes;
        let volumes = self.volumes.iter().map(|name| {
            let size = sizes.get(name).map(|size| Size(*size).to_string());
            pair(name.clone(), size.unwrap_or_default(), colors)
        });
        let containers = self.project.containers.iter();
        let containers = containers.map(|one| pair("", one.name.clone(), colors));
        let kept = volume_snapshots::they_stay(
            self.volumes.iter().map(String::as_str),
            self.store.read(cx).snapshot(),
        );
        let groups = vec![
            text(
                "All of this goes, and the project's networks. What is in the volumes cannot be \
                 brought back. The images and the project's files stay.",
            ),
            group("Volumes", colors)
                .children(volumes)
                .children(kept.map(text)),
            group("Containers", colors).children(containers),
        ];
        let label = format!("Delete with {}…", count("volumes", self.volumes.len()));
        let ask = cx.listener(|this, _: &ClickEvent, window, cx| this.ask(window, cx));
        let foot = div().child(danger_button("delete-all", label, colors).on_click(ask));
        let title = format!("Delete {} with its volumes", self.project.name);
        let content = Content::Groups(groups);
        let frame = form::frame(title.into(), None, content, Some(foot), window, cx);
        held(frame, &self.focus, cx)
    }
}

#[cfg(test)]
mod tests;
