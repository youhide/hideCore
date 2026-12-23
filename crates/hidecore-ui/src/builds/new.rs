//! Building a folder: its Dockerfile, the name of the image, for which processors, and the
//! arguments.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, IntoElement, PathPromptOptions, Render,
    SharedString, Subscription, Window, div, prelude::*,
};
use hidecore_client::images::Name;
use hidecore_client::new_build::NewBuild;

use super::{Builds, build_over, job, taken};
use crate::form::{self, Content, Form, FormEvent};
use crate::icons::Icon;
use crate::list::Kind;
use crate::pane::group;
use crate::shown;
use crate::store::Store;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::Colors;
use crate::widgets::{button, icon_button, main_button, segmented};

/// For which processors it is built, as Docker calls them.
const PROCESSORS: [(&[&str], &str); 4] = [
    (&[], "This computer's"),
    (&["linux/amd64"], "Intel or AMD"),
    (&["linux/arm64"], "ARM"),
    (&["linux/amd64", "linux/arm64"], "Both"),
];

/// The name and the value of an argument.
struct Argument {
    /// Tells it from the others, which come and go.
    number: usize,
    fields: [Entity<TextField>; 2],
    _events: [Subscription; 2],
}

pub struct NewBuildForm {
    store: Entity<Store>,
    folder: Entity<TextField>,
    file: Entity<TextField>,
    name: Entity<TextField>,
    processors: &'static [&'static str],
    arguments: Vec<Argument>,
    /// How many there have been.
    numbers: usize,
    problem: Option<SharedString>,
    _fields: [Subscription; 3],
}

impl EventEmitter<FormEvent> for NewBuildForm {}

impl Form for NewBuildForm {
    fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |hint: &'static str| cx.new(|cx| TextField::new("", hint, window, cx));
        let folder = field("Such as ~/src/shop");
        let file = field("Dockerfile");
        let name = field("Such as shop:1");
        Self {
            _fields: [&folder, &file, &name].map(|field| shown::subscribe(field, cx, Self::heard)),
            store,
            folder,
            file,
            name,
            processors: PROCESSORS[0].0,
            arguments: Vec::new(),
            numbers: 0,
            problem: None,
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.folder
            .update(cx, |folder, cx| folder.focus(window, cx));
    }
}

/// The whole path of what the user wrote, where `~` is the home folder.
fn whole(text: &str, home: Option<&Path>) -> PathBuf {
    let rest = text.strip_prefix('~');
    let rest = rest.filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    match (rest, home) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => text.into(),
    }
}

