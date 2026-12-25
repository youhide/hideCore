//! The Builds section: what Docker built and is building, and one build up
//! close, with its steps and their output as they come.

mod cache;
mod new;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FontWeight, IntoElement,
    ListHorizontalSizingBehavior, PromptButton, PromptLevel, Render, Role, SharedString,
    Subscription, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use hidecore_client::builds::{Build, BuildState, Progress, Step};
use hidecore_client::hidden::{self, Hidden};
use hidecore_client::images::Name;
use hidecore_client::live::{Action, Building, Snapshot};
use hidecore_client::model::Image;
use hidecore_client::new_build::{self, NewBuild};
use hidecore_client::show::{self, BuildColumn as Column, Mood, marked};
use hidecore_client::time::Time;

use self::cache::CachePane;
use self::new::NewBuildForm;
use crate::engine;
use crate::extra::{Does, Extra, Offer};
use crate::icons::Icon;
use crate::list::{Cell, Kind, ListEvent, Verb, names};
use crate::pane::{self, LINE_HEIGHT, Pane, PaneEvent, code_line, group, pair};
use crate::scroll_bar;
use crate::store::{Deed, Store};
use crate::table::Width;
use crate::theme::Colors;
use crate::widgets::{button, dot};
use crate::work::Job;

/// The column of the steps' times.
const TIME_WIDTH: f32 = 64.;

pub struct Builds;

/// Builds a folder, with how it goes. The values of its arguments are in none of it.
fn job(new: NewBuild) -> Job {
    let name = new.name();
    Job::new(
        format!("Building {name}"),
        format!("build {name}"),
        move |sockets, worker| new_build::build(&sockets.docker, &new, worker),
    )
}

/// Which of these names another image has here than those in `own`, and would lose.
fn taken(names: &[String], own: &[String], images: &[Image]) -> Vec<String> {
    let names = names.iter().filter_map(|name| Name::parse(name).ok());
    names
        .filter(|name| {
            let holder = name.holder(images);
            holder.is_some_and(|image| !own.contains(&image.id))
        })
        .map(|name| name.to_string())
        .collect()
}

/// The question before a build that takes names from other images.
fn build_over(
    name: &str,
    taken: &[String],
    window: &mut Window,
    cx: &mut App,
) -> impl Future<Output = bool> + use<> {
    let all: Vec<_> = taken.iter().map(String::as_str).collect();
    let lost = match &all[..] {
        [one] => format!(
            "{one} is the name of an image here. If the build ends well, the name goes to the \
             new one, and that one stays without it."
        ),
        all => format!(
            "Images here have these names: {}. If the build ends well, they go to the new one, \
             and those stay without them.",
            names(all)
        ),
    };
    let answer = window.prompt(
        PromptLevel::Warning,
        &format!("Build {name}?"),
        Some(&lost),
        &[PromptButton::ok("Build"), PromptButton::cancel("Cancel")],
        cx,
    );
    async move { answer.await == Ok(0) }
}

/// Builds it once more, as it was asked for then.
fn build_again(build: &Build) -> Offer {
    let new = NewBuild::again(build);
    let off = new.as_ref().err().map(|why| (*why).into());
    let (new, own) = (new.unwrap_or_default(), build.made.clone());
    let call = move |store: &Entity<Store>, window: &mut Window, cx: &mut App| {
        let taken = taken(&new.names, &own, &store.read(cx).snapshot().images);
        let (store, new, name) = (store.clone(), new.clone(), new.name());
        let begin = move |cx: &mut App| {
            store.update(cx, |store, cx| {
                store.begin_in_sight(Builds::NAME, job(new), cx)
            });
        };
        if taken.is_empty() {
            return begin(cx);
        }
        let yes = build_over(&name, &taken, window, cx);
        cx.spawn(async move |cx| {
            if yes.await {
                cx.update(begin);
            }
        })
        .detach();
    };
    Offer {
        off,
        ..Offer::new("Build Again", Does::Call(Rc::new(call))).icon(Icon::Restart)
    }
}

