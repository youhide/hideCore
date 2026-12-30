//! What can be chosen for a Linux machine, when it is made and later: the
//! folders it sees, its ports, whether it sleeps, and whether virtual machines run in it.

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Div, EventEmitter, FontWeight, IntoElement,
    PathPromptOptions, Render, SharedString, Subscription, Window, div, prelude::*,
};
use hidecore_client::show::HOST;
use hidecore_client::{machines, usb};
use hidecore_core::config::Config;
use hidecore_core::kvm::Lacks;
use hidecore_core::machine::{Choices, Share};
use hidecore_core::model::EngineState;
use hidecore_core::usb::{Device, NAMES, Usb};

use crate::daemon;
use crate::icons::Icon;
use crate::pane::group;
use crate::settings::WINDOWS;
use crate::theme::Colors;
use crate::widgets::{button, icon_button, segmented, toggle};

/// The user changed something.
pub struct Changed;

/// The user wants Linux to have the device with this ID again.
pub struct Give(pub String);

/// Whether a machine has a switch for windows (ADR 0040). On a Mac they are off until Settings
/// has them on, and until then there is nothing to choose.
fn has_windows(config: &Config) -> bool {
    WINDOWS && (config.desktop.windows || cfg!(target_os = "linux"))
}

pub struct ChoicesEditor {
    choices: Choices,
    config: Config,
    problem: Option<SharedString>,
    /// What is plugged into this computer, for a machine that is there (ADR 0046).
    devices: Option<(Usb, Option<EngineState>)>,
    /// Why it cannot have virtual machines on this computer.
    lacks: Option<Lacks>,
    /// Looks again when the user comes back to the window, maybe from having changed that.
    activation: Option<Subscription>,
}

