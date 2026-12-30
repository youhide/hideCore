//! One whole computer up close (ADR 0042): its screen, how it is doing, and what was chosen
//! for it. And the pane of the Machines page, which has these beside the Linux machines.

use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight,
    IntoElement, PromptButton, PromptLevel, Render, SharedString, Subscription, Window, div,
    prelude::*,
};
use hidecore_client::live::Action;
use hidecore_client::{computers, show};
use hidecore_core::computer::{Choices, Computer, Order};
use hidecore_platform::Host;

use crate::icons::Icon;
use crate::list::{Kind, Verb};
use crate::machine::MachinePane;
use crate::machines::Machines;
use crate::pane::{self, Pane, PaneEvent, group};
use crate::settings::step;
use crate::store::Store;
use crate::theme::Colors;
use crate::widgets::{Tone, button, icon_button, main_button, problem_bar, stepper, strip, toggle};

const GIB: u64 = 1 << 30;
const MEMORY: [u64; 11] = [2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64];
/// What is left to this Mac at the least.
const LEFT: u64 = 4 * GIB;

/// How much memory one can have on a Mac with `all` of it.
fn memory(all: u64) -> impl DoubleEndedIterator<Item = u64> {
    let most = all.saturating_sub(LEFT).max(MEMORY[0] * GIB);
    let sizes = MEMORY.into_iter().map(|size| size * GIB);
    sizes.filter(move |size| *size <= most)
}

/// Asks whether to pull the plug of one, and does.
pub fn cut(store: &Entity<Store>, name: &str, window: &mut Window, cx: &mut App) {
    let answers = [
        PromptButton::ok("Cut the Power"),
        PromptButton::cancel("Cancel"),
    ];
    let question = format!("Cut the power of {name}?");
    let detail = Some(computers::CUT);
    let answer = window.prompt(PromptLevel::Warning, &question, detail, &answers, cx);
    let (store, name) = (store.clone(), name.to_owned());
    window
        .spawn(cx, async move |cx| {
            if answer.await != Ok(0) {
                return;
            }
            let action = Action::OrderComputer(name.clone(), Order::Cut);
            let Ok(done) = cx.update(|_, cx| store.read(cx).act(action)) else {
                return;
            };
            let Err(error) = done.await else { return };
            let _ = cx.update(|window, cx| {
                let ok = [PromptButton::cancel("OK")];
                let what = format!("Could not cut the power of {name}");
                let why = error.to_string();
                let read = window.prompt(PromptLevel::Critical, &what, Some(&why), &ok, cx);
                cx.spawn(async move |_| read.await).detach();
            });
        })
        .detach();
}

/// The pane of the Machines page: of a Linux machine, or of a whole computer.
pub struct AnyPane {
    store: Entity<Store>,
    is: Is,
    _asks: Subscription,
}

enum Is {
    Linux(Entity<MachinePane>),
    Whole(Entity<ComputerPane>),
}

impl EventEmitter<PaneEvent> for AnyPane {}

fn is_whole(store: &Entity<Store>, name: &str, cx: &App) -> bool {
    let mut all = store.read(cx).snapshot().computers.iter();
    all.any(|one| one.name == name)
}

impl Pane for AnyPane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        fn passed_on<P: Pane>(pane: &Entity<P>, cx: &mut Context<AnyPane>) -> Subscription {
            cx.subscribe(pane, |_, _, event: &PaneEvent, cx| cx.emit(event.clone()))
        }
        let of = store.clone();
        let (is, asks) = if is_whole(&store, &id, cx) {
            let pane = cx.new(|cx| ComputerPane::new(of, id, cx));
            let asks = passed_on(&pane, cx);
            (Is::Whole(pane), asks)
        } else {
            let pane = cx.new(|cx| MachinePane::new(of, id, cx));
            let asks = passed_on(&pane, cx);
            (Is::Linux(pane), asks)
        };
        Self {
            store,
            is,
            _asks: asks,
        }
    }

    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        match (&self.is, is_whole(&self.store, &id, cx)) {
            (Is::Linux(pane), false) => pane.update(cx, |pane, cx| pane.show(id, cx)),
            (Is::Whole(pane), true) => pane.update(cx, |pane, cx| pane.show(id, cx)),
            _ => *self = Self::new(self.store.clone(), id, cx),
        }
        cx.notify();
    }

    fn look(&mut self, tab: &'static str, cx: &mut Context<Self>) {
        if let Is::Linux(pane) = &self.is {
            pane.update(cx, |pane, cx| pane.look(tab, cx));
        }
    }
}

#[cfg(test)]
impl AnyPane {
    pub fn linux(&self) -> Option<&Entity<MachinePane>> {
        match &self.is {
            Is::Linux(pane) => Some(pane),
            Is::Whole(_) => None,
        }
    }
}