impl Kind for Builds {
    type Item = Build;
    type Column = Column;
    type Pane = BuildPane;
    type Form = NewBuildForm;

    const NAME: &'static str = "builds";
    const COLUMNS: &'static [(Column, &'static str, Width)] = &[
        (Column::Name, "Name", Width::Share),
        (Column::State, "State", Width::Fixed(130.)),
        (Column::Took, "Took", Width::Fixed(110.)),
        (Column::Started, "Started", Width::Fixed(150.)),
    ];
    const MAKES: &'static str = "Build a Folder";
    const VERBS: usize = 1;
    const HINT: &'static str =
        "Build a folder with a Dockerfile. What terminals build shows here too.";

    fn order() -> (Column, bool) {
        (Column::Started, true)
    }

    fn untold(snapshot: &Snapshot) -> Option<&'static str> {
        let none = "Its engine does not tell of them. Docker's does, and Podman's does not.";
        snapshot.no_builds.then_some(none)
    }

    fn moves(snapshot: &Snapshot) -> bool {
        let running = |build: &Build| build.state == BuildState::Running;
        snapshot.builds.iter().any(running)
    }

    fn find(snapshot: &Snapshot, filter: &str, column: Column, descending: bool) -> Vec<Build> {
        show::builds(snapshot, filter, column, descending)
    }

    fn id(build: &Build) -> &str {
        &build.id
    }

    fn name(build: &Build) -> String {
        build.name()
    }

    fn cell(build: &Build, column: Column, _: &Snapshot, now: i64) -> Cell {
        match column {
            Column::Name => Cell::Text(build.name()),
            Column::State => {
                let (text, mood) = show::build_state(build);
                Cell::State(text, mood)
            }
            Column::Took => Cell::Muted(show::took(build.seconds(Time::now()))),
            Column::Started => Cell::Muted(show::ago(build.started.secs, now)),
        }
    }

    fn verbs(build: &Build) -> Vec<Verb> {
        // BuildKit lets only who started a build end it.
        if build.state == BuildState::Running {
            Vec::new()
        } else {
            vec![Verb::Delete]
        }
    }

    fn refused(build: &Build) -> Vec<(Verb, &'static str)> {
        if build.state == BuildState::Running {
            vec![(Verb::Delete, "it runs")]
        } else {
            Vec::new()
        }
    }

    fn extras(build: &Build, snapshot: &Snapshot) -> Vec<Extra> {
        let image = snapshot
            .images
            .iter()
            .find(|image| build.made.contains(&image.id));
        let show = match image {
            Some(image) => Does::Tell(ListEvent::Image(image.id.clone())),
            None => Does::Open(Vec::new()),
        };
        let none = match (image, &build.state) {
            (Some(_), _) => None,
            (None, BuildState::Done) if !build.images.is_empty() => Some("it is gone".into()),
            (None, _) => Some("it made none".into()),
        };
        let folder = build.folder.clone().map(PathBuf::from);
        let not_here = folder.is_none().then(|| "not from a folder here".into());
        let open = move |_: &Entity<Store>, _: &mut Window, cx: &mut App| {
            if let Some(folder) = &folder {
                cx.open_with_system(folder);
            }
        };
        vec![
            build_again(build).into(),
            Extra::Rule,
            Offer {
                off: none,
                ..Offer::new("Show Image", show).icon(Icon::Images)
            }
            .into(),
            Offer::new("Output", Does::Look(STEPS))
                .icon(Icon::File)
                .into(),
            Offer {
                off: not_here,
                ..Offer::new("Open Folder", Does::Call(Rc::new(open))).icon(Icon::Folder)
            }
            .into(),
        ]
    }

    fn of_page() -> Vec<Offer> {
        vec![Offer::edit("Build Cache…", |store, _, cx| {
            CachePane::new(store, cx)
        })]
    }

    fn action(_: Verb, build: &Build) -> Deed {
        Action::RemoveBuild(build.id.clone()).into()
    }

    fn question(_: Verb, build: &Build) -> (String, String) {
        (
            format!("Delete the build {} from the history?", build.name()),
            "Its steps and their output go. The image it made and the build cache stay.".to_owned(),
        )
    }

    fn lost(_: Verb, _: &[Build]) -> String {
        "Their steps and output go. The images they made and the build cache stay.".to_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Steps,
    Overview,
}

