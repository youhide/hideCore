//! The Commands section: the command line and the Docker context, ready to
//! copy. It needs no engine, so it works with the VM stopped.

use std::time::Duration;

use gpui::{
    ClickEvent, ClipboardItem, Context, IntoElement, Render, Role, ScrollHandle, SharedString,
    Window, div, prelude::*, px,
};
use hidecore_client::show;
use hidecore_core::paths::{Paths, docker_host};

use crate::engine;
use crate::icons::Icon;
use crate::scroll_bar;
use crate::theme::Colors;
use crate::widgets::{caption, icon_button};

/// How long a copied command says so.
const COPIED: Duration = Duration::from_millis(1500);

struct Group {
    title: &'static str,
    commands: Vec<Entry>,
}

struct Entry {
    command: SharedString,
    what: &'static str,
}

fn entry(command: impl Into<SharedString>, what: &'static str) -> Entry {
    Entry {
        command: command.into(),
        what,
    }
}

fn groups(paths: Option<&Paths>) -> Vec<Group> {
    let mut docker = vec![
        entry("docker ps", "The containers that run."),
        entry(
            "docker compose up --detach",
            "Runs the project of the folder you are in.",
        ),
        entry(
            "docker context use hidecore",
            "Sends docker commands to hideCore again, if you went to another engine.",
        ),
    ];
    if let Some(paths) = paths {
        let host = docker_host(&paths.docker_socket);
        docker.push(entry(
            if cfg!(windows) {
                format!("$env:DOCKER_HOST = \"{host}\"")
            } else {
                format!("export DOCKER_HOST={host}")
            },
            "For tools that do not know Docker contexts.",
        ));
    }
    vec![
        Group {
            title: "Docker",
            commands: docker,
        },
        Group {
            title: "hideCore",
            commands: vec![
                entry("hidecore start", "Starts hideCore, now and at every login."),
                entry("hidecore status", "Whether it runs, and what runs in it."),
                entry(
                    "hidecore logs --follow",
                    "What the daemon says, as it says it.",
                ),
                entry(
                    if cfg!(target_os = "linux") {
                        "hidecore logs --engine"
                    } else {
                        "hidecore logs --vm"
                    },
                    "What Linux and Docker say in it.",
                ),
                entry("hidecore config", "Opens config.toml in your editor."),
                entry("hidecore stop", "Stops everything until the next start."),
            ],
        },
    ]
}

pub struct Commands {
    groups: Vec<Group>,
    filter: String,
    copied: Option<SharedString>,
    scroll: ScrollHandle,
}

impl Commands {
    pub fn new() -> Self {
        Self {
            groups: groups(Paths::current().as_ref()),
            filter: String::new(),
            copied: None,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.filter = filter.to_owned();
        scroll_bar::to_top(&self.scroll);
        cx.notify();
    }

    fn copy(&mut self, command: SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
        self.copied = Some(command.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            let _ = this.update(cx, |this, cx| {
                // Another one may have been copied since.
                if this.copied.as_ref() == Some(&command) {
                    this.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn row(&self, entry: &Entry, last: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let command = entry.command.clone();
        let copied = self.copied.as_ref() == Some(&command);
        let (glyph, label) = if copied {
            (Icon::Check, "Copied".into())
        } else {
            (Icon::Copy, SharedString::from(format!("Copy {command}")))
        };
        div()
            .id(command.clone())
            .role(Role::ListItem)
            .aria_label(SharedString::from(format!("{command}. {}", entry.what)))
            .flex()
            .items_center()
            .gap_4()
            .px_4()
            .py_3()
            .when(!last, |row| {
                row.border_b_1().border_color(colors.border.opacity(0.6))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .font_family(crate::MONOSPACE)
                            .text_sm()
                            .truncate()
                            .child(command.clone()),
                    )
                    .child(div().text_xs().text_color(colors.muted).child(entry.what)),
            )
            .child(icon_button("copy", glyph, label, colors).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.copy(command.clone(), cx)),
            ))
    }
}

fn matches(entry: &Entry, filter: &str) -> bool {
    show::finds(filter, &[entry.command.to_string(), entry.what.to_owned()])
}

impl Render for Commands {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let mut groups = Vec::new();
        for group in &self.groups {
            let shown: Vec<_> = group
                .commands
                .iter()
                .filter(|entry| matches(entry, &self.filter))
                .collect();
            if shown.is_empty() {
                continue;
            }
            let last = shown.len() - 1;
            let rows: Vec<_> = shown
                .into_iter()
                .enumerate()
                .map(|(index, entry)| self.row(entry, index == last, cx))
                .collect();
            groups.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(caption(group.title, colors))
                    .child(
                        div()
                            .id(group.title)
                            .role(Role::List)
                            .aria_label(group.title)
                            .rounded_lg()
                            .border_1()
                            .border_color(colors.border)
                            .bg(colors.card)
                            .children(rows),
                    ),
            );
        }
        let empty = groups.is_empty();
        let page = div()
            .flex()
            .flex_col()
            .gap_6()
            .p_6()
            .max_w(px(900.))
            .children(groups)
            .when(empty, |list| {
                list.child(engine::message(
                    "Nothing found",
                    "No command matches the search.",
                    colors,
                ))
            });
        scroll_bar::page("commands", "Commands", page).with(&self.scroll)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_found_by_what_they_do() {
        let paths = Paths::for_home(std::path::Path::new("/Users/ana"));
        let all = groups(Some(&paths));
        let found = |filter: &str| -> Vec<_> {
            all.iter()
                .flat_map(|group| &group.commands)
                .filter(|entry| matches(entry, filter))
                .map(|entry| entry.command.to_string())
                .collect()
        };
        assert_eq!(found("every login"), ["hidecore start"]);
        assert_eq!(found("docker_host").len(), 1);
        assert!(found("nothing like this").is_empty());
        assert_eq!(found("").len(), 10);
    }
}