impl Render for AnyPane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let view: AnyView = match &self.is {
            Is::Linux(pane) => pane.clone().into(),
            Is::Whole(pane) => pane.clone().into(),
        };
        div().size_full().child(view)
    }
}

/// What lets the user choose what one has.
pub trait Chooses: 'static {
    fn change(&mut self, change: impl FnOnce(&mut Choices), cx: &mut Context<Self>)
    where
        Self: Sized;
}

fn stepped<T: Chooses>(
    title: &'static str,
    value: String,
    (steps, now): (impl DoubleEndedIterator<Item = u64> + Clone, u64),
    change: fn(&mut Choices, u64),
    cx: &mut Context<T>,
) -> AnyElement {
    let press = |up| {
        step(steps.clone(), now, up).map(|next| {
            cx.listener(move |this: &mut T, _: &ClickEvent, _, cx| {
                this.change(|choices| change(choices, next), cx);
            })
        })
    };
    let (less, more) = (press(false), press(true));
    stepper(title, value, less, more, Colors::get(cx)).into_any_element()
}

/// What one has, for the user to choose.
pub fn render_choices<T: Chooses>(choices: &Choices, host: &Host, cx: &mut Context<T>) -> Div {
    let colors = Colors::get(cx);
    let row = |title: &'static str, text: String, control: AnyElement| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .py_1()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().text_xs().text_color(colors.muted).child(text)),
            )
            .child(div().flex_none().child(control))
    };
    let cpus = stepped(
        "Processors",
        choices.cpus.to_string(),
        (1..=host.cpus as u64, choices.cpus.into()),
        |choices, cpus| choices.cpus = cpus as u32,
        cx,
    );
    let sizes: Vec<_> = memory(host.memory).collect();
    let held = stepped(
        "Memory",
        format!("{} GB", choices.memory / GIB),
        (sizes.into_iter(), choices.memory),
        |choices, memory| choices.memory = memory,
        cx,
    );
    let sharp = choices.sharp;
    let sharper = toggle("sharp", "Sharper, and slower", sharp, colors)
        .on_click(cx.listener(move |this: &mut T, _: &ClickEvent, _, cx| {
            this.change(|choices| choices.sharp = !sharp, cx);
        }))
        .into_any_element();
    group("What it has", colors)
        .child(row(
            "Processors",
            format!("How many of {}'s it may use.", computers::HERE),
            cpus,
        ))
        .child(row("Memory", computers::takes(choices.memory), held))
        .child(row(
            "Sharper, and slower",
            format!(
                "It draws every pixel of {}'s screen. Without a graphics card of its own, that \
                 takes it longer.",
                computers::HERE
            ),
            sharper,
        ))
}

pub struct ComputerPane {
    store: Entity<Store>,
    name: String,
    /// As the list last had it.
    computer: Option<Computer>,
    /// What the user wants, which the daemon may yet have to write down.
    choices: Option<Choices>,
    /// Whether something was changed while it was on, which counts from its next start.
    waits: bool,
    problem: Option<SharedString>,
    host: Host,
    _store: Subscription,
}

impl EventEmitter<PaneEvent> for ComputerPane {}

impl Pane for ComputerPane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        let mut pane = Self {
            _store: cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx)),
            store,
            name: String::new(),
            computer: None,
            choices: None,
            waits: false,
            problem: None,
            host: hidecore_platform::detect(),
        };
        pane.show(id, cx);
        pane
    }

    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.name = id;
        (self.computer, self.choices) = (None, None);
        self.waits = false;
        self.problem = None;
        self.refresh(cx);
    }
}

impl ComputerPane {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut all = self.store.read(cx).snapshot().computers.iter();
        let computer = all.find(|one| one.name == self.name).cloned();
        if computer == self.computer {
            return;
        }
        if let Some(computer) = &computer {
            self.waits &= computer.now.is_some();
            let before = self.computer.as_ref().map(|before| &before.kept.choices);
            // What the user does next must not be undone by old news.
            if before != Some(&computer.kept.choices) {
                self.choices = Some(computer.kept.choices.clone());
            }
        }
        self.computer = computer;
        cx.notify();
    }
}

