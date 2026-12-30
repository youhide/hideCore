//! Making a volume: an empty one, one with what is in a tar file, or a copy of another
//! one. Exporting one is asked for here too, as a copy that goes to a file.

use std::path::{Path, PathBuf};

use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent,
    PathPromptOptions, Render, SharedString, Subscription, Window, div, prelude::*, px,
};
use hidecore_client::live::Snapshot;
use hidecore_client::volumes::{self, Care};

use crate::extra::Offer;
use crate::form::{self, Content, Form, FormEvent};
use crate::icons::Icon;
use crate::list::Kind;
use crate::pane::group;
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::volumes::Volumes;
use crate::widgets::{button, icon_button, main_button, segmented, spinner};
use crate::work::Job;

/// What the form is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    New,
    /// The same, and it asks for the file at once.
    Import,
    /// Of the volume of this name, whose files only a container of its own can read. All others
    /// are copied by the engine: see [`volume_snapshots`](crate::volume_snapshots).
    Duplicate(String),
    Export(String),
}

impl Purpose {
    /// Opens the form for it from a menu.
    pub fn offer(self, label: &'static str) -> Offer {
        Offer::edit(label, move |store, window, cx| {
            NewVolume::for_(self.clone(), store, window, cx)
        })
    }

    /// The volume that is read, if one is.
    fn source(&self) -> Option<&str> {
        match self {
            Self::New | Self::Import => None,
            Self::Duplicate(name) | Self::Export(name) => Some(name),
        }
    }
}

const CARES: [(Option<Care>, &str); 3] = [
    (Some(Care::Pause), "Pause"),
    (Some(Care::Stop), "Stop and Start Again"),
    (Some(Care::AsIs), "Leave Running"),
];

pub struct NewVolume {
    store: Entity<Store>,
    purpose: Purpose,
    name: Entity<TextField>,
    /// The tar file it is made from.
    file: Option<PathBuf>,
    /// What to do about the containers that write to the source, once the user chose.
    care: Option<Care>,
    gzip: bool,
    /// Docker is asked for it now.
    creating: bool,
    problem: Option<SharedString>,
    /// Has the keyboard where there is no name to type.
    keys: FocusHandle,
    _heard: [Subscription; 2],
}

impl EventEmitter<FormEvent> for NewVolume {}

impl Form for NewVolume {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextField::new("", "Name of the volume", window, cx));
        Self {
            _heard: [
                shown::subscribe(&name, cx, Self::heard),
                // Containers may start or stop while it is open.
                cx.observe(&store, |_, _, cx| cx.notify()),
            ],
            store,
            purpose: Purpose::New,
            name,
            file: None,
            care: None,
            gzip: false,
            creating: false,
            problem: None,
            keys: cx.focus_handle(),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.purpose {
            Purpose::Export(_) => window.focus(&self.keys, cx),
            _ => self.name.update(cx, |name, cx| name.focus(window, cx)),
        }
    }
}

fn is_taken(name: &str, snapshot: &Snapshot) -> bool {
    snapshot.volumes.iter().any(|volume| volume.name == name)
}

/// The running containers that may write to a volume, by name.
fn writers(volume: &str, snapshot: &Snapshot) -> Vec<String> {
    let containers = snapshot.containers.iter();
    containers
        .filter(|one| volumes::may_write(one) && one.volumes.iter().any(|name| name == volume))
        .map(|one| one.title().to_owned())
        .collect()
}

/// What a volume made from a file could be called: the file's name without its endings.
fn name_from(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let name = [".gz", ".tgz", ".tar"]
        .iter()
        .fold(name.as_ref(), |name, end| {
            name.strip_suffix(end).unwrap_or(name)
        });
    name.to_owned()
}