impl EventEmitter<Changed> for ChoicesEditor {}
impl EventEmitter<Give> for ChoicesEditor {}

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
            devices: None,
            // Known without asking.
            lacks: cfg!(target_os = "macos").then_some(Lacks::Mac),
            activation: None,
        }
    }

    /// Asks the engine what this computer can do.
    fn look(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            // Not the one of who runs the tests.
            return;
        }
        let status = cx.background_spawn(async { daemon::status() });
        cx.spawn(async move |this, cx| {
            // It stays as it was while nobody answers.
            if let Some(status) = status.await {
                let _ = this.update(cx, |this, cx| this.lacks(status.lacks_kvm, cx));
            }
        })
        .detach();
    }

    pub(crate) fn lacks(&mut self, lacks: Option<Lacks>, cx: &mut Context<Self>) {
        if self.lacks != lacks {
            self.lacks = lacks;
            cx.notify();
        }
    }

    pub fn choices(&self) -> &Choices {
        &self.choices
    }

    /// The engine may have taken other settings.
    pub fn set_config(&mut self, config: Config, cx: &mut Context<Self>) {
        if self.config != config {
            self.config = config;
            cx.notify();
        }
    }

    /// Shows others, as when something else changed them.
    pub fn set(&mut self, choices: Choices, config: Config, cx: &mut Context<Self>) {
        if self.choices != choices || self.config != config {
            self.choices = choices;
            self.config = config;
            cx.notify();
        }
    }

    pub fn set_devices(&mut self, usb: &Usb, engine: Option<EngineState>, cx: &mut Context<Self>) {
        if self.devices.as_ref().map(|(usb, engine)| (usb, *engine)) != Some((usb, engine)) {
            self.devices = Some((usb.clone(), engine));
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

    /// Nothing where serial ports stay with this computer, unless one was chosen before.
    fn render_devices(&self, cx: &mut Context<Self>) -> Option<Div> {
        let colors = Colors::get(cx);
        let (usb, engine) = self.devices.as_ref()?;
        if !usb.wanted && self.choices.devices.is_empty() {
            return None;
        }
        let all = usb::choices(usb, &self.choices.devices);
        let text = if !usb.wanted {
            "Serial ports stay with this computer: Settings has them turned off."
        } else if all.is_empty() {
            "No board or serial adapter is plugged in."
        } else {
            "What is turned on here goes to Linux, and this machine has it whenever it is plugged \
             in. While a program there has it open, none on this computer can."
        };
        let rows = all.into_iter().enumerate().map(|(index, one)| {
            let (name, state) = match &one.device {
                Some(device) => {
                    let (state, _) = usb::state(device, *engine);
                    let state = match usb::why(device, *engine) {
                        Some(why) => format!("{state}. {why}"),
                        None => state.to_owned(),
                    };
                    (usb::name(device), state)
                }
                None => (one.link.clone(), "Not plugged in".to_owned()),
            };
            // Its file in the machine, or on this computer: two of a kind have the same name.
            let file = match &one.device {
                Some(device) if !one.chosen => device.file.clone().unwrap_or_default(),
                _ => format!("{NAMES}/{}", one.link),
            };
            let copy = one.chosen.then(|| {
                let (label, file) = (format!("Copy {file}"), file.clone());
                icon_button(("copy-device", index), Icon::Copy, label, colors)
                    .flex_none()
                    .on_click(move |_: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(file.clone()));
                    })
            });
            let file = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_start()
                        .font_family(crate::MONOSPACE)
                        .text_xs()
                        .child(file),
                )
                .children(copy);
            // One that this computer took back: Linux gets it again from here.
            let is_back = |device: &Device| one.chosen && !device.given;
            let give = one.device.filter(is_back).map(|device| {
                let give = button(("give-device", index), "Give to Linux", colors);
                give.debug_selector(|| "give-device".into())
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(Give(device.id.clone()));
                    }))
            });
            let (chosen, link) = (one.chosen, one.link);
            let selector = format!("machine-device-{link}");
            let switch = toggle(("machine-device", index), name.clone(), chosen, colors)
                .flex_none()
                .debug_selector(move || selector)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.change(
                        |choices| match chosen {
                            true => choices.devices.retain(|one| *one != link),
                            false => choices.devices.push(link.clone()),
                        },
                        cx,
                    );
                }));
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name))
                        .child(about(state, colors))
                        .child(file)
                        .children(give.map(|give| div().flex().pt_1().child(give))),
                )
                .child(switch)
        });
        Some(
            group("Serial ports", colors)
                .child(about(text, colors))
                .children(rows),
        )
    }

    fn render_windows(&self, cx: &mut Context<Self>) -> Div {
        const TITLE: &str = "Windows on this desktop";
        const OFF: &str = if cfg!(target_os = "macos") {
            "Its programs open no windows here. Those that have one lose it, and most of them end."
        } else {
            "Its programs open no windows here. One that is open stays until its program ends."
        };
        let colors = Colors::get(cx);
        let on = self.choices.windows;
        let text = if !self.config.desktop.windows {
            "Settings has windows of Linux programs turned off for all machines."
        } else if on {
            "Its programs open windows here, and read the clipboard while they have the focus. \
             A shell that is open since before does not know the way."
        } else {
            OFF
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
                        .debug_selector(|| "machine-windows".into())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.change(|choices| choices.windows = !on, cx);
                        })),
                ),
        )
    }

    /// Nothing where nobody could do anything about it, unless it is on.
    fn render_virtual_machines(&self, cx: &mut Context<Self>) -> Option<Div> {
        const TITLE: &str = "Virtual machines";
        let colors = Colors::get(cx);
        let on = self.choices.virtual_machines;
        // Turning it off is always possible.
        let lacks = self.lacks.filter(|_| !on);
        if matches!(lacks, Some(Lacks::Intel | Lacks::Mac)) {
            return None;
        }
        let switch = toggle("machine-virtual-machines", TITLE, on, colors)
            .flex_none()
            .debug_selector(|| "machine-virtual-machines".into());
        let switch = match lacks {
            Some(_) => switch.opacity(0.4),
            None => switch.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.change(|choices| choices.virtual_machines = !on, cx);
            })),
        };
        let commands = self.lacks.map(Lacks::commands).unwrap_or_default();
        let copy = (!commands.is_empty()).then(|| {
            div().flex().child(
                button("copy-kvm", "Copy", colors)
                    .debug_selector(|| "copy-kvm".into())
                    .on_click(move |_: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(commands.join("\n")));
                    }),
            )
        });
        let all = group(TITLE, colors)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Run virtual machines in it"),
                            )
                            .child(about(
                                "It gets /dev/kvm, for Android's emulator, QEMU and the like. Few \
                                 machines need it.",
                                colors,
                            )),
                    )
                    .child(switch),
            )
            .children(self.lacks.map(|lacks| about(lacks.why(), colors)))
            .children(commands.iter().map(|command| {
                div()
                    .font_family(crate::MONOSPACE)
                    .text_xs()
                    .child(*command)
            }))
            .children(copy);
        Some(all)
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.activation.is_none() {
            let look = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                if window.is_window_active() {
                    this.look(cx);
                }
            };
            self.activation = Some(cx.observe_window_activation(window, look));
            self.look(cx);
        }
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
            .children(self.render_devices(cx))
            .children(has_windows(&self.config).then(|| self.render_windows(cx)))
            .child(self.render_sleep(cx))
            .children(self.render_virtual_machines(cx))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Modifiers, TestAppContext, WindowAppearance, px, size};
    use hidecore_core::usb::At;

    use super::*;

    #[gpui::test]
    fn virtual_machines_are_turned_on_only_where_they_can_run(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
        let (editor, cx) =
            cx.add_window_view(|_, _| ChoicesEditor::new(Choices::default(), Config::default()));
        cx.simulate_resize(size(px(500.), px(900.)));
        let press = |lacks, cx: &mut gpui::VisualTestContext| {
            editor.update(cx, |editor, cx| editor.lacks(lacks, cx));
            cx.run_until_parked();
            let switch = cx
                .debug_bounds("machine-virtual-machines")
                .expect("a switch");
            cx.simulate_click(switch.center(), Modifiers::default());
            let copies = cx.debug_bounds("copy-kvm").is_some();
            let on = editor.read_with(cx, |editor, _| editor.choices().virtual_machines);
            (on, copies)
        };
        assert_eq!(press(Some(Lacks::Device), cx), (false, false));
        assert_eq!(press(Some(Lacks::Permission), cx), (false, true));
        assert_eq!(press(None, cx), (true, false));
        // Off is always possible.
        assert_eq!(press(Some(Lacks::Intel), cx), (false, false));
        // And then there is nothing to turn on.
        cx.run_until_parked();
        assert!(cx.debug_bounds("machine-virtual-machines").is_none());
    }

    #[gpui::test]
    fn windows_are_chosen_where_the_settings_have_them(cx: &mut TestAppContext) {
        const SWITCH: &str = "machine-windows";
        cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
        let mut config = Config::default();
        config.desktop.windows = false;
        let choices = Choices::of_a_new_one();
        let (editor, cx) = cx.add_window_view(|_, _| ChoicesEditor::new(choices, config.clone()));
        cx.simulate_resize(size(px(500.), px(900.)));
        cx.run_until_parked();
        // On Linux it is there and says that Settings has them off.
        let linux = cfg!(target_os = "linux");
        assert_eq!(cx.debug_bounds(SWITCH).is_some(), linux);
        // The settings were applied while the machine is on the screen.
        config.desktop.windows = true;
        editor.update(cx, |editor, cx| editor.set_config(config, cx));
        cx.run_until_parked();
        if !WINDOWS {
            assert!(cx.debug_bounds(SWITCH).is_none());
            return;
        }
        let switch = cx.debug_bounds(SWITCH).expect("a switch");
        cx.simulate_click(switch.center(), Modifiers::default());
        assert!(editor.read_with(cx, |editor, _| !editor.choices().windows));
    }

    #[gpui::test]
    fn a_device_is_chosen_and_stays_so_while_it_is_away(cx: &mut TestAppContext) {
        const BOARD: &str = "usb-Maker_Board_1-if00";
        const SWITCH: &str = "machine-device-usb-Maker_Board_1-if00";
        cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
        let (editor, cx) =
            cx.add_window_view(|_, _| ChoicesEditor::new(Choices::default(), Config::default()));
        cx.simulate_resize(size(px(500.), px(900.)));
        let given = Rc::new(RefCell::new(Vec::new()));
        let _heard = cx.update(|_, cx| {
            let given = given.clone();
            cx.subscribe(&editor, move |_, Give(id): &Give, _| {
                given.borrow_mut().push(id.clone())
            })
        });
        let board = Device {
            id: "its ID".into(),
            link: Some(BOARD.into()),
            name: "Board".into(),
            maker: String::new(),
            serial: String::new(),
            vendor: 1,
            product: 2,
            file: Some("/dev/cu.usbmodem1".into()),
            given: false,
            at: At::Here,
            trouble: None,
        };
        let show = |wanted, devices: &[&Device], cx: &mut gpui::VisualTestContext| {
            let usb = Usb {
                can: true,
                wanted,
                devices: devices.iter().map(|&device| device.clone()).collect(),
            };
            editor.update(cx, |editor, cx| editor.set_devices(&usb, None, cx));
            cx.run_until_parked();
        };
        let press = |what: &'static str, cx: &mut gpui::VisualTestContext| {
            let what = cx.debug_bounds(what).expect(what);
            cx.simulate_click(what.center(), Modifiers::default());
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| editor.choices().devices.clone())
        };
        // Nothing to choose from where Linux gets none, nor in the form of a new machine.
        cx.run_until_parked();
        assert!(cx.debug_bounds(SWITCH).is_none());
        show(false, &[], cx);
        assert!(cx.debug_bounds(SWITCH).is_none());

        show(true, &[&board], cx);
        assert!(cx.debug_bounds("give-device").is_none());
        assert_eq!(press(SWITCH, cx), [BOARD]);
        // The user took it back, or it has not gone to Linux yet.
        assert_eq!(press("give-device", cx), [BOARD]);
        assert_eq!(*given.borrow(), ["its ID"]);

        // Pulled out, or with all of them turned off, it can still be taken from the machine.
        show(true, &[], cx);
        assert!(cx.debug_bounds("give-device").is_none());
        show(false, &[], cx);
        assert_eq!(press(SWITCH, cx), [""; 0]);
        cx.run_until_parked();
        assert!(cx.debug_bounds(SWITCH).is_none());
    }
}