impl Chooses for ComputerPane {
    fn change(&mut self, change: impl FnOnce(&mut Choices), cx: &mut Context<Self>) {
        let (Some(computer), Some(choices)) = (&self.computer, &mut self.choices) else {
            return;
        };
        change(choices);
        self.waits |= computer.now.is_some();
        self.problem = None;
        let action = Action::SetComputer(self.name.clone(), choices.clone());
        let done = self.store.read(cx).act(action);
        cx.spawn(async move |this, cx| {
            if let Err(error) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some(format!("Could not change it: {error}").into());
                    // As it is, not as it was wished.
                    let is = this.computer.as_ref();
                    this.choices = is.map(|computer| computer.kept.choices.clone());
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }
}

impl ComputerPane {
    /// Its screen, or what brings it.
    fn render_screen(&self, computer: &Computer, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let store = self.store.read(cx);
        let verbs = if store.can_act() && store.doing(Machines::NAME, &self.name).is_none() {
            verbs(computer)
        } else {
            Vec::new()
        };
        let (label, verb) = match computer.now {
            None => ("Start", Verb::Start),
            Some(_) => ("Open Its Screen", Verb::Screen),
        };
        let open = verbs.contains(&verb).then(|| {
            let press = cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(PaneEvent::Do(verb)));
            div()
                .flex()
                .pt_1()
                .child(main_button("open-screen", label, colors).on_click(press))
        });
        group("Screen", colors)
            .child(div().text_xs().text_color(colors.muted).child(
                "Its desktop is in a window of its own. Closing that window leaves it on, with \
                 all that is open in it.",
            ))
            // Its menu says so on a Mac.
            .children(cfg!(target_os = "linux").then(|| {
                let text = "Ctrl, Alt and Enter fill the screen with it, and leave it again.";
                div().text_xs().text_color(colors.muted).child(text)
            }))
            .children(open)
    }

    /// At the foot, where it moves nothing from under the pointer.
    fn render_news(&self, computer: &Computer, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = Colors::get(cx);
        let trouble = computer.now.and_then(|now| now.trouble());
        if let Some(trouble) = trouble {
            let text = trouble.text().to_owned();
            let news = strip("trouble", text, Tone::Failed, Vec::new(), colors);
            return Some(news.into_any_element());
        }
        let restless = computer.now.is_some_and(|now| now.stays_on);
        if restless {
            let screen = button("look", "Open Its Screen", colors)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PaneEvent::Do(Verb::Screen))));
            let cuts = button("cut", "Cut the Power…", colors)
                .debug_selector(|| "cut".into())
                .on_click(cx.listener(|this, _, window, cx| {
                    let (store, name) = (this.store.clone(), this.name.clone());
                    cut(&store, &name, window, cx);
                }));
            let text = "It was told to turn off, and is still on. It may wait for an answer on \
                        its screen.";
            let actions = vec![screen.into_any_element(), cuts.into_any_element()];
            let news = strip("stays-on", text.to_owned(), Tone::News, actions, colors);
            return Some(news.into_any_element());
        }
        let text = "What you changed counts once it starts again.".to_owned();
        self.waits
            .then(|| strip("choices-wait", text, Tone::News, Vec::new(), colors).into_any_element())
    }
}

/// What can be done to one now.
pub fn verbs(computer: &Computer) -> Vec<Verb> {
    match computer.now {
        None => vec![Verb::Start, Verb::Delete],
        // Its window comes by itself.
        Some(now) if !now.on => Vec::new(),
        // It ends by itself. Who made it gives it up in the form.
        Some(now) if now.leaving || now.installing.is_some() => vec![Verb::Screen],
        Some(_) => vec![Verb::Screen, Verb::Stop],
    }
}

impl Render for ComputerPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let (Some(computer), Some(choices)) = (self.computer.clone(), self.choices.clone()) else {
            return div().size_full().into_any_element();
        };
        let (state, mood) = show::computer_state(&computer);
        let system = show::computer_system(&computer);
        let problem = self.problem.clone();
        let is_own = problem.is_some();
        let ended = computer.error.as_ref();
        let ended = ended.map(|error| format!("It ended: {error}").into());
        let problem = problem.or(ended).map(|problem: SharedString| {
            let dismiss = is_own.then(|| {
                icon_button("dismiss", Icon::Close, "Dismiss", colors).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.problem = None;
                        cx.notify();
                    },
                ))
            });
            problem_bar(problem, colors).children(dismiss)
        });
        let groups = vec![
            self.render_screen(&computer, cx),
            render_choices(&choices, &self.host, cx),
        ];
        let news = self.render_news(&computer, cx);
        let can = pane::Can::of(
            self.store.read(cx),
            Machines::NAME,
            &computer.name,
            verbs(&computer),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane::header(
                computer.name.clone(),
                Some((state.to_owned(), mood)),
                system,
                can,
                window,
                cx,
            ))
            .children(problem)
            .child(div().flex_1().min_h_0().child(pane::scrolling(
                "computer",
                &computer.name,
                groups,
            )))
            .children(news)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_mac_keeps_memory_for_itself() {
        let most = |all: u64| memory(all * GIB).next_back().unwrap() / GIB;
        assert_eq!(most(16), 12);
        assert_eq!(most(8), 4);
        assert_eq!(most(4), 2);
        assert_eq!(most(128), 64);
    }
}