/// The tab with the steps and what they wrote.
const STEPS: &str = "Steps";
const TABS: [(Tab, &str); 2] = [(Tab::Steps, STEPS), (Tab::Overview, "Overview")];

pub struct BuildPane {
    store: Entity<Store>,
    id: String,
    build: Option<Build>,
    tab: Tab,
    steps: Option<Entity<StepsView>>,
    _news: Subscription,
}

impl EventEmitter<PaneEvent> for BuildPane {}

impl Pane for BuildPane {
    fn new(store: Entity<Store>, id: String, cx: &mut Context<Self>) -> Self {
        let news = cx.observe(&store, |this: &mut Self, _, cx| this.refresh(cx));
        let mut pane = Self {
            store,
            id: String::new(),
            build: None,
            tab: Tab::Steps,
            steps: None,
            _news: news,
        };
        pane.show(id, cx);
        pane
    }

    fn show(&mut self, id: String, cx: &mut Context<Self>) {
        self.steps = StepsView::open(&self.store, &id, cx);
        self.id = id;
        self.refresh(cx);
    }

    fn look(&mut self, tab: &'static str, cx: &mut Context<Self>) {
        if let Some((tab, _)) = TABS.iter().find(|(_, title)| *title == tab) {
            self.select(*tab, cx);
        }
    }
}

impl BuildPane {
    fn select(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let builds = &self.store.read(cx).snapshot().builds;
        self.build = builds.iter().find(|build| build.id == self.id).cloned();
        cx.notify();
    }

