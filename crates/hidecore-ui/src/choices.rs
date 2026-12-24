//! What can be chosen for a Linux machine, when it is made and later: the
//! folders it sees, its ports, and whether it sleeps.

use gpui::{
    App, ClickEvent, Context, Div, EventEmitter, FontWeight, IntoElement, PathPromptOptions,
    Render, SharedString, Window, div, prelude::*,
};
use hidecore_client::machines;
use hidecore_client::show::HOST;
use hidecore_core::config::Config;
use hidecore_core::machine::{Choices, Share};

use crate::icons::Icon;
use crate::pane::group;
use crate::theme::Colors;
use crate::widgets::{button, icon_button, segmented, toggle};

/// The user changed something.
pub struct Changed;

/// Whether this system has them already (ADR 0040).
const WINDOWS: bool = cfg!(target_os = "linux");

pub struct ChoicesEditor {
    choices: Choices,
    config: Config,
    problem: Option<SharedString>,
}

impl EventEmitter<Changed> for ChoicesEditor {}

const FOLDERS: [(bool, &str); 2] = [(false, "As in Settings"), (true, "Its own")];
const SLEEP: [(Option<bool>, &str); 3] = [
    (None, "As in Settings"),
    (Some(false), "Sleep"),
    (Some(true), "Keep running"),
];

impl ChoicesEditor {
    pub fn new(choices: Choices, config: Config) -> Self {
        Self {
            choices,
            config,
            problem: None,
        }
    }

    pub fn choices(&self) -> &Choices {
        &self.choices
    }

    /// Shows others, as when something else changed them.
    pub fn set(&mut self, choices: Choices, config: Config, cx: &mut Context<Self>) {
        if self.choices != choices || self.config != config {
            self.choices = choices;
            self.config = config;
            cx.notify();
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut Choices), cx: &mut Context<Self>) {
        self.problem = None;
        change(&mut self.choices);
        cx.emit(Changed);
        cx.notify();
    }

    /// The folders of the settings, as the machine will have them.
    fn settings_folders(&self) -> Vec<Share> {
        let home = std::env::home_dir().unwrap_or_default();
        let shares = self.config.machines.shares.iter();
        shares
            .filter_map(|text| machines::share(text, &home).ok())
            .collect()
    }

