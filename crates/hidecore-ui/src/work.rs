//! Work that takes time, as every page shows it: how far it is, its output, a way to stop
//! it, and an error that stays until it was read. A [`Job`] says what to do; it is begun
//! with [`Store::begin`](crate::store::Store::begin) or from a menu or a form, and goes on
//! while something else shows.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    ClickEvent, ClipboardItem, Context, Div, EventEmitter, FontWeight, IntoElement,
    ListHorizontalSizingBehavior, Render, Role, SharedString, Task, UniformListScrollHandle,
    Window, div, prelude::*, px, uniform_list,
};
use hidecore_client::docker::Engine;
use hidecore_client::live::{self, Sockets};
use hidecore_client::logs::LogLine;
use hidecore_client::show::{self, Mood, Size};
use hidecore_client::work::{self, News, Part, Worker, Working};

use crate::chrome;
use crate::engine;
use crate::icons::Icon;
use crate::pane::{self, code_line};
use crate::scroll_bar;
use crate::theme::Colors;
use crate::widgets::{Tone, button, dot, icon_button, problem_bar, progress_bar};

/// Between two looks at what is new: output may come faster than it can be drawn.
const PAUSE: Duration = Duration::from_millis(50);

/// The lines of output kept.
const MOST_LINES: usize = 10_000;

type Run = Box<dyn FnOnce(&Sockets, &Worker) -> io::Result<()> + Send>;

/// Something to do that takes time.
pub struct Job {
    /// While it goes on, such as `Pulling nginx`.
    doing: SharedString,
    /// What could not be done, if it cannot, such as `pull nginx`.
    what: String,
    run: Run,
}

impl Job {
    /// `run` is on a thread of its own, and tells the [`Worker`] how it goes. A program
    /// that talks to Docker finds it at [`Sockets::docker`].
    pub fn new(
        doing: impl Into<SharedString>,
        what: impl Into<String>,
        run: impl FnOnce(&Sockets, &Worker) -> io::Result<()> + Send + 'static,
    ) -> Self {
        Self {
            doing: doing.into(),
            what: what.into(),
            run: Box::new(run),
        }
    }

    /// The same on another computer, which it names whatever it says.
    pub fn on(self, computer: &str) -> Self {
        let (run, name) = (self.run, computer.to_owned());
        Self {
            doing: format!("{} on {computer}", self.doing).into(),
            what: format!("{} on {computer}", self.what),
            run: Box::new(move |sockets, worker| {
                run(sockets, worker).map_err(|error| live::lost(Some(&name), error))
            }),
        }
    }

    /// Asks Docker itself. This wakes the VM.
    pub fn docker(
        doing: impl Into<SharedString>,
        what: impl Into<String>,
        run: impl FnOnce(&Engine, &Worker) -> io::Result<()> + Send + 'static,
    ) -> Self {
        Self::guest(doing, what, |engine, _, worker| run(engine, worker))
    }