    fn render_overview(build: &Build, colors: Colors) -> impl IntoElement + use<> {
        let source = [
            ("Folder", build.folder.clone().unwrap_or_default()),
            ("Source", build.source.clone().unwrap_or_default()),
            ("Dockerfile", build.file.clone()),
            ("Target", build.target.clone().unwrap_or_default()),
            ("Platforms", build.platforms.clone().unwrap_or_default()),
        ];
        let warnings = match build.warnings {
            0 => String::new(),
            warnings => warnings.to_string(),
        };
        let run = [
            ("Started", show::ago(build.started.secs, pane::now())),
            ("Steps", steps(build)),
            ("Warnings", warnings),
            ("ID", build.id.clone()),
        ];
        let facts = |facts: &[(&'static str, String)]| -> Vec<_> {
            let said = facts.iter().filter(|(_, value)| !value.is_empty());
            said.map(|(name, value)| pair(*name, value.clone(), colors))
                .collect()
        };
        let mut groups = Vec::new();
        if let BuildState::Failed(why) = &build.state {
            let why = pair("", why.clone(), colors).text_color(colors.bad);
            groups.push(group("Why it failed", colors).child(why));
        }
        if !build.images.is_empty() {
            let images = build.images.iter();
            let images = images.map(|image| pair("", image.clone(), colors));
            groups.push(group("Images", colors).children(images));
        }
        groups.push(group("Made from", colors).children(facts(&source)));
        if !build.arguments.is_empty() {
            let arguments = build.arguments.iter();
            let arguments = arguments.map(|(name, value)| {
                let value = match hidden::is_secret(name, value) {
                    true => "hidden".to_owned(),
                    false => marked(value),
                };
                pair(marked(name), value, colors)
            });
            groups.push(group("Arguments", colors).children(arguments));
        }
        groups.push(group("Build", colors).children(facts(&run)));
        pane::scrolling("overview", &build.id, groups)
    }
}

/// `7, 2 from the cache`. Empty until BuildKit has counted them.
fn steps(build: &Build) -> String {
    match (build.steps, build.cached) {
        (0, _) => String::new(),
        (steps, 0) => steps.to_string(),
        (steps, cached) => format!("{steps}, {cached} from the cache"),
    }
}

impl Render for BuildPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let Some(build) = self.build.clone() else {
            return div().size_full().into_any_element();
        };
        let content = match (self.tab, &self.steps) {
            (Tab::Steps, Some(steps)) => steps.clone().into_any_element(),
            (Tab::Steps, None) => div().into_any_element(),
            (Tab::Overview, _) => Self::render_overview(&build, colors).into_any_element(),
        };
        let took = show::took(build.seconds(Time::now()));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(pane::header(
                build.name(),
                Some(show::build_state(&build)),
                took,
                pane::Can::of(
                    self.store.read(cx),
                    Builds::NAME,
                    Builds::id(&build),
                    Builds::verbs(&build),
                ),
                window,
                cx,
            ))
            .child(pane::tabs(&TABS, self.tab, Self::select, cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}

/// The steps of a build, each with its output under it.
struct StepsView {
    building: Building,
    /// What it was given, for its output and for its errors.
    hidden: (Hidden, Hidden),
    /// Where the rows ended in the last frame, to tell when there are more.
    end: usize,
    scroll: UniformListScrollHandle,
    _news: Subscription,
}

/// What one row of the list shows: a step, a line of its output, or why it
/// failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Step(usize),
    Line(usize, usize),
    Error(usize),
}

/// The row at `at`, counted over all the steps.
fn row(steps: &[Step], at: usize) -> Option<Row> {
    let mut left = at;
    for (index, step) in steps.iter().enumerate() {
        let (lines, rows) = (step.lines.len(), rows(step));
        if left >= rows {
            left -= rows;
            continue;
        }
        return Some(match left {
            0 => Row::Step(index),
            line if line <= lines => Row::Line(index, line - 1),
            _ => Row::Error(index),
        });
    }
    None
}

fn rows(step: &Step) -> usize {
    1 + step.lines.len() + usize::from(step.error.is_some())
}

/// The state of a step, for its dot and for a screen reader.
fn step_state(step: &Step, building: bool) -> (&'static str, Mood) {
    match (&step.error, step.started, step.ended) {
        (Some(_), ..) => ("Failed", Mood::Bad),
        (None, _, Some(_)) if step.cached => ("Cached", Mood::Good),
        (None, _, Some(_)) => ("Done", Mood::Good),
        (None, Some(_), None) if building => ("Running", Mood::Going),
        (None, _, None) => ("Not run", Mood::Quiet),
    }
}

impl StepsView {
    fn open(store: &Entity<Store>, id: &str, cx: &mut gpui::App) -> Option<Entity<Self>> {
        let building = store.read(cx).live()?.build(id);
        let builds = store.read(cx).snapshot().builds.clone();
        let build = builds.iter().find(|build| build.id == id);
        let arguments = build.map(|build| &build.arguments);
        let hidden = arguments.map(|given| (Hidden::secrets(given), Hidden::all(given)));
        let hidden = hidden.unwrap_or_default();
        let store = store.clone();
        Some(cx.new(|cx| Self {
            building,
            hidden,
            end: 0,
            scroll: UniformListScrollHandle::new(),
            _news: cx.observe(&store, |_, _, cx| cx.notify()),
        }))
    }

