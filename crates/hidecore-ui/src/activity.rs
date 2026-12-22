//! The Activity section: what the running containers use, together and one by
//! one, while somebody looks.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    Bounds, ClickEvent, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseMoveEvent, PathBuilder, Pixels, Render, Role, Subscription, Task,
    UniformListScrollHandle, Window, canvas, div, point, prelude::*, px, uniform_list,
};
use hidecore_client::activity::{EVERY, Load, Looking, Sample};
use hidecore_client::show::{self, Size};
use hidecore_core::model::EngineState;

use crate::engine;
use crate::list::ListEvent;
use crate::store::Store;
use crate::table::{self, Width};
use crate::theme::Colors;

/// How many looks the curves hold: two minutes of them.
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

struct Row {
    id: String,
    name: String,
    /// `None` until it was looked at twice.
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
    selected: Option<String>,
    sample: Sample,
    /// What all of them used together, the last look at the end.
    history: VecDeque<Load>,
    /// The moment under the pointer, as the looks since.
    pointed: Option<(Measure, usize)>,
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
                cx.observe_window_visibility(window, |this, visibility, _, cx| {
                    this.window_shows = visibility.is_visible();
                    this.follow(cx);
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
            open: false,
            window_shows: window.visibility().is_visible(),
            following: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
        }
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
                        if this.history.len() == KEPT {
                            this.history.pop_front();
                        }
                        this.history.push_back(sample.total());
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
        let containers = &self.store.read(cx).snapshot().containers;
        let mut rows: Vec<_> = containers
            .iter()
            .filter(|container| container.state.is_up())
            .filter(|container| {
                show::finds(
                    &self.filter,
                    &[container.name.clone(), container.image.clone()],
                )
            })
            .map(|container| Row {
                id: container.id.clone(),
                name: container.name.clone(),
                load: self.sample.loads.get(&container.id).copied(),
            })
            .collect();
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
        let selected = self.selected.as_deref();
        let index = self
            .shown
            .iter()
            .position(|row| selected == Some(row.id.as_str()));
        if let Some(index) = table::moved(event, index, self.shown.len()) {
            self.selected = Some(self.shown[index].id.clone());
            table::reveal(&self.scroll, index);
            cx.notify();
        } else {
            match (event.keystroke.key.as_str(), index) {
                ("enter", Some(index)) => {
                    cx.emit(ListEvent::ShowContainer(self.shown[index].id.clone()));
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
            (Some((_, load)), _) | (None, Some(load)) => measure.write(load),
            (None, None) => "–".to_owned(),
        };
        let about = match pointed {
            Some((0, _)) => "Now".to_owned(),
            Some((looks, _)) => format!("{} seconds ago", looks as u64 * EVERY.as_secs()),
            None => about,
        };
        let points: Vec<_> = self.history.iter().map(|load| measure.of(load)).collect();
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

    fn row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let row = &self.shown[index];
        let id = row.id.clone();
        let selected = self.selected.as_ref() == Some(&id);
        let mut label = Vec::new();
        let cells: Vec<_> = COLUMNS
            .iter()
            .map(|&(column, title, width)| {
                let text = row.cell(column);
                if column == Column::Name {
                    label.push(text.clone());
                } else if !text.is_empty() {
                    label.push(format!("{title} {text}"));
                }
                let quiet = matches!(column, Column::Network | Column::Disk);
                table::cell(width)
                    .when(quiet, |cell| cell.text_xs().text_color(colors.muted))
                    .child(text)
            })
            .collect();
        table::row(index, self.shown.len(), label.join(", "), selected, colors)
            .children(cells)
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(ListEvent::ShowContainer(id.clone()));
            }))
    }

    fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let headers: Vec<_> = COLUMNS
            .iter()
            .map(|&(column, title, width)| {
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
        let empty = (count == 0).then(|| {
            if self.filter.trim().is_empty() {
                engine::message(
                    "Nothing runs",
                    "A container shows here while it runs.",
                    colors,
                )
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
                table::body("activity", "containers", count, &self.focus, colors)
                    .on_key_down(cx.listener(Self::on_key))
                    .map(|body| match empty {
                        Some(empty) => body.child(empty),
                        None => body.child(rows),
                    }),
            )
    }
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
        let resting = match self.store.read(cx).snapshot().engine {
            Some(EngineState::Frozen) => Some((
                "Paused while idle",
                "The containers use no CPU, and keep their memory.",
            )),
            Some(EngineState::Stopped | EngineState::Stopping) => {
                Some(("hideCore is asleep", "Nothing runs, so nothing is used."))
            }
            Some(EngineState::Starting) => Some(("Waking up", "The Linux VM is starting.")),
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
        let of = match memory {
            0 => String::new(),
            _ => format!("of {} in the VM", Size(memory)),
        };
        // Linux, Docker and what they keep in memory are in it too.
        let vm = self.sample.vm.map(|vm| {
            format!(
                "The Linux VM takes {} of this computer's memory and {} of a processor, \
                 everything in it included.",
                Size(vm.memory),
                show::percent(vm.cpus),
            )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_4()
                    .p_4()
                    .child(self.tile(Measure::Cpu, "CPU of all containers", cpu, cx))
                    .child(self.tile(Measure::Memory, "Memory of all containers", of, cx)),
            )
            .children(vm.map(|vm| {
                div()
                    .id("vm")
                    .role(Role::Paragraph)
                    .aria_label(vm.clone())
                    .flex_none()
                    .px_4()
                    .pb_4()
                    .text_xs()
                    .text_color(colors.muted)
                    .child(vm)
            }))
            .child(self.render_table(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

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