    fn add_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(picked) = picked.await else { return };
            let _ = this.update(cx, |this, cx| match picked {
                Ok(paths) => {
                    let mut shares = this.choices.shares.clone().unwrap_or_default();
                    for path in paths.unwrap_or_default() {
                        let path = path.to_string_lossy().into_owned();
                        if shares.iter().all(|share| share.path != path) {
                            let read_only = false;
                            shares.push(Share { path, read_only });
                        }
                    }
                    this.change(|choices| choices.shares = Some(shares), cx);
                }
                Err(error) => {
                    this.problem = Some(format!("Could not ask for a folder: {error}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_folders(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let own = self.choices.shares.is_some();
        let this = cx.weak_entity();
        let settings = self.settings_folders();
        let choose = move |own: bool, cx: &mut App| {
            // Its own begin as the settings have them.
            let shares = own.then(|| settings.clone());
            let _ = this.update(cx, |this, cx| {
                if this.choices.shares.is_some() != own {
                    this.change(|choices| choices.shares = shares, cx);
                }
            });
        };
        let shares = self
            .choices
            .shares
            .clone()
            .unwrap_or_else(|| self.settings_folders());
        let rows = shares.iter().enumerate().map(|(index, share)| {
            let access = if share.read_only {
                "Only to read"
            } else {
                "Read and write"
            };
            let row = div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(gpui::px(28.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start()
                        .font_family(crate::MONOSPACE)
                        .text_xs()
                        .child(share.path.clone()),
                );
            if !own {
                return row.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(colors.muted)
                        .child(access),
                );
            }
            let label = format!("{}: {access}. Press to change", share.path);
            row.child(
                button(("access", index), access, colors)
                    .aria_label(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.change(
                            |choices| {
                                let shares = choices.shares.iter_mut().flatten();
                                for share in shares.skip(index).take(1) {
                                    share.read_only = !share.read_only;
                                }
                            },
                            cx,
                        );
                    })),
            )
            .child(
                icon_button(
                    ("forget", index),
                    Icon::Trash,
                    format!("Take {} from it", share.path),
                    colors,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.change(
                        |choices| {
                            if let Some(shares) = &mut choices.shares {
                                shares.remove(index);
                            }
                        },
                        cx,
                    );
                })),
            )
        });
        const PLACE: &str = if cfg!(windows) {
            r"C:\src is /mnt/c/src in it."
        } else {
            "It has them at the same paths."
        };
        let empty = shares.is_empty().then(|| {
            div()
                .text_xs()
                .child("It sees none of this computer's folders.")
        });
        let add = own.then(|| {
            div().flex().child(
                button("add-folder", "Add Folder…", colors)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add_folder(cx))),
            )
        });
        group("Folders", colors)
            .child(about(format!("{PLACE} {}", machines::FOLDERS), colors))
            .child(
                div()
                    .flex()
                    .child(segmented("Folders", &FOLDERS, own, choose, colors)),
            )
            .children(rows)
            .children(empty)
            .children(add)
    }

    fn render_ports(&self, cx: &mut Context<Self>) -> Div {
        const TITLE: &str = "Ports on this computer's localhost";
        let colors = Colors::get(cx);
        let on = self.choices.ports;
        group("Ports", colors).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(TITLE))
                        .child(about(
                            "What it listens on has the same number here, unless something else \
                             has it.",
                            colors,
                        )),
                )
                .child(
                    toggle("machine-ports", TITLE, on, colors)
                        .flex_none()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.change(|choices| choices.ports = !on, cx);
                        })),
                ),
        )
    }

    fn render_windows(&self, cx: &mut Context<Self>) -> Div {
        const TITLE: &str = "Windows on this desktop";
        let colors = Colors::get(cx);
        let on = self.choices.windows;
        let text = if !self.config.desktop.windows {
            "Settings has windows of Linux programs turned off for all machines."
        } else if on {
            "Its programs open windows here, and read the clipboard while they have the focus. \
             A shell that is open since before does not know the way."
        } else {
            "Its programs open no windows here. One that is open stays until its program ends."
        };
        group("Windows", colors).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(div().font_weight(FontWeight::MEDIUM).child(TITLE))
                        .child(about(text, colors)),
                )
                .child(
                    toggle("machine-windows", TITLE, on, colors)
                        .flex_none()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.change(|choices| choices.windows = !on, cx);
                        })),
                ),
        )
    }

    fn render_sleep(&self, cx: &mut Context<Self>) -> Div {
        const TITLE: &str = "When nobody uses it";
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        let choose = move |keep: Option<bool>, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.change(|choices| choices.keep_running = keep, cx);
            });
        };
        let keep = self.choices.keep_running;
        let text = match keep {
            Some(true) => format!(
                "It starts with hideCore and keeps the {HOST} up, with the memory that takes."
            ),
            _ if keep == Some(false) || self.config.machines.sleep => {
                "It sleeps when no shell is open, nothing a shell left runs, and it listens on no \
                 port. The next shell wakes it."
                    .to_owned()
            }
            _ => format!("It keeps running, and the {HOST} with it."),
        };
        group(TITLE, colors)
            .child(
                div()
                    .flex()
                    .child(segmented(TITLE, &SLEEP, keep, choose, colors)),
            )
            .child(about(text, colors))
    }
}

fn about(text: impl Into<SharedString>, colors: Colors) -> Div {
    div().text_xs().text_color(colors.muted).child(text.into())
}

impl Render for ChoicesEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        div()
            .flex()
            .flex_col()
            .gap_5()
            .children(
                self.problem
                    .clone()
                    .map(|problem| div().text_xs().text_color(colors.bad).child(problem)),
            )
            .child(self.render_folders(cx))
            .child(self.render_ports(cx))
            .children(WINDOWS.then(|| self.render_windows(cx)))
            .child(self.render_sleep(cx))
    }
}