    fn copy(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mut text = String::new();
        let (secrets, all) = &self.hidden;
        for step in &self.building.progress().steps {
            text.push_str(&secrets.hide(&step.name));
            text.push('\n');
            for line in &step.lines {
                text.push_str(&secrets.hide(&line.text));
                text.push('\n');
            }
            if let Some(error) = &step.error {
                text.push_str(&all.hide(error));
                text.push('\n');
            }
            text.push('\n');
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn render_row(
        &self,
        progress: &Progress,
        at: usize,
        colors: Colors,
    ) -> Option<gpui::AnyElement> {
        let (secrets, all) = &self.hidden;
        let (index, line) = match row(&progress.steps, at)? {
            Row::Step(index) => {
                let step = &progress.steps[index];
                let name = secrets.hide(&step.name).into_owned();
                let (state, mood) = step_state(step, !progress.ended);
                let took = match (step.cached, step.seconds(Time::now())) {
                    (true, _) => "cached".to_owned(),
                    (false, Some(seconds)) => show::took(seconds),
                    (false, None) => String::new(),
                };
                return Some(
                    div()
                        .id(at)
                        .role(Role::ListItem)
                        .aria_label(format!("{name}. {state} {took}"))
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl_4()
                        .pr_4()
                        .h(px(LINE_HEIGHT))
                        .whitespace_nowrap()
                        .text_xs()
                        .child(dot(mood, colors))
                        // Before the name, which may be longer than the pane.
                        .child(
                            div()
                                .flex_none()
                                .w(px(TIME_WIDTH))
                                .text_color(colors.muted)
                                .child(took),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .when(step.started.is_none(), |name| name.text_color(colors.muted))
                                .child(name),
                        )
                        .into_any_element(),
                );
            }
            Row::Line(index, line) => (index, Some(line)),
            Row::Error(index) => (index, None),
        };
        let step = &progress.steps[index];
        let (text, bad) = match line {
            // Compilers write what is not an error there too.
            Some(line) => (secrets.hide(&step.lines[line].text).into_owned(), false),
            None => {
                let error = step.error.as_deref().unwrap_or_default();
                (all.hide(error).into_owned(), true)
            }
        };
        let color = if bad { colors.bad } else { colors.muted };
        Some(
            code_line(text)
                .pl(px(40. + TIME_WIDTH))
                .text_color(color)
                .into_any_element(),
        )
    }
}

impl Render for StepsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let (count, widest, ended, failed, problem, steps) = {
            let progress = self.building.progress();
            let (mut count, mut widest, mut most) = (0, 0, 0);
            for step in &progress.steps {
                let lines = step.lines.iter().map(|line| line.text.len());
                let texts = std::iter::once(step.name.len() + 12)
                    .chain(lines)
                    .chain(step.error.as_ref().map(String::len));
                for length in texts {
                    if length > most {
                        (widest, most) = (count, length);
                    }
                    count += 1;
                }
            }
            let failed = progress.steps.iter().any(|step| step.error.is_some());
            let problem = progress.problem.clone();
            (
                count,
                widest,
                progress.ended,
                failed,
                problem,
                progress.steps.len(),
            )
        };
        if count == 0 {
            let problem = problem.unwrap_or_default();
            if ended {
                return engine::message("No steps", problem, colors).into_any_element();
            }
            return engine::waiting("Asking Docker", problem, colors);
        }
        // It goes along with a build, unless the user went up to read, and
        // opens one that failed where it did. One that is done starts at the
        // top.
        if count != self.end {
            let first = self.end == 0;
            self.end = count;
            let follow = if first {
                !ended || failed
            } else {
                self.scroll.is_scrolled_to_end().unwrap_or(true) && !ended
            };
            if follow {
                self.scroll.scroll_to_bottom();
            }
        }
        let list = uniform_list(
            "step-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let colors = Colors::get(cx);
                let progress = this.building.progress();
                range
                    .filter_map(|at| this.render_row(&progress, at, colors))
                    .collect::<Vec<_>>()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(widest))
        .track_scroll(&self.scroll)
        .size_full()
        .pt_2()
        .pb_2();
        let list = scroll_bar::list("steps", "Steps", &self.scroll, list);
        let about = match problem {
            Some(problem) => SharedString::from(problem),
            None if steps == 1 => "1 step".into(),
            None => format!("{steps} steps").into(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(list)
            .child(
                pane::bar(colors)
                    .child(div().min_w_0().truncate().child(about))
                    .child(
                        button("copy-steps", "Copy All", colors).on_click(cx.listener(Self::copy)),
                    ),
            )
            .into_any_element()
    }
}