impl NewBuildForm {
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
            TextFieldEvent::Confirmed if field.read(cx).has_keyboard(window) => {
                self.build(window, cx);
            }
            TextFieldEvent::Confirmed => {}
            TextFieldEvent::Cancelled => cx.emit(FormEvent::Close),
        }
    }

    pub(super) fn add_argument(
        &mut self,
        texts: [&str; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let [name, value] = texts;
        let fields = [(name, "Name"), (value, "Value")]
            .map(|(text, hint)| cx.new(|cx| TextField::new(text, hint, window, cx)));
        fields[0].update(cx, |name, cx| name.focus(window, cx));
        self.numbers += 1;
        self.arguments.push(Argument {
            number: self.numbers,
            _events: [&fields[0], &fields[1]].map(|field| shown::subscribe(field, cx, Self::heard)),
            fields,
        });
        cx.notify();
    }

    fn ask_for_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            let _ = this.update(cx, |this, cx| {
                match picked {
                    Ok(paths) => {
                        for path in paths.unwrap_or_default() {
                            this.set_folder(&path.to_string_lossy(), cx);
                        }
                    }
                    Err(error) => {
                        let problem = format!("Could not ask for a folder: {error}");
                        this.problem = Some(problem.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn set_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        self.folder
            .update(cx, |folder, cx| folder.set_text(path, cx));
        self.problem = None;
    }

    /// What the fields say. No error has the value of an argument.
    fn asked(&self, cx: &App) -> Result<NewBuild, String> {
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_owned();
        let name = text(&self.name);
        let names = if name.is_empty() {
            Vec::new()
        } else {
            let name = Name::parse(&name)?;
            if name.is_fixed() {
                return Err("A name for a new image has no @ in it.".to_owned());
            }
            vec![name.to_string()]
        };
        let mut arguments = BTreeMap::new();
        for Argument { fields, .. } in &self.arguments {
            // Spaces may be part of a value.
            let (name, value) = (text(&fields[0]), fields[1].read(cx).text().to_owned());
            if name.is_empty() && value.is_empty() {
                continue;
            }
            if arguments.insert(name.clone(), value).is_some() {
                return Err(format!("The argument {name} is there twice."));
            }
        }
        let file = text(&self.file);
        let home = std::env::home_dir();
        let new = NewBuild {
            folder: whole(&text(&self.folder), home.as_deref()),
            file: (!file.is_empty()).then(|| whole(&file, home.as_deref())),
            names,
            platforms: self
                .processors
                .iter()
                .map(|one| (*one).to_owned())
                .collect(),
            arguments,
            ..NewBuild::default()
        };
        new.check().map_err(|problem| format!("{problem}."))?;
        Ok(new)
    }

    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new = match self.asked(cx) {
            Ok(new) => new,
            Err(problem) => {
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        let taken = taken(&new.names, &[], &self.store.read(cx).snapshot().images);
        if taken.is_empty() {
            return self.begin(new, cx);
        }
        let yes = build_over(&new.name(), &taken, window, cx);
        cx.spawn(async move |this, cx| {
            if yes.await {
                let _ = this.update(cx, |this, cx| this.begin(new, cx));
            }
        })
        .detach();
    }

    fn begin(&mut self, new: NewBuild, cx: &mut Context<Self>) {
        let work = self
            .store
            .update(cx, |store, cx| store.begin(Builds::NAME, job(new), cx));
        cx.emit(FormEvent::Began(work));
    }

    fn render_folder(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let choose = cx.listener(|this, _: &ClickEvent, _, cx| this.ask_for_folder(cx));
        let choose = button("choose-folder", "Choose…", colors).on_click(choose);
        group("Folder", colors)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.folder.clone()))
                    .child(choose),
            )
            .child(word("What the Dockerfile can copy from.", colors))
    }

    fn render_processors(&self, cx: &mut Context<Self>) -> Div {
        const TITLE: &str = "Processors";
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        let choose = move |processors: &'static [&'static str], cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.processors = processors;
                cx.notify();
            });
        };
        let all = segmented(TITLE, &PROCESSORS, self.processors, choose, colors);
        let about = "For another than this computer's, each step is translated while it runs, and takes longer.";
        group(TITLE, colors)
            .child(div().flex().child(all))
            .child(word(about, colors))
    }

    fn render_arguments(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let rows = self.arguments.iter().map(|argument| {
            let number = argument.number;
            let [name, value] = argument.fields.clone();
            let field = |field| div().flex_1().min_w_0().child(field);
            let drop = icon_button(("drop", number), Icon::Trash, "Take it out", colors)
                .debug_selector(|| "drop-argument".into())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.arguments.retain(|one| one.number != number);
                    this.problem = None;
                    cx.notify();
                }));
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(field(name))
                .child(div().flex_none().text_color(colors.muted).child("="))
                .child(field(value))
                .child(drop)
        });
        let rows: Vec<_> = rows.collect();
        let add = cx.listener(|this, _: &ClickEvent, window, cx| {
            this.add_argument(["", ""], window, cx);
        });
        let add = button("add-argument", "Add Argument", colors)
            .debug_selector(|| "add-argument".into())
            .on_click(add);
        let about = "For each ARG of the Dockerfile. Whoever has the image can read them: no \
                     passwords.";
        group("Arguments", colors)
            .children(rows)
            .child(div().flex().child(add))
            .child(word(about, colors))
    }
}

fn word(text: &'static str, colors: Colors) -> Div {
    div().text_xs().text_color(colors.muted).child(text)
}

impl Render for NewBuildForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let groups = vec![
            self.render_folder(cx),
            form::field(
                "Dockerfile",
                &self.file,
                "In the folder, or anywhere by its whole path.",
                colors,
            ),
            form::field(
                "Name",
                &self.name,
                "Of the image. Without one, only its ID tells it from others.",
                colors,
            ),
            self.render_processors(cx),
            self.render_arguments(cx),
        ];
        let build = cx.listener(|this, _: &ClickEvent, window, cx| this.build(window, cx));
        let foot = div().child(main_button("build", "Build", colors).on_click(build));
        form::frame(
            "Build a folder".into(),
            self.problem.clone(),
            Content::Groups(groups),
            Some(foot),
            window,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_folder_has_a_short_name() {
        let home = Path::new("/home/ana");
        assert_eq!(whole("~/src/shop", Some(home)), home.join("src/shop"));
        assert_eq!(whole("~", Some(home)), home);
        for other in ["~ben/x", "/x/~", "api.Dockerfile"] {
            assert_eq!(whole(other, Some(home)), Path::new(other));
        }
    }
}