impl NewVolume {
    /// The form for something else than a new one, from the menu of a volume. It has the
    /// keyboard.
    pub fn for_(
        purpose: Purpose,
        store: Entity<Store>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut form = Self::new(store, window, cx);
        form.purpose = purpose;
        match &form.purpose {
            Purpose::Duplicate(from) => {
                let snapshot = form.store.read(cx).snapshot();
                let name = volumes::free_name(from, |name| is_taken(name, snapshot));
                form.name.update(cx, |field, cx| field.set_text(&name, cx));
            }
            Purpose::Import => form.choose_file(cx),
            Purpose::New | Purpose::Export(_) => {}
        }
        form.focus(window, cx);
        form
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
            TextFieldEvent::Confirmed if field.read(cx).has_keyboard(window) => self.go(cx),
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    fn say(&mut self, problem: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.problem = Some(problem.into());
        cx.notify();
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            let _ = this.update(cx, |this, cx| match picked {
                Ok(paths) => {
                    if let Some(file) = paths.and_then(|paths| paths.into_iter().next()) {
                        this.take_file(file, cx);
                    }
                }
                Err(error) => this.say(format!("Could not ask for a file: {error}"), cx),
            });
        })
        .detach();
    }

    fn take_file(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.name.update(cx, |name, cx| {
            if name.text().trim().is_empty() {
                name.set_text(&name_from(&file), cx);
            }
        });
        (self.file, self.problem) = (Some(file), None);
        cx.notify();
    }

    /// Does what the form is for, if it has all it needs.
    fn go(&mut self, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        let name = self.name.read(cx).text().trim().to_owned();
        if !matches!(self.purpose, Purpose::Export(_)) {
            if name.is_empty() {
                return self.say("It needs a name.", cx);
            }
            if !volumes::is_name(&name) {
                return self.say(format!("Docker does not take it: {}.", volumes::NAMES), cx);
            }
            if is_taken(&name, self.store.read(cx).snapshot()) {
                return self.say(format!("There is a volume named {name} already."), cx);
            }
        }
        match (self.purpose.clone(), self.file.clone()) {
            (Purpose::New | Purpose::Import, None) => self.create(name, cx),
            (Purpose::New | Purpose::Import, Some(file)) => {
                let job = Job::guest(
                    format!("Importing {name}"),
                    format!("import {name}"),
                    move |engine, control, worker| {
                        volumes::import(engine, control, &file, &name, worker)
                    },
                );
                self.begin(job, cx);
            }
            (Purpose::Duplicate(from), _) => {
                let Some(care) = self.care(&from, cx) else {
                    return;
                };
                let job = Job::guest(
                    format!("Duplicating {from}"),
                    format!("duplicate {from}"),
                    move |engine, control, worker| {
                        volumes::duplicate(engine, control, &from, &name, care, worker)
                    },
                );
                self.begin(job, cx);
            }
            (Purpose::Export(from), _) => {
                if self.care(&from, cx).is_some() {
                    self.ask_where(from, cx);
                }
            }
        }
    }

    /// What was chosen about the containers that write to a volume, which has to be
    /// chosen if there are any.
    fn care(&mut self, volume: &str, cx: &mut Context<Self>) -> Option<Care> {
        if writers(volume, self.store.read(cx).snapshot()).is_empty() {
            return Some(Care::Unused);
        }
        if self.care.is_none() {
            self.say("Choose what the running containers do meanwhile.", cx);
        }
        self.care
    }

    fn create(&mut self, name: String, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let made = store.docker(move |engine| volumes::create(engine, &name));
        (self.creating, self.problem) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let made = made.await;
            let _ = this.update(cx, |this, cx| {
                this.creating = false;
                match made {
                    Ok(name) => cx.emit(FormEvent::Made(name)),
                    Err(error) => {
                        this.say(format!("Could not create it: {error}"), cx);
                        cx.emit(FormEvent::Failed);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The system asks where, and also before a file that is there is replaced.
    fn ask_where(&mut self, volume: String, cx: &mut Context<Self>) {
        let home = std::env::home_dir().unwrap_or_default();
        let downloads = home.join("Downloads");
        let folder = if downloads.is_dir() { downloads } else { home };
        let end = if self.gzip { "tar.gz" } else { "tar" };
        let picked = cx.prompt_for_new_path(&folder, Some(&format!("{volume}.{end}")));
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            let _ = this.update(cx, |this, cx| match picked {
                Ok(Some(to)) => this.export(volume, to, cx),
                Ok(None) => {}
                Err(error) => this.say(format!("Could not ask where: {error}"), cx),
            });
        })
        .detach();
    }

    fn export(&mut self, volume: String, to: PathBuf, cx: &mut Context<Self>) {
        // A container may have started while the system asked.
        let Some(care) = self.care(&volume, cx) else {
            return;
        };
        let gzip = self.gzip;
        let job = Job::guest(
            format!("Exporting {volume}"),
            format!("export {volume}"),
            move |engine, control, worker| {
                volumes::export(engine, control, &volume, &to, gzip, care, worker)
            },
        );
        self.begin(job, cx);
    }

    fn begin(&mut self, job: Job, cx: &mut Context<Self>) {
        let work = self.store.update(cx, |store, cx| {
            let work = store.begin(Volumes::NAME, job, cx);
            // The size of what is new.
            cx.observe(&work, |store, work, cx| {
                if work.read(cx).is_over()
                    && let Some(live) = store.live()
                {
                    live.read_volume_sizes();
                }
            })
            .detach();
            work
        });
        cx.emit(FormEvent::Began(work));
    }

    fn render_file(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let choose = button("choose-file", "Choose File…", colors)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.choose_file(cx)));
        let chosen = self.file.as_ref().map(|file| {
            let forget = cx.listener(|this, _: &ClickEvent, _, cx| {
                (this.file, this.problem) = (None, None);
                cx.notify();
            });
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(28.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start()
                        .font_family(crate::MONOSPACE)
                        .text_xs()
                        .child(file.display().to_string()),
                )
                .child(
                    icon_button("forget-file", Icon::Close, "Make it empty", colors)
                        .on_click(forget),
                )
        });
        group("What is in it", colors)
            .child(about(
                "Nothing, or all that is in a .tar or .tar.gz file, such as an exported volume.",
                colors,
            ))
            .children(chosen)
            .child(div().flex().child(choose))
    }

    /// What to do about the containers that write to the source, while there are any.
    fn render_care(&self, cx: &mut Context<Self>) -> Option<Div> {
        const TITLE: &str = "Containers meanwhile";
        let colors = Colors::get(cx);
        let source = self.purpose.source()?;
        let writers = writers(source, self.store.read(cx).snapshot());
        if writers.is_empty() {
            return None;
        }
        let this = cx.weak_entity();
        let choose = move |care: Option<Care>, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                (this.care, this.problem) = (care, None);
                cx.notify();
            });
        };
        let means = match self.care {
            Some(Care::Pause) => {
                "They stand still until it is copied. The copy is as a power cut would leave it, \
                 which databases can start from. Keep hideCore open until then: it resumes them."
            }
            Some(Care::Stop) => {
                "The safest copy: they end first and write all they have. Keep hideCore open \
                 until then: it starts them again."
            }
            Some(Care::AsIs) => {
                "Nothing stands still. The copy of a database may be one that it cannot open."
            }
            _ => "",
        };
        let text = format!(
            "Running now, with this volume: {}. What they write during the copy may be in it only \
             in part.",
            writers.join(", ")
        );
        Some(
            group(TITLE, colors)
                .child(about(text, colors))
                .child(
                    div()
                        .flex()
                        .child(segmented(TITLE, &CARES, self.care, choose, colors)),
                )
                .child(about(means, colors)),
        )
    }

    fn render_gzip(&self, cx: &mut Context<Self>) -> Div {
        let press = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.gzip = !this.gzip;
            cx.notify();
        });
        form::switch(
            "gzip",
            "Compress it",
            "The file is smaller, a .tar.gz, and takes longer to write.",
            self.gzip,
            Colors::get(cx),
            |toggle| toggle.on_click(press),
        )
    }
}

