//! The Activity section: what the running containers and machines use, together
//! and one by one, and where the VM's memory goes, while somebody looks. Of another
//! computer it is what its Docker tells: its containers.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Instant;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    Bounds, ClickEvent, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseMoveEvent, PathBuilder, Pixels, Render, Role, Subscription, Task,
    UniformListScrollHandle, Window, canvas, div, point, prelude::*, px, uniform_list,
};
use hidecore_client::activity::{self, Load, Looking, Part, Sample, Taken};
use hidecore_client::show::{self, Size};
use hidecore_core::model::EngineState;
use hidecore_core::room::RoomLeft;

use crate::engine;
use crate::icons::{Icon, icon};
use crate::list::ListEvent;
use crate::scroll_bar;
use crate::shown;
use crate::store::Store;
use crate::table::{self, Width};
use crate::theme::Colors;
use crate::widgets::pressable;

/// How many looks the curves hold: two minutes of them, and five of another computer.
const KEPT: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    Name,
    Cpu,
    Memory,
    Network,
    Disk,
}

const COLUMNS: [(Column, &str, Width); 5] = [
    (Column::Name, "Name", Width::Share),
    (Column::Cpu, "CPU", Width::Fixed(80.)),
    (Column::Memory, "Memory", Width::Fixed(90.)),
    (Column::Network, "Network", Width::Fixed(190.)),
    (Column::Disk, "Disk", Width::Fixed(190.)),
];

/// Those that can say something, on an engine that counts the disk or does not.
fn columns(has_disk: bool) -> impl Iterator<Item = (Column, &'static str, Width)> {
    COLUMNS
        .into_iter()
        .filter(move |(column, ..)| *column != Column::Disk || has_disk)
}

/// The two curves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Measure {
    Cpu,
    Memory,
}

impl Measure {
    fn of(self, load: &Load) -> f64 {
        match self {
            Self::Cpu => load.cpus,
            Self::Memory => load.memory as f64,
        }
    }

    fn write(self, load: &Load) -> String {
        match self {
            Self::Cpu => show::percent(load.cpus),
            Self::Memory => Size(load.memory).to_string(),
        }
    }

    /// The least the top of the curve stands for, so that next to nothing
    /// looks like it.
    fn least_top(self) -> f64 {
        match self {
            Self::Cpu => 0.1,
            Self::Memory => 64e6,
        }
    }
}

/// What a row is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum What {
    /// By ID.
    Container(String),
    /// All of its containers, by its ID.
    Pod(String),
    /// By name.
    Machine(String),
}

impl What {
    /// Shows it in its own section.
    fn show(&self) -> ListEvent {
        match self {
            Self::Container(id) => ListEvent::Container(id.clone()),
            Self::Pod(id) => ListEvent::Pod(id.clone()),
            Self::Machine(name) => ListEvent::Machine(name.clone()),
        }
    }
}

struct Row {
    what: What,
    name: String,
    /// `None` until it was looked at twice. A machine's has no network or disk.
    load: Option<Load>,
}

impl Row {
    fn cell(&self, column: Column) -> String {
        let Some(load) = &self.load else {
            return match column {
                Column::Name => self.name.clone(),
                _ => String::new(),
            };
        };
        match column {
            Column::Name => self.name.clone(),
            Column::Cpu => show::percent(load.cpus),
            Column::Memory => Size(load.memory).to_string(),
            Column::Network => both(load.received, "in", load.sent, "out"),
            Column::Disk => both(load.read, "read", load.written, "written"),
        }
    }

    fn compare(&self, other: &Self, column: Column) -> Ordering {
        let by = |value: fn(&Load) -> f64| {
            let of = |row: &Self| row.load.as_ref().map_or(-1., value);
            of(self).total_cmp(&of(other))
        };
        match column {
            Column::Name => show::natural(&self.name, &other.name),
            // As it is shown, or rows that look the same would change places.
            Column::Cpu => by(|load| (load.cpus * 1000.).round()),
            Column::Memory => by(|load| load.memory as f64),
            Column::Network => by(|load| load.received + load.sent),
            Column::Disk => by(|load| load.read + load.written),
        }
    }
}