    /// [`Self::docker`], also with where hideCore's daemon listens, through which the
    /// guest's agent is asked.
    pub fn guest(
        doing: impl Into<SharedString>,
        what: impl Into<String>,
        run: impl FnOnce(&Engine, &Path, &Worker) -> io::Result<()> + Send + 'static,
    ) -> Self {
        Self::new(doing, what, |sockets, worker| {
            run(&sockets.engine()?, &sockets.control, worker)
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Going,
    /// Asked to stop, it cleans up.
    Stopping,
    Done,
    Stopped,
    Failed(SharedString),
}

#[derive(Clone)]
pub enum WorkEvent {
    /// The user closes it. What goes on goes on.
    Close,
}

/// One job, under way or over.
pub struct Work {
    doing: SharedString,
    what: String,
    state: State,
    /// What it is at.
    step: SharedString,
    part: Option<Part>,
    lines: VecDeque<Arc<LogLine>>,
    /// How many came before the first one kept.
    dropped: usize,
    begun: Instant,
    took: Option<Duration>,
    /// Whether the user read why it failed.
    dismissed: bool,
    /// Where the lines ended in the last frame, to tell when there are more.
    end: usize,
    scroll: UniformListScrollHandle,
    /// Dropped, it stops.
    working: Option<(Working, Task<()>)>,
}

impl EventEmitter<WorkEvent> for Work {}

impl Work {
    /// `sockets` are missing for a user without a home folder, who has no engine either.
    pub fn begin(job: Job, sockets: Option<Sockets>, cx: &mut Context<Self>) -> Self {
        let (tell, mut told) = mpsc::unbounded();
        let run = job.run;
        let working = work::begin(
            move |worker| match &sockets {
                Some(sockets) => run(sockets, worker),
                None => Err(io::Error::other("hideCore has no place on this system")),
            },
            move |news| {
                let _ = tell.unbounded_send(news);
            },
        );
        let follow = cx.spawn(async move |this, cx| {
            while let Some(news) = told.next().await {
                let mut all = vec![news];
                while let Ok(news) = told.try_recv() {
                    all.push(news);
                }
                if this.update(cx, |this, cx| this.hear(all, cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(PAUSE).await;
            }
        });
        Self {
            doing: job.doing,
            what: job.what,
            state: State::Going,
            step: SharedString::default(),
            part: None,
            lines: VecDeque::new(),
            dropped: 0,
            begun: Instant::now(),
            took: None,
            dismissed: false,
            end: 0,
            scroll: UniformListScrollHandle::new(),
            working: Some((working, follow)),
        }
    }

    /// Where there is no engine: the job must not ask it for anything.
    #[cfg(test)]
    pub fn for_a_test(job: Job, cx: &mut Context<Self>) -> Self {
        // The worker is a thread of its own.
        cx.background_executor().allow_parking();
        let nowhere = Sockets {
            control: "control".into(),
            watch: "watch".into(),
            docker: "docker".into(),
            held: Default::default(),
            known: Default::default(),
        };
        Self::begin(job, Some(nowhere), cx)
    }

    fn hear(&mut self, news: Vec<News>, cx: &mut Context<Self>) {
        for news in news {
            match news {
                News::Step(step) => (self.step, self.part) = (step.into(), None),
                News::Part(part) => self.part = Some(part),
                News::Lines(new) => self.lines.extend(new.into_iter().map(Arc::new)),
                News::Ended(result) => {
                    self.state = match result {
                        Ok(()) => State::Done,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => State::Stopped,
                        Err(error) => {
                            State::Failed(format!("Could not {}: {error}", self.what).into())
                        }
                    };
                    self.took = Some(self.begun.elapsed());
                }
            }
        }
        let excess = self.lines.len().saturating_sub(MOST_LINES);
        self.lines.drain(..excess);
        self.dropped += excess;
        cx.notify();
    }

    /// Such as `Pulling nginx`.
    pub fn doing(&self) -> &SharedString {
        &self.doing
    }

    pub fn is_over(&self) -> bool {
        !matches!(self.state, State::Going | State::Stopping)
    }

    /// How long it took, and why it failed if it did. `None` while it goes on, and for what
    /// the user stopped.
    pub fn end(&self) -> Option<(Duration, Option<SharedString>)> {
        let failed = match &self.state {
            State::Done => None,
            State::Failed(why) => Some(why.clone()),
            State::Going | State::Stopping | State::Stopped => return None,
        };
        Some((self.took?, failed))
    }

    /// Whether nobody has to hear of it any more: it went well or was stopped, or why it
    /// failed was read.
    pub fn is_forgotten(&self) -> bool {
        matches!(self.state, State::Done | State::Stopped) || self.dismissed
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.state == State::Going
            && let Some((working, _)) = &self.working
        {
            working.stop();
            self.state = State::Stopping;
            cx.notify();
        }
    }

    /// Why it failed was read.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.dismissed = self.is_over();
        cx.notify();
    }

    /// How it goes, in a line, for while it is out of sight.
    pub fn line(&self) -> Option<(String, Tone)> {
        match &self.state {
            State::Going | State::Stopping => {
                let said = self.said();
                let text = if said.is_empty() {
                    self.doing.to_string()
                } else {
                    format!("{}: {said}", self.doing)
                };
                Some((text, Tone::Going(self.done())))
            }
            // The rest is the end of what a program said.
            State::Failed(why) => {
                let first = why.lines().next().unwrap_or_default();
                Some((first.to_owned(), Tone::Failed))
            }
            State::Done | State::Stopped => None,
        }
    }

    /// From 0 to 1, where it is known. What is all there is not all: it has to be put in
    /// its place.
    fn done(&self) -> Option<f32> {
        let (Part::Bytes { done, total } | Part::Items { done, total }) = self.part?;
        (done < total).then_some(done as f32 / total as f32)
    }

    /// What it is at, and how much is done.
    fn said(&self) -> String {
        if self.state == State::Stopping {
            return "stopping".to_owned();
        }
        let part = match self.part {
            Some(Part::Bytes { done, total }) => format!("{} of {}", Size(done), Size(total)),
            Some(Part::Items { done, total }) => format!("{done} of {total}"),
            None => String::new(),
        };
        let said = [self.step.as_ref(), &part].into_iter();
        // The title may say it already.
        let is_news = |said: &&str| !said.is_empty() && *said != self.doing.as_ref();
        let said: Vec<_> = said.filter(is_news).collect();
        said.join(", ")
    }

    fn copy(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lines = self.lines.iter().map(|line| line.text.as_str());
        let why = match &self.state {
            State::Failed(why) => Some(why.as_ref()),
            _ => None,
        };
        let text = lines.chain(why).collect::<Vec<_>>().join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn render_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let took = self.took.unwrap_or_else(|| self.begun.elapsed()).as_secs();
        let (state, mood) = match &self.state {
            State::Going => ("Under way", Mood::Going),
            State::Stopping => ("Stopping", Mood::Going),
            State::Done => ("Done", Mood::Good),
            State::Stopped => ("Stopped", Mood::Quiet),
            State::Failed(_) => ("Failed", Mood::Bad),
        };
        let state = match took {
            0 => state.to_owned(),
            took => format!("{state}, {}", show::took_whole(took)),
        };
        let close = cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(WorkEvent::Close));
        chrome::bar("work-bar", colors)
            .justify_between()
            .gap_3()
            .pl_4()
            .pr(px(8. + chrome::captions_width(window)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .id("work-title")
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(self.doing.clone())
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.doing.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(colors.muted)
                            .child(dot(mood, colors))
                            .child(state),
                    ),
            )
            .child(
                chrome::controls()
                    .child(icon_button("close", Icon::Close, "Close", colors).on_click(close)),
            )
    }

    fn render_part(&self, colors: Colors) -> Div {
        div()
            .flex_none()
            .px_4()
            .pt_3()
            .pb_4()
            .border_b_1()
            .border_color(colors.border)
            .text_sm()
            // It has its place before there is something in it.
            .child(div().h(px(20.)).truncate().child(self.said()))
            .child(progress_bar("Done", self.done(), colors))
    }

    fn render_lines(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.lines.len();
        let widest = (0..count).max_by_key(|&at| self.lines[at].text.len());
        // New lines pull the view along, unless the user went up to read.
        let end = count + self.dropped;
        if end != self.end {
            self.end = end;
            if self.scroll.is_scrolled_to_end().unwrap_or(true) {
                self.scroll.scroll_to_bottom();
            }
        }
        let list = uniform_list(
            "work-lines",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, _| {
                range
                    .filter_map(|at| this.lines.get(at))
                    .map(|line| code_line(line.text.clone()))
                    .collect()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest)
        .track_scroll(&self.scroll)
        .size_full()
        .pt_2()
        .pb_2();
        scroll_bar::list("work-output", "Output", &self.scroll, list)
    }
}

impl Render for Work {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let part = (!self.is_over()).then(|| self.render_part(colors));
        let why = match &self.state {
            State::Failed(why) => Some(why.clone()),
            _ => None,
        };
        let output = if self.lines.is_empty() {
            let nothing = self.is_over();
            div()
                .size_full()
                .when(nothing, |empty| {
                    empty.child(engine::message("No output", "", colors))
                })
                .into_any_element()
        } else {
            self.render_lines(cx).into_any_element()
        };
        let count = match self.lines.len() + self.dropped {
            1 => "1 line".to_owned(),
            count => format!("{count} lines"),
        };
        let stop = (self.state == State::Going).then(|| {
            button("stop-work", "Stop", colors)
                .debug_selector(|| "stop-work".into())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx)))
        });
        let copy = button("copy-work", "Copy All", colors).on_click(cx.listener(Self::copy));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_bar(window, cx))
            .children(part)
            .children(why.map(|why| {
                // It may be the end of what a program said, and longer than the window.
                div()
                    .id("why")
                    .flex_none()
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .child(problem_bar(why, colors).pr_3().py_2())
            }))
            .child(div().flex_1().min_h_0().child(output))
            .child(
                pane::bar(colors)
                    .child(count)
                    .child(div().flex().gap_2().children(stop).child(copy)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as std_mpsc;

    use gpui::{Entity, MouseButton, TestAppContext, VisualTestContext, WindowAppearance, size};

    use super::*;

    fn show(
        cx: &mut TestAppContext,
        run: impl FnOnce(&Sockets, &Worker) -> io::Result<()> + Send + 'static,
    ) -> (Entity<Work>, &mut VisualTestContext) {
        cx.update(|cx| cx.set_global(Colors::of(WindowAppearance::Dark)));
        let job = Job::new("Pulling nginx", "pull nginx", run);
        let (work, cx) = cx.add_window_view(|_, cx| Work::for_a_test(job, cx));
        cx.simulate_resize(size(px(400.), px(500.)));
        (work, cx)
    }

    fn until(work: &Entity<Work>, cx: &mut VisualTestContext, what: impl Fn(&Work) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !work.read_with(cx, |work, _| what(work)) {
            assert!(Instant::now() < deadline, "it never came");
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(PAUSE);
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn it_tells_how_far_it_is_and_stops(cx: &mut TestAppContext) {
        let (work, cx) = show(cx, |_, worker| {
            worker.step("Downloading");
            worker.part(Part::Bytes {
                done: 12_000_000,
                total: 80_000_000,
            });
            worker.say("one layer");
            while !worker.is_stopped() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(io::ErrorKind::UnexpectedEof.into())
        });
        until(&work, cx, |work| !work.lines.is_empty());
        let line = work.read_with(cx, |work, _| work.line());
        let text = "Pulling nginx: Downloading, 12.0 MB of 80.0 MB".to_owned();
        assert_eq!(line, Some((text, Tone::Going(Some(0.15)))));

        let stop = cx.debug_bounds("stop-work").expect("a way to stop it");
        cx.simulate_mouse_down(stop.center(), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(stop.center(), MouseButton::Left, Default::default());
        until(&work, cx, Work::is_over);
        work.read_with(cx, |work, _| {
            assert_eq!(work.state, State::Stopped);
            assert!(work.is_forgotten() && work.line().is_none());
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("stop-work").is_none());
    }

    #[gpui::test]
    fn why_it_failed_stays_until_it_was_read(cx: &mut TestAppContext) {
        let (tell, told) = std_mpsc::channel::<()>();
        let (work, cx) = show(cx, move |_, worker| {
            let _ = told.recv();
            worker.say("all that it wrote");
            Err(io::Error::other("no such image\nand more about it"))
        });
        // It cannot be read before it is there.
        work.update(cx, |work, cx| work.dismiss(cx));
        drop(tell);
        until(&work, cx, Work::is_over);
        work.update(cx, |work, cx| {
            let first = "Could not pull nginx: no such image".to_owned();
            assert_eq!(work.line(), Some((first, Tone::Failed)));
            assert!(!work.is_forgotten());
            work.dismiss(cx);
            assert!(work.is_forgotten());
        });
        cx.update(|window, cx| {
            work.update(cx, |work, cx| work.copy(&ClickEvent::default(), window, cx));
        });
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(
            copied.as_deref(),
            Some("all that it wrote\nCould not pull nginx: no such image\nand more about it")
        );
    }
}