fn about(text: impl Into<SharedString>, colors: Colors) -> Div {
    div().text_xs().text_color(colors.muted).child(text.into())
}

impl Render for NewVolume {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let name = |about| form::field("Name", &self.name, about, colors);
        let is_here = self.store.read(cx).elsewhere().is_none();
        let (title, go, groups): (_, _, Vec<_>) = match &self.purpose {
            Purpose::New | Purpose::Import => (
                "New volume".to_owned(),
                if self.file.is_some() {
                    "Import Volume"
                } else {
                    "Create Volume"
                },
                std::iter::once(name("Containers mount it by this name."))
                    // The agent writes the files of a volume, and is only in our own engine.
                    .chain(is_here.then(|| self.render_file(cx)))
                    .collect(),
            ),
            Purpose::Duplicate(from) => (
                format!("Duplicate {from}"),
                "Duplicate",
                vec![name(
                    "The copy is a volume of its own, in no project, with all that is in this one.",
                )],
            ),
            Purpose::Export(from) => (
                format!("Export {from}"),
                "Export…",
                vec![
                    group("File", colors).child(about(
                        "Everything in it goes into one tar file, with its owners and rights. \
                         The + of this page makes a volume from it again, here or on another \
                         computer.",
                        colors,
                    )),
                    self.render_gzip(cx),
                ],
            ),
        };
        let groups = groups.into_iter().chain(self.render_care(cx)).collect();
        let foot = if self.creating {
            let turning = spinner(px(16.), colors.accent);
            div().h(px(32.)).flex().items_center().child(turning)
        } else {
            let press = cx.listener(|this, _: &ClickEvent, _, cx| this.go(cx));
            div().child(
                main_button("create", go, colors)
                    .debug_selector(|| "go".into())
                    .on_click(press),
            )
        };
        let frame = form::frame(
            self.store.read(cx).on_it(&title).into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(foot),
            window,
            cx,
        );
        div()
            .size_full()
            .track_focus(&self.keys)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(FormEvent::Close);
                    cx.stop_propagation();
                }
            }))
            .child(frame)
    }
}

#[cfg(test)]
mod tests;