/// `1.2 kB/s in, 300 B/s out`, without what is nothing.
fn both(first: f64, one: &str, second: f64, other: &str) -> String {
    let parts = [(first, one), (second, other)].map(|(bytes, what)| (show::rate(bytes), what));
    let parts = parts.iter().filter(|(rate, _)| !rate.is_empty());
    let parts: Vec<_> = parts.map(|(rate, what)| format!("{rate} {what}")).collect();
    parts.join(", ")
}

/// What is looking, and what hears of it.
struct Following {
    _looking: Looking,
    _news: Task<()>,
}

pub struct Activity {
    store: Entity<Store>,
    filter: String,
    /// The column, and whether from the most to the least.
    sort: (Column, bool),
    shown: Vec<Row>,
    selected: Option<What>,
    sample: Sample,
    /// What all of them used together and when, the last look at the end.
    history: VecDeque<(Instant, Load)>,
    /// The moment under the pointer, as the looks since.
    pointed: Option<(Measure, usize)>,
    /// Whether it shows where the memory goes.
    parts_open: bool,
    open: bool,
    window_shows: bool,
    following: Option<Following>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<ListEvent> for Activity {}

impl Activity {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _subscriptions: [
                cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx)),
                shown::each(window, cx, |window, cx| {
                    cx.observe_window_visibility(window, |this: &mut Self, visibility, _, cx| {
                        this.set_window_shows(visibility.is_visible(), cx);
                    })
                }),
            ],
            store,
            filter: String::new(),
            sort: (Column::Cpu, true),
            shown: Vec::new(),
            selected: None,
            sample: Sample::default(),
            history: VecDeque::new(),
            pointed: None,
            parts_open: false,
            open: false,
            window_shows: window.visibility().is_visible(),
            following: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Whose containers it shows.
    pub fn set_store(&mut self, store: &Entity<Store>, cx: &mut Context<Self>) {
        if self.store == *store {
            return;
        }
        self.store = store.clone();
        self._subscriptions[0] = cx.observe(store, |this: &mut Self, _, cx| this.refresh(cx));
        (self.following, self.selected, self.pointed) = (None, None, None);
        self.shown.clear();
        self.follow(cx);
    }

    fn has_disk(&self, cx: &Context<Self>) -> bool {
        static HERE: LazyLock<bool> = LazyLock::new(activity::counts_the_disk);
        match self.store.read(cx).elsewhere() {
            Some(_) => self.sample.has_disk,
            None => *HERE,
        }
    }

    pub fn set_window_shows(&mut self, shows: bool, cx: &mut Context<Self>) {
        self.window_shows = shows;
        self.follow(cx);
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        self.filter = filter.to_owned();
        self.refresh(cx);
    }

    /// Whether the section shows.
    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        self.follow(cx);
    }

    /// Looks while the user can, and only then.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let wanted = self.open && self.window_shows;
        if !wanted {
            self.following = None;
            return;
        }
        if self.following.is_some() {
            return;
        }
        // The curves would join what was not seen in between.
        self.history.clear();
        self.sample = Sample::default();
        let (tell, mut told) = mpsc::unbounded();
        let looking = self.store.read(cx).live().map(|live| {
            live.activity(move |sample| {
                let _ = tell.unbounded_send(sample);
            })
        });
        self.following = looking.map(|looking| Following {
            _looking: looking,
            _news: cx.spawn(async move |this, cx| {
                while let Some(sample) = told.next().await {
                    let heard = this.update(cx, |this, cx| {
                        if sample.begins {
                            this.history.clear();
                        } else if this.history.len() == KEPT {
                            this.history.pop_front();
                        }
                        this.history.push_back((Instant::now(), sample.total()));
                        this.sample = sample;
                        this.refresh(cx);
                    });
                    if heard.is_err() {
                        return;
                    }
                }
            }),
        });
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let snapshot = self.store.read(cx).snapshot();
        let pods = activity::pods(snapshot, &self.sample.loads).into_iter();
        let pods = pods
            .filter(|pod| show::finds(&self.filter, std::slice::from_ref(&pod.name)))
            .map(|pod| Row {
                what: What::Pod(pod.id),
                name: pod.name,
                load: pod.load,
            });
        let containers = snapshot
            .own()
            .filter(|container| container.state.is_up())
            .filter(|container| {
                show::finds(
                    &self.filter,
                    &[container.name.clone(), container.image.clone()],
                )
            })
            .map(|container| Row {
                what: What::Container(container.id.clone()),
                name: container.name.clone(),
                load: self.sample.loads.get(&container.id).copied(),
            });
        let machines = snapshot
            .machines
            .iter()
            .filter(|machine| machine.running)
            .filter(|machine| show::finds(&self.filter, std::slice::from_ref(&machine.name)))
            .map(|machine| Row {
                what: What::Machine(machine.name.clone()),
                name: machine.name.clone(),
                load: self.sample.machines.get(&machine.name).map(|taken| Load {
                    cpus: taken.cpus,
                    memory: taken.memory,
                    ..Load::default()
                }),
            });
        let mut rows: Vec<_> = containers.chain(pods).chain(machines).collect();
        let (column, descending) = self.sort;
        // They come by name, which decides between equals.
        rows.sort_by(|one, other| {
            let order = one.compare(other, column);
            if descending { order.reverse() } else { order }
        });
        self.shown = rows;
        cx.notify();
    }

    fn sort_by(&mut self, column: Column, cx: &mut Context<Self>) {
        // The most first, but names from the start.
        let descending = if self.sort.0 == column {
            !self.sort.1
        } else {
            column != Column::Name
        };
        self.sort = (column, descending);
        self.refresh(cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected.as_ref();
        let index = self
            .shown
            .iter()
            .position(|row| selected == Some(&row.what));
        if let Some(index) = table::moved(event, index, self.shown.len()) {
            self.selected = Some(self.shown[index].what.clone());
            table::reveal(&self.scroll, index);
            cx.notify();
        } else {
            match (event.keystroke.key.as_str(), index) {
                ("enter", Some(index)) => {
                    cx.emit(self.shown[index].what.show());
                }
                ("escape", Some(_)) => {
                    self.selected = None;
                    cx.notify();
                }
                _ => return,
            }
        }
        cx.stop_propagation();
    }

    /// A number for all of them, and how it came to it.
    fn tile(
        &self,
        measure: Measure,
        title: &'static str,
        about: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let last = self.history.back();
        let pointed = self.pointed.and_then(|(pointed, looks)| {
            let at = self.history.len().checked_sub(looks + 1)?;
            (pointed == measure).then(|| (looks, &self.history[at]))
        });
        let value = match (pointed, last) {
            (Some((_, (_, load))), _) | (None, Some((_, load))) => measure.write(load),
            (None, None) => "–".to_owned(),
        };
        let about = match (pointed, last) {
            (Some((0, _)), _) => "Now".to_owned(),
            (Some((_, (then, _))), Some((now, _))) => {
                let ago = now.duration_since(*then).as_secs_f64().round();
                format!("{ago} seconds ago")
            }
            _ => about,
        };
        let points = self.history.iter().map(|(_, load)| measure.of(load));
        let points: Vec<_> = points.collect();
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let label = format!("{title}: {value}. {about}");
        div()
            .id(title)
            .role(Role::Group)
            .aria_label(label)
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_4()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.card)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w(px(180.))
                    .child(div().text_xs().text_color(colors.muted).child(title))
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(value),
                    )
                    .child(div().text_xs().text_color(colors.muted).child(about)),
            )
            .child(
                div()
                    .id("curve")
                    .flex_1()
                    .min_w_0()
                    .h(px(56.))
                    .on_mouse_move(cx.listener({
                        let bounds = bounds.clone();
                        move |this, event: &MouseMoveEvent, _, cx| {
                            let looks = looks_at(event.position.x, bounds.get());
                            let pointed = (looks < this.history.len()).then_some((measure, looks));
                            if this.pointed != pointed {
                                this.pointed = pointed;
                                cx.notify();
                            }
                        }
                    }))
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        if !inside {
                            this.pointed = None;
                            cx.notify();
                        }
                    }))
                    .child(
                        curve(
                            points,
                            measure.least_top(),
                            pointed.map(|(looks, _)| looks),
                            bounds,
                            colors,
                        )
                        .size_full(),
                    ),
            )
    }

    /// What the VM takes of this computer, and, when asked, what for.
    fn render_vm(&self, vm: Taken, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let text = format!(
            "With everything in it, the {} takes {} of memory and {} of a processor.",
            show::HOST,
            Size(vm.memory),
            show::percent(vm.cpus),
        );
        let parts = self.sample.parts();
        let open = self.parts_open && !parts.is_empty();
        let press = if open {
            "Hide details"
        } else {
            "Where the memory goes"
        };
        let known = !parts.is_empty();
        let rows = parts
            .into_iter()
            .map(|(part, bytes)| part_row(part, bytes, vm.memory, colors));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .px_4()
            .pb_4()
            .gap_2()
            .text_xs()
            .text_color(colors.muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .id("vm")
                            .role(Role::Paragraph)
                            .aria_label(text.clone())
                            .flex_1()
                            .min_w_0()
                            .child(text),
                    )
                    .when(known, |line| {
                        line.child(
                            pressable("parts", press, colors)
                                .aria_expanded(open)
                                .flex_none()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_color(colors.accent)
                                .hover(move |button| button.bg(colors.hover))
                                .child(press)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.parts_open = !this.parts_open;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(open, |section| {
                section.child(
                    div()
                        .id("part-list")
                        .role(Role::List)
                        .aria_label("Where the memory goes")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(rows),
                )
            })
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let row = &self.shown[index];
        let what = row.what.clone();
        let selected = self.selected.as_ref() == Some(&what);
        let (glyph, kind) = match what {
            What::Container(_) => (Icon::Container, "container"),
            What::Pod(_) => (Icon::Pod, "pod"),
            What::Machine(_) => (Icon::Machine, "machine"),
        };
        let mut label = Vec::new();
        let cells: Vec<_> = columns(self.has_disk(cx))
            .map(|(column, title, width)| {
                let text = row.cell(column);
                if column == Column::Name {
                    label.push(format!("{text}, {kind}"));
                } else if !text.is_empty() {
                    label.push(format!("{title} {text}"));
                }
                let quiet = matches!(column, Column::Network | Column::Disk);
                table::cell(width)
                    .when(column == Column::Name, |cell| {
                        cell.flex()
                            .items_center()
                            .gap_2()
                            .child(icon(glyph, px(14.), colors.muted))
                    })
                    .when(quiet, |cell| cell.text_xs().text_color(colors.muted))
                    .child(text)
            })
            .collect();
        table::row(index, self.shown.len(), label.join(", "), selected, colors)
            .children(cells)
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(what.show());
            }))
    }

    fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let headers: Vec<_> = columns(self.has_disk(cx))
            .map(|(column, title, width)| {
                let sorted = (self.sort.0 == column).then_some(self.sort.1);
                let press =
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.sort_by(column, cx));
                table::header(title, width, sorted, colors, press)
            })
            .collect();
        let count = self.shown.len();
        let rows = uniform_list(
            "activity-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    // The list may have shrunk since it was laid out.
                    .filter(|index| *index < this.shown.len())
                    .map(|index| this.row(index, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let rows = scroll_bar::list("rows", "Rows", &self.scroll, rows).without_keys();
        let far = self.store.read(cx).elsewhere().map(|far| far.name.clone());
        let what = match far {
            Some(_) => "containers",
            None => "containers and machines",
        };
        let empty = (count == 0).then(|| {
            if self.filter.trim().is_empty() {
                let (title, text) = match far {
                    Some(name) => (
                        format!("Nothing runs on {name}"),
                        "Containers show here while they run.",
                    ),
                    None => (
                        "Nothing runs".to_owned(),
                        "Containers and machines show here while they run.",
                    ),
                };
                engine::message(title, text, colors)
            } else {
                engine::message("Nothing found", "Nothing here matches the search.", colors)
            }
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .border_t_1()
            .border_color(colors.border)
            .child(table::header_row(colors).children(headers))
            .child(
                table::body("activity", what, count, &self.focus, colors)
                    .on_key_down(cx.listener(Self::on_key))
                    .map(|body| match empty {
                        Some(empty) => body.child(empty),
                        None => body.child(rows),
                    }),
            )
    }
}

/// A part of the VM's memory: its name, how much of the `whole` it is, and why.
fn part_row(part: Part, bytes: u64, whole: u64, colors: Colors) -> impl IntoElement {
    let share = (bytes as f64 / whole.max(1) as f64).min(1.) as f32;
    let (name, size, about) = (part.name(), Size(bytes).to_string(), part.about());
    div()
        .id(name)
        .role(Role::ListItem)
        .aria_label(format!("{name}: {size}. {about}"))
        .flex()
        .items_center()
        .gap_4()
        .child(
            div()
                .flex_none()
                .w(px(110.))
                .text_color(colors.text)
                .child(name),
        )
        .child(
            div().flex_1().min_w_0().h(px(6.)).child(
                div()
                    .h_full()
                    .w(gpui::relative(share))
                    .min_w(px(2.))
                    .rounded_full()
                    .bg(colors.accent),
            ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .w(px(70.))
                .justify_end()
                .text_color(colors.text)
                .child(size),
        )
        .child(div().flex_none().w(px(260.)).child(about))
}

/// How many looks ago the moment at `x` is, on a curve in `bounds`.
fn looks_at(x: Pixels, bounds: Bounds<Pixels>) -> usize {
    let step = bounds.size.width / (KEPT - 1) as f32;
    if step <= px(0.) {
        return 0;
    }
    ((bounds.right() - x) / step).round().max(0.) as usize
}

/// A curve from the right, where now is, over the line where nothing is.
fn curve(
    points: Vec<f64>,
    least_top: f64,
    pointed: Option<usize>,
    measured: Rc<Cell<Bounds<Pixels>>>,
    colors: Colors,
) -> gpui::Canvas<()> {
    canvas(
        move |bounds, _, _| measured.set(bounds),
        move |bounds, _, window, _| {
            // Room for the line's own width, and for the dot.
            let top = points.iter().copied().fold(least_top, f64::max);
            let height = bounds.size.height - px(8.);
            let floor = bounds.bottom() - px(2.);
            let step = bounds.size.width / (KEPT - 1) as f32;
            let last = points.len().saturating_sub(1);
            let place = |at: usize| {
                let up = height * (points[at] / top) as f32;
                point(bounds.right() - step * (last - at) as f32, floor - up)
            };
            window.paint_quad(gpui::fill(
                Bounds::from_corners(
                    point(bounds.left(), floor),
                    point(bounds.right(), floor + px(1.)),
                ),
                colors.border,
            ));
            if points.len() > 1 {
                let mut area = PathBuilder::fill();
                let mut line = PathBuilder::stroke(px(2.));
                area.move_to(point(place(0).x, floor));
                line.move_to(place(0));
                for at in 0..points.len() {
                    area.line_to(place(at));
                    if at > 0 {
                        line.line_to(place(at));
                    }
                }
                area.line_to(point(place(last).x, floor));
                area.close();
                if let Ok(area) = area.build() {
                    window.paint_path(area, colors.accent.opacity(0.12));
                }
                if let Ok(line) = line.build() {
                    window.paint_path(line, colors.accent);
                }
            }
            if let Some(at) = pointed.and_then(|looks| last.checked_sub(looks))
                && at < points.len()
            {
                let center = place(at);
                let size = px(8.);
                let corner = point(center.x - size / 2., center.y - size / 2.);
                window.paint_quad(
                    gpui::fill(Bounds::new(corner, gpui::size(size, size)), colors.accent)
                        .corner_radii(size / 2.),
                );
            }
        },
    )
}

impl Render for Activity {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(instead) = engine::instead_of_list(&self.store, cx) {
            return instead;
        }
        let colors = Colors::get(cx);
        // The lists stay as last seen while the VM rests, but it uses nothing.
        let snapshot = self.store.read(cx).snapshot();
        let resting = match snapshot.engine {
            Some(EngineState::Frozen) if snapshot.room == RoomLeft::None => Some((
                "Waits for room",
                "Containers and machines stand still until this computer's disk has some.",
            )),
            Some(EngineState::Frozen) => Some((
                "Paused while idle",
                "The containers use no CPU, and keep their memory.",
            )),
            Some(EngineState::Stopped | EngineState::Stopping) => {
                Some(("hideCore is asleep", "Nothing runs, so nothing is used."))
            }
            Some(EngineState::Starting) => {
                return engine::waiting("Waking up", "The engine is starting.", colors);
            }
            _ => None,
        };
        if let Some((title, text)) = resting {
            return engine::message(title, text, colors).into_any_element();
        }
        let (processors, memory) = (self.sample.processors, self.sample.memory);
        let cpu = match processors {
            0 | 1 => "100% is one processor".to_owned(),
            _ => format!("100% is one of {processors} processors"),
        };
        let far = self.store.read(cx).elsewhere().map(|far| far.name.clone());
        let of = match memory {
            0 => String::new(),
            _ if let Some(name) = far => format!("of {} on {name}", Size(memory)),
            _ if cfg!(target_os = "linux") => format!("of {} on this computer", Size(memory)),
            // Of which other distributions have their part.
            _ if cfg!(windows) => format!("of {} in WSL", Size(memory)),
            _ => format!("of {} in the VM", Size(memory)),
        };
        let lost = engine::lost(&self.store, cx);
        let numbers = div()
            .size_full()
            .flex()
            .flex_col()
            // What was seen last is no longer what is.
            .when(lost.is_some(), |numbers| numbers.opacity(0.55))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_4()
                    .p_4()
                    .child(self.tile(Measure::Cpu, "CPU of all containers", cpu, cx))
                    .child(self.tile(Measure::Memory, "Memory of all containers", of, cx)),
            )
            .children(self.sample.vm.map(|vm| self.render_vm(vm, cx)))
            .child(self.render_table(cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(lost)
            .child(div().flex_1().min_h_0().child(numbers))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{TestAppContext, WindowAppearance, size};
    use hidecore_client::live::{Far, Snapshot};
    use hidecore_client::model::{Container, ContainerState, Labels};
    use hidecore_client::remote::State;

    use super::*;

    #[gpui::test]
    fn another_computer_has_numbers_of_its_own(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
        let container = |name: &str| {
            Arc::new(vec![Container {
                id: name.into(),
                name: name.into(),
                image: String::new(),
                image_id: String::new(),
                state: ContainerState::Running,
                exit_code: None,
                health: None,
                created: 0,
                ports: Vec::new(),
                volumes: Vec::new(),
                networks: Vec::new(),
                labels: Labels::new(),
            }])
        };
        let here = cx.new(|cx| {
            let snapshot = Snapshot {
                engine: Some(EngineState::Running),
                loaded: true,
                containers: container("web"),
                ..Snapshot::default()
            };
            Store::for_a_test(snapshot, cx)
        });
        let far = |connection, seen| Snapshot {
            far: Some(Far {
                name: "nas".into(),
                connection,
                seen,
            }),
            loaded: true,
            containers: container("db"),
            ..Snapshot::default()
        };
        let nas = cx.new(|cx| Store::for_a_test(far(State::Connected, None), cx));
        let (activity, cx) = cx.add_window_view(|window, cx| {
            shown::set(window, cx);
            Activity::new(here.clone(), window, cx)
        });
        let names = |activity: &Activity| {
            let names = activity.shown.iter().map(|row| row.name.clone());
            names.collect::<Vec<_>>()
        };
        activity.update(cx, |activity, cx| {
            activity.set_window_shows(true, cx);
            activity.set_open(true, cx);
            assert_eq!(names(activity), ["web"]);
            activity.selected = Some(What::Container("web".into()));
            activity
                .history
                .push_back((Instant::now(), Load::default()));
            activity.sample.memory = 7;
            activity.set_store(&nas, cx);
            assert_eq!(names(activity), ["db"]);
            assert!(activity.selected.is_none() && activity.history.is_empty());
            assert_eq!(activity.sample.memory, 0);
            // Whether that engine counts the disk, and not this computer's.
            assert!(!activity.has_disk(cx));
            activity.sample.has_disk = true;
            assert!(activity.has_disk(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("lost").is_none());
        // They stay as last seen, under a line that says so.
        nas.update(cx, |store, cx| {
            store.hear_for_a_test(far(State::Away("gone".into()), Some(1)), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("lost").is_some());
        assert_eq!(
            activity.read_with(cx, |activity, _| names(activity)),
            ["db"]
        );
    }

    #[test]
    fn what_moves_is_said_and_what_does_not_is_not() {
        assert_eq!(both(1200., "in", 300., "out"), "1.2 kB/s in, 300 B/s out");
        assert_eq!(both(0., "in", 300., "out"), "300 B/s out");
        assert_eq!(both(0., "in", 0.4, "out"), "");
    }

    #[test]
    fn the_pointer_finds_the_nearest_look() {
        let bounds = Bounds::new(point(px(100.), px(0.)), size(px(118.), px(50.)));
        assert_eq!(looks_at(px(218.), bounds), 0);
        assert_eq!(looks_at(px(216.), bounds), 1);
        assert_eq!(looks_at(px(100.), bounds), KEPT - 1);
        assert_eq!(looks_at(px(100.), Bounds::default()), 0);
    }
}
